//! The install tree (SRDD's extension-tree paragraph, FR-DIST-6): where the
//! component, the manifest, the approved-grant denials and the lockfile live, and
//! the only writer of them.
//!
//! The tree is content-addressed by digest (FR-DIST-8), so a load never re-resolves
//! a moving tag. `install` validates the manifest's name before it joins anything
//! onto the filesystem - that name is attacker-influenced.
//!
//! **An install is one transaction (gh #631).** Every path stages the whole
//! package under `.staging-<name>-<seq>`, verifies what was actually written,
//! and only then publishes it by renaming the staging directory into place
//! (moving the previous version aside first, on Windows where a rename cannot
//! replace a directory). The lockfile is loaded before the tree is touched and
//! saved after the swap; a failure at any point restores the previous version
//! and the previous lockfile entry. A half-written tree next to a lockfile
//! naming the old version used to be an observable state, and the next
//! `ext update` compared the half-written manifest against itself and applied
//! widened grants without asking.
//!
//! Nothing here locks the tree against a second process. Two concurrent
//! installs of the *same* extension can therefore interleave their swaps, but
//! each swap publishes a complete directory and each lockfile save is atomic
//! (temp + rename), so the outcome is one of the two versions with a lockfile
//! that names it - or, in the narrowest window, tree and lockfile disagreeing,
//! which is exactly the state `update_consent` refuses to trust and re-asks
//! about. A lock would remove that prompt, not that inconsistency class, and
//! every install in this product is user-initiated and serial.

use std::path::{Path, PathBuf};

use super::Error;
use super::Resolved;
use super::consent::{grant_hash, validate_extension_name};
use super::lockfile::{LockEntry, Lockfile};
use super::{RemoveOnDrop, next_seq};

// ---------------------------------------------------------------------------
// The install tree (SRDD's extension-tree paragraph)
// ---------------------------------------------------------------------------

/// Where extensions install: `<root>` is the user data directory's
/// `extensions` tree; the lockfile sits at its top (FR-DIST-6).
pub struct InstallTree {
    root: PathBuf,
}
impl InstallTree {
    /// The tree under a root directory.
    pub fn new(root: impl Into<PathBuf>) -> InstallTree {
        InstallTree { root: root.into() }
    }

    /// The tree's root directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Where the lockfile lives.
    pub fn lockfile_path(&self) -> PathBuf {
        self.root.join("lockfile.json")
    }

    /// The installed component's path, named by its content digest
    /// (digest-as-filename is what makes load-by-digest structural,
    /// FR-DIST-8).
    pub fn component_path(&self, name: &str, digest: &str) -> PathBuf {
        self.root.join(name).join(component_file(digest))
    }

    /// The installed manifest's path.
    pub fn manifest_path(&self, name: &str) -> PathBuf {
        self.root.join(name).join("extension.toml")
    }

    /// Where one installed extension keeps its compiled copy (gh #770):
    /// `<extensions>/<name>/compiled`, replaced wholesale on update and
    /// removed with the extension.
    pub fn compiled_dir(&self, name: &str) -> PathBuf {
        self.root.join(name).join("compiled")
    }

    /// The denial journal `ext info` counts (FR-EXT-9).
    pub fn denials_path(&self, name: &str) -> PathBuf {
        self.root.join(name).join("denials.jsonl")
    }

