//! Reference resolution and installation state for extensions
//! (ADR-0010, FR-DIST-1..9): one lockfile, one digest-verification
//! path, four source kinds - OCI over the existing HTTP client, a
//! plain HTTPS zip archive, a local path, and a git repository clone
//! pinned by commit (gh #59).
//!
//! Everything here is bytes-in, records-out: the resolver verifies the
//! content digest before anything is written (FR-DIST-3/4), the store
//! writes the tree the SRDD describes (component named by its content
//! digest, the manifest, an approved-grant hash), and the lockfile at
//! the top records digest, source, and grant hash so `ext update` can
//! prompt before a widened capability set applies (FR-DIST-6/7).
//!
//! ## The module map (gh #561)
//!
//! This file is the crate's surface and its four resolvers. Everything else has
//! a module of its own, and the rule is that a new concern gets a module rather
//! than being appended here:
//!
//! | module | owns |
//! |---|---|
//! | `lockfile` | the format version, `LockEntry`, `Lockfile::{load, save}` |
//! | `consent` | the declared-authority facts, the hash over them, the consent lines, the update decision, the extension-name rule |
//! | `store` | `InstallTree`: the on-disk extension tree and its only writer |
//! | `http` | the shared hyper client and the plain GET (gh #355) |
//! | `proxy` | gh #308's proxy rules and connector |
//! | `oci` | the OCI token dance, the redirect fetch, the bounded collector, the archive fetch |
//! | `archive`, `catalog`, `git`, `models` | the formats and sources they are named for |
//!
//! Modules stay private: their public names are re-exported here, so a caller
//! still writes `lca_registry::Proxies` and never `lca_registry::proxy::Proxies`.

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

mod archive;
mod catalog;
mod channel;
mod consent;
mod git;
mod http;
mod lockfile;
pub mod models;
mod oci;
mod proxy;
mod store;

pub(crate) use archive::manifest_declares_resources;
pub use archive::{pack_archive, pack_archive_with_resources, read_archive};
pub use catalog::{
    CATALOG_FORMAT, CATALOG_TTL, CatalogEntry, CatalogSource, MergedEntry, abi_supported,
    cache_fresh, cache_path, fetch_catalog, host_supported, is_valid_catalog_id, merge_catalogs,
    official_source, parse_catalog, read_cache, source_cache_path, write_cache,
};
pub use channel::{
    Channel, catalog_ref_for_channel, default_refs, expand_shorthand_with, official_catalog_url,
    product_version, version_triple,
};
pub use consent::{
    Consent, authority, consent_lines, fs_path_grant_line, grant_hash, update_consent,
    update_widens_grants, validate_extension_name,
};
pub use git::{parse_git_source, resolve_git, resolve_git_within};
use http::http_client;
pub use http::{
    PLAIN_GET_MAX_BYTES, PLAIN_GET_TIMEOUT, plain_get, plain_get_within, plain_get_within_capped,
};
pub use lockfile::{LOCKFILE_VERSION, LockEntry, Lockfile};
pub use oci::{
    ARCHIVE_TIMEOUT, Deadlines, OCI_BODY_TIMEOUT, OCI_DEADLINES, OCI_HEAD_TIMEOUT, OCI_MAX_BYTES,
    OCI_MAX_REDIRECTS, fetch_oci_public, fetch_oci_within, fetch_oci_within_capped,
};
use oci::{Artifact, Bearer, fetch_bytes, fetch_oci};
pub use proxy::{Proxies, ProxyEndpoint, ProxyStream, ProxyTcp, parse_proxy_for_tests};
pub use store::InstallTree;

/// One resolved artifact, verified and ready to install: the two files
/// ADR-0010 says the archive carries, plus where they came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    /// The manifest text (`extension.toml`).
    pub manifest: String,
    /// The component bytes.
    pub component: Vec<u8>,
    /// `sha256:<hex>` of `component`.
    pub digest: String,
    /// The reference the digest was resolved from.
    pub source: String,
    /// The pinned commit for git sources (gh #59): empty otherwise.
    /// The lockfile keeps the typed ref (branches advance on update)
    /// and this pin separately, mirroring OCI's ref-plus-digest split.
    pub commit: String,
    /// The package's `resources/` bag (ADR-0030): `(relative path, bytes)`.
    /// Empty when the package ships none.
    pub resources: Vec<(String, Vec<u8>)>,
}