    /// Write one verified artifact into the tree and record it, as one
    /// transaction (gh #631).
    ///
    /// Stages, verifies, publishes, then records. On any failure the previous
    /// version is still installed, the lockfile still names it, and no staging
    /// directory survives.
    pub fn install(&self, resolved: Resolved) -> Result<LockEntry, Error> {
        let manifest = resolved.manifest.clone();
        let value: toml::Value = manifest
            .parse()
            .map_err(|err| Error::Invalid(format!("manifest does not parse: {err}")))?;
        let name = value
            .get("name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| Error::Invalid("manifest has no name".to_string()))?
            .to_string();
        // The name is joined onto the install tree, so it must satisfy the
        // loader's identifier rules here, before any write: a manifest is
        // attacker-influenced and `name = ".."` would otherwise escape the
        // tree (the loader's `Manifest::parse` is the authority; this is the
        // same rule, enforced at the write boundary too).
        validate_extension_name(&name)?;
        let entry = LockEntry {
            digest: resolved.digest.clone(),
            package_digest: resolved.package_digest(),
            source: resolved.source.clone(),
            commit: resolved.commit.clone(),
            grant_hash: grant_hash(&manifest)?,
            version: value
                .get("version")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            abi: value
                .get("abi")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
        };
        // ADR-0030: the package's `resources/` bag. Declared-vs-shipped
        // strictness like `worlds`: every resource's top-level kind must be
        // in the manifest's `resources`, checked before anything is written
        // so a refused install leaves no partial tree.
        let declared: Vec<String> = value
            .get("resources")
            .and_then(|v| v.as_array())
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        for (rel, _) in &resolved.resources {
            // A `Resolved` is public API, so the bag's paths are checked here
            // as well as at archive unpack: a `..` segment would join onto the
            // staging directory and then be published.
            if !super::valid_archive_path(rel) {
                return Err(Error::Invalid(format!(
                    "resource path `{rel}` is not a safe relative path"
                )));
            }
            let kind = rel.split('/').next().unwrap_or_default();
            if !declared.iter().any(|declared| declared == kind) {
                return Err(Error::Invalid(format!(
                    "resource `{rel}` has kind `{kind}`, which the manifest does not declare (add it to `resources = [...]`)"
                )));
            }
        }
        // Load the lockfile before touching anything: a corrupt lockfile must
        // stop the transaction at its cheapest point, not after a swap.
        let mut lock = Lockfile::load(&self.lockfile_path())?;
        let seq = next_seq();
        let dir = self.root.join(&name);
        let staging = self.root.join(format!(".staging-{name}-{seq}"));
        let backup = self.root.join(format!(".old-{name}-{seq}"));
        // Every early return between here and the publish removes the staging
        // directory; after the publish it no longer exists, so this is a no-op.
        let _cleanup = RemoveOnDrop(staging.clone());
        self.stage(&name, &resolved, &staging)?;
        self.verify(&resolved, &entry, &staging)?;

        let previous = dir.exists().then_some(backup.as_path());
        if let Some(backup) = previous {
            // Windows cannot rename over a directory, so the swap is two
            // renames on every platform (one code path, tested on all three).
            std::fs::rename(&dir, backup)?;
            if let Err(err) = std::fs::rename(&staging, &dir) {
                let _ = std::fs::rename(backup, &dir);
                return Err(err.into());
            }
        } else {
            std::fs::rename(&staging, &dir)?;
        }
        lock.extensions.insert(name.clone(), entry.clone());
        if let Err(err) = lock.save(&self.lockfile_path()) {
            // Take the new version back out and put the old one back: the
            // lockfile save is the transaction's commit point, so its failure
            // must leave nothing published.
            let _ = std::fs::rename(&dir, &staging);
            if let Some(backup) = previous {
                let _ = std::fs::rename(backup, &dir);
            }
            return Err(err);
        }
        // The old version's directory (and with it the old `<digest>.wasm`)
        // goes away with the backup, so no stale blob is left behind.
        if let Some(backup) = previous {
            let _ = std::fs::remove_dir_all(backup);
        }
        Ok(entry)
    }

    /// Write the whole package under `staging` (never into `<root>/<name>`).
    ///
    /// A reinstall replaces the bag wholesale, so a file the new version
    /// dropped cannot linger from the previous one: the staging directory is
    /// fresh, and the published rename replaces the old directory entirely.
    fn stage(&self, name: &str, resolved: &Resolved, staging: &Path) -> Result<(), Error> {
        std::fs::create_dir_all(staging)?;
        // The denial journal is the extension's history, not part of the
        // package (FR-EXT-9: `ext info` counts it), so an update carries it
        // across instead of publishing a directory without it. It is absent
        // for an extension that has never been denied anything.
        let journal = self.denials_path(name);
        if journal.is_file() {
            std::fs::copy(&journal, staging.join("denials.jsonl"))?;
        }
        std::fs::write(staging.join("extension.toml"), &resolved.manifest)?;
        if !resolved.component.is_empty() {
            std::fs::write(
                staging.join(component_file(&resolved.digest)),
                &resolved.component,
            )?;
        }
        for (rel, bytes) in &resolved.resources {
            let target = staging.join("resources").join(rel);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&target, bytes)?;
        }
        Ok(())
    }

    /// Verify what is on disk under `staging`, not what the resolver
    /// remembered: the digest every later load uses (FR-DIST-8) is recomputed
    /// from the published bytes, the manifest must parse, and the authority
    /// hash must match the one about to be recorded.
    fn verify(&self, resolved: &Resolved, entry: &LockEntry, staging: &Path) -> Result<(), Error> {
        let manifest = std::fs::read_to_string(staging.join("extension.toml"))?;
        manifest
            .parse::<toml::Value>()
            .map_err(|err| Error::Invalid(format!("staged manifest does not parse: {err}")))?;
        if grant_hash(&manifest)? != entry.grant_hash {
            return Err(Error::Invalid(
                "the staged manifest does not hash to the authority recorded for it".to_string(),
            ));
        }
        if !resolved.component.is_empty() {
            let bytes = std::fs::read(staging.join(component_file(&resolved.digest)))?;
            let actual = Resolved::digest_of(&bytes);
            if actual != resolved.digest {
                return Err(Error::DigestMismatch {
                    expected: resolved.digest.clone(),
                    actual,
                });
            }
        }
        Ok(())
    }

    /// Read an installed component by its recorded digest
    /// (FR-DIST-8: the lockfile decides, no network is consulted), and verify
    /// its bytes against that digest (FR-DIST-10, gh #770): a changed file is
    /// `Error::DigestMismatch`, never silently loaded.
    pub fn component(&self, name: &str, digest: &str) -> Result<Vec<u8>, Error> {
        let path = self.component_path(name, digest);
        let bytes =
            std::fs::read(&path).map_err(|err| Error::Io(format!("{}: {err}", path.display())))?;
        super::verify_digest(digest, &bytes)?;
        Ok(bytes)
    }

    /// Read an installed manifest.
    pub fn manifest(&self, name: &str) -> Result<String, Error> {
        std::fs::read_to_string(self.manifest_path(name))
            .map_err(|err| Error::Io(format!("{}: {err}", self.manifest_path(name).display())))
    }

    /// Read an installed package's `resources/` bag, sorted by path.
    pub fn resources(&self, name: &str) -> Result<Vec<(String, Vec<u8>)>, Error> {
        super::read_resource_dir(&self.root.join(name).join("resources"))
    }

    /// The identity of what is installed: the recorded one, or for an older
    /// entry the one of the files on disk (gh #727).
    pub fn installed_package_digest(&self, name: &str, entry: &LockEntry) -> Result<String, Error> {
        if !entry.package_digest.is_empty() {
            return Ok(entry.package_digest.clone());
        }
        let manifest = self.manifest(name)?;
        let resources = self.resources(name)?;
        Ok(super::package_digest(&manifest, &entry.digest, &resources))
    }

    /// Forget one extension: tree and lockfile record.
    pub fn remove(&self, name: &str) -> Result<bool, Error> {
        // The name arrives from the lockfile, which is a file on disk: an
        // edited entry `"../credentials"` would otherwise be handed straight
        // to `remove_dir_all` and delete outside the tree (gh #631).
        validate_extension_name(name)?;
        let mut lock = Lockfile::load(&self.lockfile_path())?;
        let removed = lock.extensions.remove(name).is_some();
        if removed {
            lock.save(&self.lockfile_path())?;
            let _ = std::fs::remove_dir_all(self.root.join(name));
        }
        Ok(removed)
    }

    /// Every installed record (name, entry), sorted by name.
    pub fn list(&self) -> Result<Vec<(String, LockEntry)>, Error> {
        Ok(Lockfile::load(&self.lockfile_path())?
            .extensions
            .into_iter()
            .collect())
    }

    /// One record, when installed.
    pub fn entry(&self, name: &str) -> Result<Option<LockEntry>, Error> {
        Ok(Lockfile::load(&self.lockfile_path())?
            .extensions
            .get(name)
            .cloned())
    }

    /// How many denials `ext info` should show (FR-EXT-9): lines in the
    /// extension's journal; absent means none.
    pub fn denial_count(&self, name: &str) -> usize {
        std::fs::read_to_string(self.denials_path(name))
            .map(|text| text.lines().filter(|line| !line.trim().is_empty()).count())
            .unwrap_or(0)
    }
}

/// The file name a component is stored under (`sha256-<hex>.wasm`).
fn component_file(digest: &str) -> String {
    format!("{}.wasm", digest.replace(':', "-"))
}