/// The parts of an extension package: the manifest, the component, and
/// the optional `resources/` bag (ADR-0030, ADR-0010's allowlist).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Archive {
    /// The manifest text (`extension.toml`).
    pub manifest: String,
    /// The component bytes.
    pub component: Vec<u8>,
    /// The `resources/` bag: `(relative path, bytes)`.
    pub resources: Vec<(String, Vec<u8>)>,
}

/// Per-file size cap for one resource. Kept in step with
/// `lca_tools::RESOURCE_FILE_MAX_BYTES` (the read-side cap); the installer
/// is the authority for the package budget (ADR-0030).
pub const RESOURCE_FILE_MAX_BYTES: u64 = 1024 * 1024;
/// Per-package size cap for the whole `resources/` bag (ADR-0030's
/// suggested 32 MB). A DoS guard, shown as a manifest-declared budget.
pub const RESOURCE_PACKAGE_MAX_BYTES: u64 = 32 * 1024 * 1024;

/// Ceiling on one archive member's **uncompressed** size (gh #350).
///
/// A component is code, not memory: the host caps a guest's linear memory
/// separately (manifest `memory_mb`, clamped at 512 MiB), so this number
/// bounds bytes on disk, not bytes the guest may allocate at run time. The
/// largest first-party component in the tree is ~1.8 MB, so 64 MiB is
/// generous by more than an order of magnitude while still turning a
/// decompression bomb into a named refusal instead of an OOM.
pub const MAX_COMPONENT_BYTES: u64 = 64 * 1024 * 1024;

/// Ceiling on an `extension.toml` from an archive (gh #350). A manifest is
/// a page of keys; 1 MiB is generous. Without a bound, the manifest read
/// was the one member with no ceiling anywhere.
pub const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;

/// Ceiling on an archive's **compressed** size, i.e. what one download may
/// retain (gh #350). Zip's compression ratio caps how far a bomb can
/// expand, so an archive smaller than this cannot exceed the member
/// ceilings by much; the per-member `take` bounds still do the real work.
/// 64 MiB is the same order as one component's ceiling.
pub const MAX_ARCHIVE_BYTES: u64 = 64 * 1024 * 1024;

/// Refuse an archive carrying more members than this (gh #350). A package
/// is `extension.toml`, one component, and a `resources/` bag; a few
/// hundred files is already an outlier. This bounds the name-vector
/// allocation before any entry is opened, which is the part a bomb made of
/// many tiny entries would otherwise multiply.
pub const MAX_ARCHIVE_ENTRIES: usize = 1024;

impl Resolved {
    /// Content-digest a component (FR-DIST-3's value).
    pub fn digest_of(component: &[u8]) -> String {
        format!("sha256:{:x}", Sha256::digest(component))
    }

    /// Content-digest a package whose payload is its manifest and
    /// `resources/` bag rather than a component (a data-only package,
    /// ADR-0030). Deterministic: the manifest bytes, then each resource's
    /// path and bytes in sorted order, length-prefixed so a path cannot be
    /// confused with the bytes that follow it. Without this the digest was
    /// the empty-component digest for every data-only package, so
    /// `ext update` could never see a new version.
    pub fn digest_of_package(manifest: &str, resources: &[(String, Vec<u8>)]) -> String {
        let mut hasher = Sha256::new();
        hasher.update(b"lca-package\0");
        hasher.update((manifest.len() as u64).to_le_bytes());
        hasher.update(manifest.as_bytes());
        let mut entries: Vec<&(String, Vec<u8>)> = resources.iter().collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        for (path, bytes) in entries {
            hasher.update((path.len() as u64).to_le_bytes());
            hasher.update(path.as_bytes());
            hasher.update((bytes.len() as u64).to_le_bytes());
            hasher.update(bytes);
        }
        format!("sha256:{:x}", hasher.finalize())
    }

    /// The identity of the whole package (gh #727): manifest text, component
    /// and resources. `digest` stays what it is, the name a component is
    /// loaded by.
    pub fn package_digest(&self) -> String {
        package_digest(&self.manifest, &self.digest, &self.resources)
    }
}

/// The identity of a whole package (gh #727): the component digest plus the
/// manifest and resources digest. For a package without a component `digest`
/// already covers manifest and resources; the same formula applies.
pub(crate) fn package_digest(
    manifest: &str,
    digest: &str,
    resources: &[(String, Vec<u8>)],
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"lca-package-2\0");
    hasher.update(digest.as_bytes());
    hasher.update(b"\0");
    // Length-prefixed and sorted already.
    hasher.update(Resolved::digest_of_package(manifest, resources).as_bytes());
    format!("sha256:{:x}", hasher.finalize())
}

/// Everything that can go wrong resolving or installing.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Transport, HTTP status, or malformed registry response.
    #[error("fetch failed: {0}")]
    Fetch(String),
    /// The registry has nothing to pull for this name at this tag: a `404`, or
    /// ghcr's `401`-then-refused-anonymous-token dance for a package or tag it
    /// does not serve. Named by the **extension** (what the user typed and what
    /// the fix refers to), not by the image path the request carried - and it
    /// says what to do next instead of quoting two registry statuses (#615).
    #[error("{}", missing_artifact_copy(name, tag))]
    MissingArtifact {
        /// The extension name (`openai-compatible`).
        name: String,
        /// The tag asked for (`abi-0.7`, `unstable`, `b9653a3e`).
        tag: String,
    },
    /// The registry refused an authorized pull: the package is private, or this
    /// host is not allowed to read it. Distinct from [`Error::MissingArtifact`]
    /// on purpose - the fix is not "install from another channel", it is
    /// "this repo cannot be pulled", so one sentence for both would mislead.
    #[error(
        "the registry refused to pull {} - the package is not public, or this host is not allowed to read it",
        named_target(name, tag)
    )]
    PullRefused {
        /// The extension name.
        name: String,
        /// The tag asked for.
        tag: String,
    },
    /// The registry's `401` named an authentication host that is not this
    /// registry (gh #631). Sending the pull token there would hand a credential
    /// to whoever called themselves the realm.
    #[error(
        "the registry at {registry} names {realm} as its authentication host, which is not that \
         registry - refusing to send a pull token there; check the registry, or install from \
         another source"
    )]
    UntrustedRealm {
        /// The registry origin the request went to.
        registry: String,
        /// The origin the challenge named.
        realm: String,
    },
    /// The digest did not match the bytes (FR-DIST-4's caller deletes).
    #[error("digest mismatch: expected {expected}, got {actual}")]
    DigestMismatch {
        /// What the source claimed.
        expected: String,
        /// What the bytes hash to.
        actual: String,
    },
    /// The source or archive did not carry both required files.
    #[error("invalid artifact: {0}")]
    Invalid(String),
    /// The lockfile or tree is unreadable/writable.
    #[error("{0}")]
    Io(String),
    /// The lockfile parses but does not make sense.
    #[error("corrupt: {0}")]
    Corrupt(String),
}

impl From<std::io::Error> for Error {
    fn from(err: std::io::Error) -> Self {
        Error::Io(err.to_string())
    }
}

/// `name:tag`, or `name@sha256:<hex>` when the target is a digest pin: a
/// refusal that spells a digest as a tag teaches the wrong reference (gh #631).
fn named_target(name: &str, tag: &str) -> String {
    if tag.starts_with("sha256:") {
        format!("{name}@{tag}")
    } else {
        format!("{name}:{tag}")
    }
}

/// The user-visible sentence for [`Error::MissingArtifact`].
///
/// A line tag and a channel tag are different promises, so they get different
/// sentences: `abi-0.7` is *ours* and will be published by the next release,
/// while an arbitrary tag (`b9653a3e`, a version) is only ever wrong typing or
/// a pruned pin. `docs/installation.md` carries the channel table this copy
/// matches (gh #615).
fn missing_artifact_copy(name: &str, tag: &str) -> String {
    if let Some(digest) = tag.strip_prefix("sha256:") {
        // A digest is not a tag (gh #631): the sentence must not send the reader
        // looking for `name:sha256:...`. The short form is enough to recognize;
        // the full value is what they pinned.
        let short = digest.get(..12).unwrap_or(digest);
        return format!(
            "no artifact for {name} at pinned digest `sha256:{short}...` - the registry does not \
             serve those exact bytes; drop the pin to install the current build, or check the digest"
        );
    }
    if let Some(line) = tag.strip_prefix("abi-") {
        // The tag every release publishes: absence means the line is new.
        return format!(
            "no artifact for {name} at ABI line {line} yet - the extension registry publishes \
             this line with the next release; `lca ext install {name}:unstable` has the unstable \
             channel's build"
        );
    }
    if tag == "unstable" {
        // The unstable channel is a curated set (ADR-0043): a name missing
        // here is one the release line carries, not one that never ships.
        return format!(
            "no artifact for {name} on the unstable channel - it publishes a curated \
             first-party set, and the release line (`lca ext install {name}:abi-{}`) publishes \
             this one with the next release",
            lca_ext_abi::ABI_VERSION
        );
    }
    format!(
        "no artifact for {name} at tag `{tag}` - check the tag; `lca ext install \
         {name}:unstable` has the unstable channel's build"
    )
}

/// Check a claimed digest against the bytes (FR-DIST-3/4).
pub fn verify_digest(claimed: &str, bytes: &[u8]) -> Result<(), Error> {
    let actual = Resolved::digest_of(bytes);
    if actual != claimed {
        return Err(Error::DigestMismatch {
            expected: claimed.to_string(),
            actual,
        });
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Resolvers
// ---------------------------------------------------------------------------

/// Resolve any source kind into the verified pair (FR-DIST-1/5/9).
/// Dispatch: an existing path is a local install; an `http(s)://` URL
/// is an archive; anything else is an OCI reference.
pub async fn resolve(source: &str, local_manifest: Option<&Path>) -> Result<Resolved, Error> {
    if source.starts_with("http://") || source.starts_with("https://") {
        return resolve_archive(source).await;
    }
    if source.starts_with("git+") {
        return resolve_git(source);
    }
    let path = Path::new(source);
    if path.exists() {
        return resolve_local(path, local_manifest);
    }
    resolve_oci(source).await
}

/// FR-DIST-5: read both files from a local path (the manifest defaults
/// to `extension.toml` beside the component).
pub fn resolve_local(component: &Path, manifest_path: Option<&Path>) -> Result<Resolved, Error> {
    // A directory is a data-only package (ADR-0030): no component, just a
    // manifest and a `resources/` bag.
    if component.is_dir() {
        let manifest_path = manifest_path
            .map(|path| path.to_path_buf())
            .unwrap_or_else(|| component.join("extension.toml"));
        let manifest = std::fs::read_to_string(&manifest_path)?;
        let resources = read_resource_dir(&component.join("resources"))?;
        let digest = Resolved::digest_of_package(&manifest, &resources);
        // Gh #258: the resolution (digest prefix, never content).
        lca_debug::emit(
            lca_debug::Domain::Registry,
            "resolve.local",
            &format!(
                "digest={} path={}",
                digest.chars().take(12).collect::<String>(),
                component.display()
            ),
        );
        return Ok(Resolved {
            digest,
            source: component.display().to_string(),
            commit: String::new(),
            manifest,
            component: Vec::new(),
            resources,
        });
    }
    let manifest_path = match manifest_path {
        Some(path) => path.to_path_buf(),
        None => component
            .parent()
            .map(|dir| dir.join("extension.toml"))
            .ok_or_else(|| Error::Invalid("no manifest path".to_string()))?,
    };
    let manifest = std::fs::read_to_string(&manifest_path)?;
    let component_bytes = std::fs::read(component)?;
    let resources = match component.parent() {
        Some(dir) => read_resource_dir(&dir.join("resources"))?,
        None => Vec::new(),
    };
    Ok(Resolved {
        digest: Resolved::digest_of(&component_bytes),
        commit: String::new(),
        source: component.display().to_string(),
        manifest,
        component: component_bytes,
        resources,
    })
}

/// Whether an archive entry's path is a safe relative resource path:
/// no absolute root, no `..`, no backslash, no NUL, not empty. Shared by
/// the archive reader (gh #350's member ceiling runs on top of this) and the
/// resource-directory reader that installs a local package.
pub(crate) fn valid_archive_path(path: &str) -> bool {
    !path.is_empty()
        && !path.contains('\0')
        && !path.contains('\\')
        && !path.starts_with('/')
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

// ---------------------------------------------------------------------------
// Shared write plumbing
// ---------------------------------------------------------------------------

/// A process-unique suffix for a staging/temp name. Two writes in one process
/// (a test, `--all`) must not collide; the pid keeps two processes apart, and
/// the counter is enough because a name collision only costs a staging failure,
/// never a published one (gh #631).
pub(crate) fn next_seq() -> String {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    format!(
        "{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )
}

/// A staging directory (or tree) that removes itself on every path out.
///
/// A `Drop` guard rather than cleanup at each return: the install transaction
/// has six fallible steps and the git clone has four, and a row that checks for
/// leftovers must not depend on a future step remembering to clean up (gh #631,
/// slice 1's `ForkDirGuard` precedent).
pub(crate) struct RemoveOnDrop(pub(crate) PathBuf);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Read a package's `resources/` directory into `(relative path, bytes)`.
/// A missing directory is an empty bag, not an error.
pub(crate) fn read_resource_dir(dir: &Path) -> Result<Vec<(String, Vec<u8>)>, Error> {
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    let mut bag_bytes = 0u64;
    while let Some(current) = stack.pop() {
        for entry in std::fs::read_dir(&current)? {
            let entry = entry?;
            let path = entry.path();
            let meta = entry.metadata()?;
            if meta.is_dir() {
                stack.push(path);
                continue;
            }
            if !meta.is_file() {
                continue;
            }
            let rel = path
                .strip_prefix(dir)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();
            if !valid_archive_path(&rel) {
                return Err(Error::Invalid(format!(
                    "resource path `{rel}` is not a safe relative path"
                )));
            }
            if meta.len() > RESOURCE_FILE_MAX_BYTES {
                return Err(Error::Invalid(format!(
                    "resource `{rel}` is {} bytes, over the {RESOURCE_FILE_MAX_BYTES} byte per-file cap",
                    meta.len()
                )));
            }
            bag_bytes += meta.len();
            if bag_bytes > RESOURCE_PACKAGE_MAX_BYTES {
                return Err(Error::Invalid(format!(
                    "the resource bag exceeds the {RESOURCE_PACKAGE_MAX_BYTES} byte package cap"
                )));
            }
            files.push((rel, std::fs::read(&path)?));
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(files)
}

/// FR-DIST-9: fetch the zip, unpack the two files; the digest is
/// computed here (an archive URL carries no external claim - the
/// lockfile records what this fetch produced, and `ext update` compares
/// against it next time).
pub async fn resolve_archive(url: &str) -> Result<Resolved, Error> {
    let client = http_client()?;
    let (bytes, _) = fetch_bytes(&client, url, "application/zip, application/octet-stream").await?;
    let archive = read_archive(&bytes)?;
    let digest = if archive.component.is_empty() {
        Resolved::digest_of_package(&archive.manifest, &archive.resources)
    } else {
        Resolved::digest_of(&archive.component)
    };
    Ok(Resolved {
        digest,
        source: url.to_string(),
        commit: String::new(),

        manifest: archive.manifest,
        component: archive.component,
        resources: archive.resources,
    })
}

/// The official first-party repository: bare install names land here.
const OFFICIAL_REGISTRY_HOST: &str = "ghcr.io";
/// The official organization prefix bare names expand under.
const OFFICIAL_REGISTRY_ORG: &str = "misaalanshori/lca";
/// Shared with `channel`, which must recognize *our* refs before re-pointing a
/// default tag (and must not touch anyone else's).
pub(crate) use OFFICIAL_REGISTRY_HOST as OFFICIAL_HOST;
pub(crate) use OFFICIAL_REGISTRY_ORG as OFFICIAL_ORG;

/// Expand an official shorthand (gh #252, Docker-style): `name` and
/// `name:tag` (no slash) become `ghcr.io/misaalanshori/lca/name[:tag]`,
/// the tag defaulting to the current ABI line. Anything with a slash
/// (explicit OCI refs, archive URLs, git sources, local paths) — and
/// digest pins (`@`), which never had shorthand — passes through
/// untouched.
/// The **release** form of a user source (the authored one): the tag defaults
/// to the current ABI line. [`expand_shorthand_with`] is what a resolver calls,
/// with the channel this binary belongs to; this function is that rule with
/// [`Channel::Release`], and the channel rows use it to stay build-independent.
pub fn expand_shorthand(source: &str) -> String {
    if source.contains('/') || source.contains('\\') || source.contains('@') {
        return source.to_string();
    }
    let (name, tag) = match source.split_once(':') {
        Some((name, tag)) => (name, tag),
        None => (source, ""),
    };
    // No image name (`:tag`): leave it for the reference parser's
    // own error rather than inventing a path.
    if name.is_empty() {
        return source.to_string();
    }
    let tag = if tag.is_empty() {
        format!("abi-{}", lca_ext_abi::ABI_VERSION)
    } else {
        tag.to_string()
    };
    format!("{OFFICIAL_REGISTRY_HOST}/{OFFICIAL_REGISTRY_ORG}/{name}:{tag}")
}

/// What a reference names: a tag the registry resolves, or a digest pin whose
/// bytes are checked. The distinction is the whole point (gh #631): `@sha256:`
/// is a claim about *content*, and reading it as a tag both asks for the wrong
/// document and verifies nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RefTarget<'a> {
    /// A tag the registry resolves (`abi-0.7`, `unstable`, `b9653a3e`).
    Tag(&'a str),
    /// A `@sha256:` pin: the manifest is fetched *by digest* and its bytes must
    /// hash to this before the document is parsed.
    Digest(&'a str),
}

/// Split `host/repo/name[:tag]` or `host/repo/name@sha256:<hex>`.
///
/// The digest is split off **before** any colon is considered (gh #631): the
/// colon in `sha256:` belongs to the algorithm, so a tag-first parse made
/// `name@sha256` the image and the hex a tag - a 404 that taught nothing, and a
/// pin that verified nothing. The tag still comes after the last colon past the
/// last slash, so `host:5000/repo/name` parses right.
///
/// Gh #252: a reference with no slash is an official first-party shorthand — it
/// expands here first (see [`expand_shorthand`]), so this still only ever sees
/// full references.
fn split_oci_reference(reference: &str) -> Result<(&str, &str, RefTarget<'_>), Error> {
    let slash = reference.find('/').ok_or_else(|| {
        Error::Invalid(format!(
            "`{reference}` is not an OCI reference (no registry host)"
        ))
    })?;
    let (host, rest) = reference.split_at(slash);
    let rest = &rest[1..];
    let (name, target) = match rest.split_once('@') {
        Some((name, digest)) => (
            name,
            RefTarget::Digest(validated_digest(digest, reference)?),
        ),
        None => {
            let tag = match rest.rfind(':') {
                Some(colon) if colon > rest.rfind('/').unwrap_or(0) => &rest[colon + 1..],
                _ => "",
            };
            let name = if tag.is_empty() {
                rest
            } else {
                &rest[..rest.len() - tag.len() - 1]
            };
            (name, RefTarget::Tag(tag))
        }
    };
    if name.is_empty() {
        return Err(Error::Invalid(format!("`{reference}` has no image name")));
    }
    Ok((host, name, target))
}

/// Accept only a digest this build can actually verify: `sha256:` and 64
/// lowercase hex characters.
///
/// A pin that is not a digest is refused **by name** rather than treated as
/// something else (gh #631). Uppercase hex is refused too: [`verify_digest`]
/// compares byte-exactly against the lowercase form it computes, so accepting a
/// spelling that can never match would turn a typo into a lookup miss that
/// reads like a registry problem.
fn validated_digest<'a>(digest: &'a str, reference: &str) -> Result<&'a str, Error> {
    let hex = digest.strip_prefix("sha256:").ok_or_else(|| {
        Error::Invalid(format!(
            "`{reference}` pins a digest with an algorithm this build cannot verify - only \
             `@sha256:<64 hex>` is checked here, and an unchecked pin is not a pin"
        ))
    })?;
    if hex.len() != 64
        || !hex
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(Error::Invalid(format!(
            "`{reference}` is not a digest pin - after `@sha256:` there must be 64 lowercase hex \
             characters; anything else would be read as something it is not"
        )));
    }
    Ok(digest)
}

/// The media types the two blobs ride under (our convention: the
/// manifest's config blob carries `extension.toml`, layer0 carries the
/// component - documented in the authoring guide's publishing section).
const MANIFEST_MEDIA_TYPES: &str = "application/vnd.oci.image.manifest.v1+json,      application/vnd.docker.distribution.manifest.v2+json";
const WASM_LAYER: &str = "application/wasm";

/// FR-DIST-1: the OCI distribution protocol, anonymous pulls only
/// (the risk table's decision: authenticated registry support is the
/// part that may slip, the HTTPS archive covers distribution meanwhile).
pub async fn resolve_oci(reference: &str) -> Result<Resolved, Error> {
    // Gh #252: bare names expand to the official repository; gh #615/#646: the
    // channel decides the order (unstable first, then this build's ABI line).
    let candidates = channel::default_refs(reference, Channel::current());
    resolve_oci_candidates(reference, &candidates).await
}

/// [`resolve_oci`] over an explicit candidate list, in order (gh #646).
///
/// The first candidate that resolves wins; when every candidate fails, a
/// single-candidate call returns its own error unchanged (so a release
/// build's copy is exactly the one it always had), and a multi-candidate call
/// names **every** ref it tried before the last attempt's actionable sentence.
/// The list comes from [`channel::default_refs`] in production; the rows use the
/// same order against a mock registry.
///
/// # Errors
///
/// The last candidate's [`Error`] when there is one candidate, or a summary
/// naming all tried refs and the last error when there are several.
pub async fn resolve_oci_candidates(
    source: &str,
    candidates: &[String],
) -> Result<Resolved, Error> {
    let Some(last) = candidates.last() else {
        return Err(Error::Invalid(
            "no registry reference to resolve".to_string(),
        ));
    };
    let mut tried: Vec<String> = Vec::with_capacity(candidates.len());
    let mut failure: Option<Error> = None;
    for candidate in candidates {
        match resolve_oci_one(candidate).await {
            Ok(mut resolved) => {
                // The lockfile keeps the source the user named (a bare name
                // re-applies the channel rule on the next update); the chosen
                // candidate is what the digest came from.
                resolved.source = source.to_string();
                return Ok(resolved);
            }
            Err(err) => {
                tried.push(tag_of(candidate).unwrap_or_else(|| candidate.clone()));
                failure = Some(err);
                if candidate == last {
                    break;
                }
            }
        }
    }
    let Some(failure) = failure else {
        return Err(Error::Invalid(
            "no registry reference could be resolved".to_string(),
        ));
    };
    if candidates.len() == 1 {
        return Err(failure);
    }
    let tried = tried
        .iter()
        .map(|tag| format!("`{tag}`"))
        .collect::<Vec<_>>()
        .join(", ");
    // Both channels told us they do not have this name. The single-attempt copy
    // (a release build) points at `:unstable`, which an unstable build has
    // already tried, so the multi-attempt sentence names both and points at a
    // tag the user can actually choose.
    if matches!(failure, Error::MissingArtifact { .. }) {
        return Err(Error::Fetch(format!(
            "no artifact for `{source}` was found; tried {tried}. The unstable channel \
             publishes a curated first-party set and the line tag publishes the release \
             set, so this name is in neither yet. Check the name, or install a specific \
             tag with `lca ext install {source}:<tag>`."
        )));
    }
    // A transport or refusal failure keeps its own actionable sentence, with
    // the tried list appended so a user can see where it looked.
    Err(Error::Fetch(format!("{failure} (after trying {tried})")))
}

/// The tag a resolved reference names, for the refusal sentence.
fn tag_of(reference: &str) -> Option<String> {
    match split_oci_reference(reference) {
        Ok((_host, _name, RefTarget::Tag(tag))) => Some(tag.to_string()),
        _ => None,
    }
}

async fn resolve_oci_one(expanded: &str) -> Result<Resolved, Error> {
    let (host, name, target) = split_oci_reference(expanded)?;
    // A tag has a default; a digest pin is exactly what it says and is never
    // substituted (gh #631).
    let (tag, pin) = match target {
        RefTarget::Tag(tag) => (if tag.is_empty() { "latest" } else { tag }, None),
        RefTarget::Digest(digest) => (digest, Some(digest)),
    };
    let client = http_client()?;
    let scheme = if host.starts_with("localhost") || host.starts_with("127.0.0.1") {
        "http"
    } else {
        "https"
    };
    let base = format!("{scheme}://{host}/v2/{name}");
    let image = name;
    let mut token = Bearer::default();
    // The manifest is the one request whose failure carries the absence
    // meaning, so it is the one that names the artifact (gh #615). Blobs below
    // ask with no identity: a missing blob is a broken registry, not "not
    // published yet", and saying otherwise would send a user to rebuild.
    let (manifest_bytes, _headers) = fetch_oci(
        &client,
        &format!("{base}/manifests/{tag}"),
        MANIFEST_MEDIA_TYPES,
        image,
        &mut token,
        Some(Artifact { image, tag }),
    )
    .await?;
    // FR-DIST-4 (gh #631): a digest pin is checked against the manifest bytes
    // *before* the document is parsed, so no field of an unverified manifest can
    // steer a later request. A tag has nothing to check at this point - its
    // config and layer digests are verified per blob below.
    if let Some(digest) = pin {
        verify_digest(digest, &manifest_bytes)?;
    }
    let manifest_json: serde_json::Value = serde_json::from_slice(&manifest_bytes)
        .map_err(|err| Error::Fetch(format!("registry manifest is not JSON: {err}")))?;

    let blob_digest = |descriptor: &serde_json::Value| -> Result<String, Error> {
        descriptor
            .get("digest")
            .and_then(|d| d.as_str())
            .map(str::to_string)
            .ok_or_else(|| Error::Invalid("registry manifest has an undigested blob".to_string()))
    };

    // Config blob = extension.toml (our publishing convention), with layer1 as
    // the fallback a two-layer artifact would use.
    //
    // Each path verifies against **its own** descriptor (gh #631). The fallback
    // used to verify layer1's bytes against `config_digest` afterwards, which no
    // two-layer artifact can ever satisfy: the config digest does not describe
    // layer1's bytes, so the fallback failed with `DigestMismatch` 100% of the
    // time. One verification per arm, with the digest that arm actually fetched.
    let config_digest = blob_digest(
        manifest_json
            .get("config")
            .unwrap_or(&serde_json::Value::Null),
    )?;
    let (extension_toml, _) = match fetch_oci(
        &client,
        &format!("{base}/blobs/{config_digest}"),
        "*",
        image,
        &mut token,
        None,
    )
    .await
    {
        Ok(found) => {
            verify_digest(&config_digest, &found.0)?;
            found
        }
        Err(config_err) => {
            let layer = manifest_json
                .get("layers")
                .and_then(|l| l.as_array())
                .and_then(|layers| layers.get(1))
                .ok_or(config_err)?;
            let digest = blob_digest(layer)?;
            let found = fetch_oci(
                &client,
                &format!("{base}/blobs/{digest}"),
                "*/*",
                image,
                &mut token,
                None,
            )
            .await?;
            verify_digest(&digest, &found.0)?;
            found
        }
    };
    let extension_toml = String::from_utf8(extension_toml)
        .map_err(|_| Error::Invalid("the manifest blob is not UTF-8".to_string()))?;

    let layer = manifest_json
        .get("layers")
        .and_then(|l| l.as_array())
        .and_then(|layers| layers.first())
        .ok_or_else(|| Error::Invalid("registry manifest has no layers".to_string()))?;
    if layer.get("mediaType").and_then(|m| m.as_str()) != Some(WASM_LAYER)
        && !layer
            .get("mediaType")
            .and_then(|m| m.as_str())
            .is_some_and(|m| m.contains("wasm"))
    {
        return Err(Error::Invalid(format!(
            "the first layer is {}, not a WebAssembly component",
            layer
                .get("mediaType")
                .and_then(|m| m.as_str())
                .unwrap_or("missing")
        )));
    }
    let layer_digest = blob_digest(layer)?;
    let (component, _) = fetch_oci(
        &client,
        &format!("{base}/blobs/{layer_digest}"),
        "*/*",
        image,
        &mut token,
        None,
    )
    .await?;
    verify_digest(&layer_digest, &component)?;

    Ok(Resolved {
        digest: Resolved::digest_of(&component),
        commit: String::new(),
        source: expanded.to_string(),
        manifest: extension_toml,
        component,
        // ponytail: OCI carries no `resources` layer, so an OCI install
        // resolves an empty bag. This is deliberate, not silent: the
        // first-party resource consumer (openai-compatible) serves the same
        // bag from the compiled-in table (ADR-0032), and the HTTPS archive
        // and local-path installs carry resources fully. A *third-party*
        // OCI package that declares a bag gets none - the ceiling. Refusing
        // here instead was tried and reverted: every published artifact
        // declares `resources`, so a hard error broke the shipped install
        // path. Add the third layer (and the publish-script change) when a
        // third-party OCI package needs a bag.
        resources: Vec::new(),
    })
}

#[cfg(test)]
mod sequencing {
    //! The shared temp/staging name rule (gh #631).

    use super::next_seq;

    /// Verifies: gh #631 - a temp name is unique **per call**, not only per
    /// destination. Two writes in one process must not be able to stage through
    /// the same file (their bytes would interleave into one document neither of
    /// them wrote), and two processes must not share one either, which is what
    /// the pid is for.
    ///
    /// A constant suffix passes every sequential write a test can do - the
    /// staging file is renamed away before the next write starts - so this pins
    /// the property the name exists for rather than the writes that happen to
    /// hide it.
    #[test]
    fn a_temp_suffix_is_unique_per_call_and_names_its_process() {
        let first = next_seq();
        let second = next_seq();
        assert_ne!(first, second, "two calls must not stage through one file");
        let pid = std::process::id().to_string();
        assert!(
            first.starts_with(&format!("{pid}-")),
            "the pid keeps two processes apart: {first}"
        );
        assert!(
            second.starts_with(&format!("{pid}-")),
            "the pid keeps two processes apart: {second}"
        );
    }
}
