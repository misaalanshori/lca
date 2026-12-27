//! The four resolvers (FR-DIST-1/5/9): a local path, an HTTPS archive, an OCI
//! reference through the token dance, and the shorthand expansion.
//!
//! Split out of `tests/registry.rs`; the two loopback mock registries live in
//! `support.rs` with the other shared fixtures.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use super::support::{
    MANIFEST, MANIFEST_COMMENTED, component, mock_oci, mock_oci_pinned, mock_oci_serving,
    mock_oci_two_layer,
};
use lca_registry::{resolve, resolve_archive, resolve_local, resolve_oci};

// Verifies: FR-DIST-5 - a local path install reads both files and
// applies the same downstream consent flow (identical Resolved shape).
#[test]
fn a_local_path_resolves_to_the_same_shape() {
    let dir = lca_testkit::scratch_path("lca-registry-local");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    std::fs::write(dir.join("extension.toml"), MANIFEST).expect("manifest");
    std::fs::write(dir.join("component.wasm"), component()).expect("component");

    let resolved = resolve_local(&dir.join("component.wasm"), None).expect("resolve");
    assert_eq!(resolved.manifest, MANIFEST);
    assert_eq!(resolved.component, component());
    assert_eq!(
        resolved.digest,
        lca_registry::Resolved::digest_of(&component())
    );
    assert!(resolved.source.ends_with("component.wasm"));
    let _ = std::fs::remove_dir_all(&dir);
}

// Verifies: FR-DIST-9 - the plain HTTPS(-style) archive source fetches,
// unpacks, and digests exactly like the OCI path does.
#[tokio::test]
async fn an_archive_url_resolves_through_the_shared_path() {
    let packed = lca_registry::pack_archive(MANIFEST, &component()).expect("pack");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 8192];
            let _ = stream.read(&mut buf).await;
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/zip\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                packed.len()
            );
            let _ = stream.write_all(head.as_bytes()).await;
            let _ = stream.write_all(&packed).await;
        }
    });
    let url = format!("http://{addr}/word-count-abi-0.4.zip");
    let resolved = resolve_archive(&url).await.expect("resolve");
    assert_eq!(resolved.manifest, MANIFEST);
    assert_eq!(resolved.component, component());
    assert_eq!(
        resolved.digest,
        lca_registry::Resolved::digest_of(&component())
    );
    assert_eq!(resolved.source, url);

    // Dispatch: the same fn for any https URL.
    let via_dispatch = resolve(&url, None).await.expect("dispatch");
    assert_eq!(via_dispatch, resolved);
}

// Verifies: FR-DIST-2/FR-DIST-4 (a download that cannot finish leaves the
// installed version working: resolution returns a whole component or an
// error, and only a complete resolve reaches the tree).
#[tokio::test]
async fn an_interrupted_download_leaves_the_installed_version_working() {
    let packed = lca_registry::pack_archive(MANIFEST, &component()).expect("pack");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 8192];
            let _ = stream.read(&mut buf).await;
            // Promise the whole archive, deliver half, then close.
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/zip\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                packed.len()
            );
            let _ = stream.write_all(head.as_bytes()).await;
            let _ = stream.write_all(&packed[..packed.len() / 2]).await;
            let _ = stream.shutdown().await;
        }
    });

    // Install v1 from a complete copy.
    let root = lca_testkit::scratch_path("lca-registry-interrupted");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("mkdir");
    let tree = lca_registry::InstallTree::new(root);
    let digest = lca_registry::Resolved::digest_of(&component());
    tree.install(lca_registry::Resolved {
        digest: digest.clone(),
        source: "https://example.invalid/word-count.zip".to_string(),
        commit: String::new(),
        manifest: MANIFEST.to_string(),
        component: component(),
        resources: Vec::new(),
    })
    .expect("install v1");

    // The interrupted update fails without touching the tree.
    let url = format!("http://{addr}/word-count-abi-0.4.zip");
    let err = resolve_archive(&url)
        .await
        .expect_err("the interrupted download fails");
    assert!(!err.to_string().is_empty(), "a real error, not a panic");
    let entry = tree
        .entry("word-count")
        .expect("entry")
        .expect("the old version is still installed");
    assert_eq!(entry.digest, digest, "the installed version is untouched");
}

// Verifies: FR-DIST-1 (OCI with the built-in client, no external tool -
// FR-DIST-2) and FR-DIST-3: both digests are verified before the
// result is returned, and a lying registry is refused (FR-DIST-4's
// trigger: nothing reaches the store).
#[tokio::test]
async fn oci_resolution_verifies_both_digests() {
    let (reference, server) = mock_oci(false).await;
    let resolved = resolve_oci(&format!("{reference}:abi-0.4"))
        .await
        .expect("resolve");
    assert_eq!(resolved.manifest, MANIFEST);
    assert_eq!(resolved.component, component());
    assert_eq!(
        resolved.digest,
        lca_registry::Resolved::digest_of(&component())
    );
    assert_eq!(resolved.source, format!("{reference}:abi-0.4"));

    // The default tag when the reference carries none (moving-tag
    // installs spell theirs out; bare names resolve to `latest`).
    let resolved = resolve_oci(&reference).await.expect("default tag");
    assert_eq!(resolved.component, component());
    server.abort();

    // A registry whose layer digest does not match the bytes it then
    // serves: refused at resolve time, so FR-DIST-4's delete never has
    // to happen - nothing was written.
    let (reference, server) = mock_oci(true).await;
    let err = resolve_oci(&format!("{reference}:abi-0.4"))
        .await
        .expect_err("digest lie");
    assert!(
        matches!(err, lca_registry::Error::DigestMismatch { .. }),
        "{err}"
    );
    server.abort();
}

// Verifies: reference splitting survives registry hosts with ports and
// untagged names (the update path rebuilds tags from these parts).
// Gh #252: bare names now expand instead of erroring, so the error
// case is the nameless `:tag`.
#[test]
fn oci_references_split_host_name_and_tag() {
    // Exercised through resolve_local's absence here: the splitter is
    // private, so its behavior shows up as successful resolves above
    // (mock server addresses carry host:port) and clear errors below.
    let err = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(async { resolve_oci(":tag").await })
        .expect_err("no name");
    assert!(err.to_string().contains("not an OCI reference"), "{err}");
}

// ---------------------------------------------------------------------------
// gh #631: an OCI `@sha256:` pin is a claim about bytes
//
// `split_oci_reference` ran `rfind(':')` *inside* the digest suffix, so
// `name@sha256:<hex>` parsed as image `name@sha256` and tag `<hex>`: a 404 that
// taught nothing, and a pin that was never checked. A digest reference must
// parse as a digest, be **sent as a digest**, and have the manifest's bytes
// verified against it before anything is parsed or unpacked.
// ---------------------------------------------------------------------------

/// **The issue's row, accepted side.** A matching pin installs, and the request
/// line carries the digest - not a tag derived from it.
// Verifies: FR-DIST-3 (the digest is checked before anything runs).
#[tokio::test]
async fn a_digest_reference_is_verified_before_unpacking() {
    let mock = mock_oci_pinned().await;
    let digest = mock.manifest_digest();

    let resolved = resolve_oci(&format!("{}@{digest}", mock.reference))
        .await
        .expect("a matching pin installs");
    assert_eq!(resolved.manifest, MANIFEST, "the verified manifest is used");
    assert_eq!(resolved.component, component());

    let paths = mock.paths();
    let manifest_request = paths
        .iter()
        .find(|path| path.contains("/manifests/"))
        .expect("a manifest request was made");
    assert_eq!(
        manifest_request,
        &format!("/v2/example/word-count/manifests/{digest}"),
        "the digest is the manifest reference, not a tag (all: {paths:?})"
    );
    mock.server.abort();
}

/// **The issue's row, refused side.** Bytes that do not hash to the pin are
/// refused before the document is parsed, so nothing is unpacked and the
/// component is never even requested.
// Verifies: FR-DIST-4 (a mismatch refuses and nothing is written).
#[tokio::test]
async fn a_manifest_that_does_not_match_the_pin_is_refused_before_unpacking() {
    let mock = mock_oci_pinned().await;
    let wrong = format!("sha256:{}", "0".repeat(64));

    let err = resolve_oci(&format!("{}@{wrong}", mock.reference))
        .await
        .expect_err("a manifest that does not hash to the pin cannot install");
    assert!(
        matches!(err, lca_registry::Error::DigestMismatch { .. }),
        "the refusal is the digest check itself: {err}"
    );
    let paths = mock.paths();
    assert!(
        paths.iter().any(|path| path.contains("/manifests/")),
        "the manifest was asked for: {paths:?}"
    );
    assert!(
        !paths.iter().any(|path| path.contains("/blobs/")),
        "nothing past the manifest was fetched: {paths:?}"
    );
    mock.server.abort();
}

/// A pin that is not a digest is refused by name rather than read as something
/// it is not. The host is a closed loopback port so a parse that wrongly
/// *succeeds* fails fast instead of reaching a real registry.
#[tokio::test]
async fn a_pin_that_is_not_a_digest_is_refused_by_name() {
    for bad in [
        "@sha256:deadbeef", // too short
        "@sha256:XYZ",      // not hex
        "@sha256:",         // empty
        "@md5:abc",         // an algorithm this build cannot verify
        "@sha256:AABBCCDD", // uppercase can never match the computed form
    ] {
        let err = resolve_oci(&format!("127.0.0.1:1/example/word-count{bad}"))
            .await
            .expect_err("a pin that is not a digest cannot resolve");
        assert!(
            matches!(err, lca_registry::Error::Invalid(_)),
            "{bad}: refused as invalid, not fetched: {err}"
        );
        let text = err.to_string();
        assert!(
            text.contains("digest") || text.contains("pin"),
            "{bad}: the sentence says what is wrong: {text}"
        );
    }
}

/// A digest pin names no tag, so the channel rule must not re-point it: on the
/// unstable channel a pinned first-party ref would otherwise come back as
/// `name@sha256` plus a swapped tag.
#[test]
fn a_digest_pin_is_never_channel_swapped() {
    let pinned = format!(
        "ghcr.io/misaalanshori/lca/antigravity@sha256:{}",
        "a".repeat(64)
    );
    assert_eq!(
        lca_registry::catalog_ref_for_channel(&pinned, lca_registry::Channel::Unstable),
        pinned
    );
}

/// **The fallback revision.** A two-layer artifact carries `extension.toml` in
/// `layers[1]` with no config blob at all. The fallback fetched layer1 and then
/// verified it against `config_digest`, which no such artifact can satisfy - so
/// the layout failed 100% of the time with `DigestMismatch`.
///
/// Both layers: the honest layout installs, and a claimed digest that does not
/// describe the bytes is still refused, so "verifies" is not "accepts".
// Verifies: FR-DIST-3 (each blob is checked against its own descriptor).
#[tokio::test]
async fn an_extension_toml_in_a_second_layer_verifies_against_its_own_digest() {
    let (reference, server) = mock_oci_two_layer(false).await;
    let resolved = resolve_oci(&format!("{reference}:abi-0.4"))
        .await
        .expect("the two-layer layout installs");
    assert_eq!(
        resolved.manifest, MANIFEST,
        "layer1's bytes are the manifest"
    );
    assert_eq!(resolved.component, component());
    server.abort();

    // The control: the fallback verifies layer1 against layer1's own claimed
    // digest, so a registry that lies about it is refused rather than trusted.
    let (reference, server) = mock_oci_two_layer(true).await;
    let err = resolve_oci(&format!("{reference}:abi-0.4"))
        .await
        .expect_err("a second layer that does not match its digest cannot install");
    assert!(
        matches!(err, lca_registry::Error::DigestMismatch { .. }),
        "the refusal is the digest check, on layer1's own descriptor: {err}"
    );
    server.abort();
}

// Verifies: FR-CFG-6 (the update check's transport: plain_get fetches
// over the same closed-stack client the OCI path uses, with the header
// the API demands; the check's once-a-day decisions are covered in
// crates/lca-cli/tests/update_check.rs).
#[tokio::test]
async fn plain_get_fetches_a_body_over_the_shared_client() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 8192];
            let _ = stream.read(&mut buf).await;
            let payload = br#"{"tag_name":"phase6-0.2.0"}"#;
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                payload.len()
            );
            let _ = stream.write_all(head.as_bytes()).await;
            let _ = stream.write_all(payload).await;
        }
    });
    let body = lca_registry::plain_get(&format!("http://{addr}/latest"))
        .await
        .expect("get");
    assert_eq!(body, br#"{"tag_name":"phase6-0.2.0"}"#);
}

// Verifies: FR-DIST-5 / ADR-0030 (a directory installs as a data-only
// package: manifest plus `resources/`, no component).
#[test]
fn a_local_directory_resolves_as_a_data_only_package() {
    let root = lca_testkit::scratch_path("lca-registry-data-local");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("resources/skills/pack")).expect("mkdir");
    std::fs::write(
        root.join("extension.toml"),
        "name = \"skill-pack\"\nversion = \"1.0.0\"\nabi = \"0.4\"\nworlds = []\nresources = [\"skills\"]\n",
    )
    .expect("manifest");
    std::fs::write(
        root.join("resources/skills/pack/SKILL.md"),
        "name: pack\n---\nbody",
    )
    .expect("skill");

    let resolved = resolve_local(&root, None).expect("resolve");
    assert!(resolved.component.is_empty());
    assert_eq!(resolved.resources.len(), 1);
    assert_eq!(resolved.resources[0].0, "skills/pack/SKILL.md");
}

// Verifies: gh #252 - bare names expand to the official repository
// (default tag tracks the ABI line); explicit refs pass through.
#[test]
fn bare_names_expand_to_the_official_repository() {
    // The default tag tracks the ABI line, so it is derived: a literal here
    // would redden on every line move while saying nothing about the rule.
    assert_eq!(
        lca_registry::expand_shorthand("antigravity"),
        format!(
            "ghcr.io/misaalanshori/lca/antigravity:abi-{}",
            lca_ext_abi::ABI_VERSION
        )
    );
    assert_eq!(
        lca_registry::expand_shorthand("antigravity:unstable"),
        "ghcr.io/misaalanshori/lca/antigravity:unstable"
    );
    assert_eq!(
        lca_registry::expand_shorthand("antigravity:1.0.1"),
        "ghcr.io/misaalanshori/lca/antigravity:1.0.1"
    );
    for untouched in [
        "ghcr.io/misaalanshori/lca/antigravity:abi-0.6",
        "quay.io/team/ext:1.0",
        "https://example.invalid/ext.zip",
        "./path/to/ext.wasm",
        "git+https://example.invalid/repo",
    ] {
        assert_eq!(lca_registry::expand_shorthand(untouched), untouched);
    }
}

// ---------------------------------------------------------------------------
// gh #615: what a registry status *means*, in the user's words
//
// The line move (gh #407) published no `abi-0.7` artifact yet, so a bare name
// failed with `fetch failed: ...: HTTP401 and the token endpoint answered 403
// Forbidden` - two registry statuses and no next step. The three shapes below
// are the ones a registry actually produces, and each has a different fix, so
// each gets its own sentence.
// ---------------------------------------------------------------------------

/// A missing tag is reported as a **missing tag**, naming the line and what to
/// do: the same sentence for both wire shapes, because the meaning is the same
/// - a `404` (a plain registry) and ghcr's `401`-then-refused-anonymous-token
/// dance for an absent package are the same fact.
#[tokio::test]
async fn a_missing_abi_line_tag_names_the_line_and_the_next_release() {
    let line = lca_ext_abi::ABI_VERSION;
    for statuses in [
        // A registry that answers 404 for an absent tag.
        vec!["404 Not Found"],
        // ghcr's shape for an absent *package*: challenge, then the anonymous
        // token is refused.
        vec!["401 Unauthorized", "403 Forbidden"],
        // ghcr's shape for an absent *tag* (measured 2026-11-24 against the
        // real registry): challenge, token issued, manifest 404.
        vec!["401 Unauthorized", "200 OK", "404 Not Found"],
    ] {
        let (base, server) = super::support::mock_statuses(statuses.clone()).await;
        let err = resolve_oci(&format!("{base}/example/word-count:abi-{line}"))
            .await
            .expect_err("an absent tag cannot resolve");
        let text = err.to_string();
        assert!(
            text.contains(&format!(
                "no artifact for word-count at ABI line {line} yet"
            )),
            "names the extension and the line ({statuses:?}): {text}"
        );
        assert!(
            text.contains("`lca ext install word-count:unstable`"),
            "names the escape hatch ({statuses:?}): {text}"
        );
        assert!(
            !text.contains("HTTP") && !text.contains("token endpoint"),
            "no registry statuses in the user's sentence ({statuses:?}): {text}"
        );
        server.abort();
    }
}

/// The control: a tag that **does** exist still fetches through the very same
/// code path - the classification must not swallow success.
#[tokio::test]
async fn an_existing_tag_still_fetches_and_prompts() {
    let (reference, server) = mock_oci(false).await;
    let resolved = resolve_oci(&format!("{reference}:abi-0.6"))
        .await
        .expect("an existing tag resolves");
    assert_eq!(resolved.manifest, MANIFEST);
    assert_eq!(resolved.component, component());
    assert_eq!(
        resolved.source,
        format!("{reference}:abi-0.6"),
        "the control keeps the ref it was given"
    );
    server.abort();
}

/// A missing name on the unstable channel is its own sentence: that channel is a
/// curated set, so the release line is where the name lives - not "check the tag"
/// (which is what a wrong `:b<sha>` pin needs) and not "this line is new" (which
/// is what a line tag needs).
#[test]
fn a_name_the_unstable_channel_does_not_publish_names_the_release_line() {
    let text = lca_registry::Error::MissingArtifact {
        name: "codex".to_string(),
        tag: "unstable".to_string(),
    }
    .to_string();
    assert!(
        text.contains("no artifact for codex on the unstable channel"),
        "names the channel: {text}"
    );
    assert!(
        text.contains(&format!("codex:abi-{}", lca_ext_abi::ABI_VERSION))
            && text.contains("next release"),
        "names the line that does publish it: {text}"
    );
}

/// The other refusal shape: a `403` with **no challenge at all**. A registry
/// that answers that has said "readable by someone else" before any token
/// exists, so the sentence is the refusal one and not the absence one - the
/// same split as above, reached through the arm that runs *before* the token
/// dance. Measured gap (2026-12-06): `cargo mutants` flipped that arm's guard to
/// `true`, to `false`, and to `!=` and the suite stayed green, because every
/// other row enters the refusal path after a `401`.
#[tokio::test]
async fn a_manifest_forbidden_without_a_challenge_names_the_refusal_not_the_absence() {
    let (base, server) = super::support::mock_statuses(vec!["403 Forbidden"]).await;
    let tag = format!("abi-{}", lca_ext_abi::ABI_VERSION);
    let err = resolve_oci(&format!("{base}/example/word-count:{tag}"))
        .await
        .expect_err("a refused read cannot resolve");
    let text = err.to_string();
    assert!(
        text.contains(&format!("refused to pull word-count:{tag}")),
        "names the refusal and the ref: {text}"
    );
    assert!(
        !text.contains("no artifact"),
        "a refusal is not an absence: {text}"
    );
    server.abort();
}

/// A status that is neither absence nor refusal keeps the transport sentence.
/// The two sentence arms exist to say what a *user* can do, and a `500` has no
/// user-side fix - dressing it as "not published yet" would send them to the
/// wrong channel. Measured (2026-12-06): without this row the arms' guards could
/// be widened to `true` and the suite stayed green, so an unrelated failure
/// would have worn the absence or refusal copy.
#[tokio::test]
async fn a_manifest_error_that_is_neither_absence_nor_refusal_stays_a_transport_error() {
    let tag = format!("abi-{}", lca_ext_abi::ABI_VERSION);
    for statuses in [
        // No challenge: the first attempt's non-success arm.
        vec!["500 Internal Server Error"],
        // A token was issued and the registry then failed the read.
        vec!["401 Unauthorized", "200 OK", "500 Internal Server Error"],
    ] {
        let (base, server) = super::support::mock_statuses(statuses.clone()).await;
        let err = resolve_oci(&format!("{base}/example/word-count:{tag}"))
            .await
            .expect_err("a failed read cannot resolve");
        let text = err.to_string();
        assert!(
            text.contains("HTTP 500"),
            "keeps the status the registry sent ({statuses:?}): {text}"
        );
        assert!(
            !text.contains("no artifact") && !text.contains("refused to pull"),
            "a failure is neither an absence nor a refusal ({statuses:?}): {text}"
        );
        server.abort();
    }
}

/// A token *was* issued and the pull was still refused: a different sentence,
/// because the fix is different. Reaching this wire shape takes a registry that
/// authenticates and then denies the artifact, which is what a private package
/// looks like.
#[tokio::test]
async fn a_refused_authorized_pull_names_the_refusal_not_the_absence() {
    let (base, server) =
        super::support::mock_statuses(vec!["401 Unauthorized", "200 OK", "401 Unauthorized"]).await;
    let tag = format!("abi-{}", lca_ext_abi::ABI_VERSION); // derived: a literal reddens on a line move
    let err = resolve_oci(&format!("{base}/example/word-count:{tag}"))
        .await
        .expect_err("a refused pull cannot resolve");
    let text = err.to_string();
    assert!(
        text.contains(&format!("refused to pull word-count:{tag}")),
        "names the refusal and the ref: {text}"
    );
    assert!(
        !text.contains("no artifact"),
        "a refusal is not an absence: {text}"
    );
    server.abort();
}

// ---------------------------------------------------------------------------
// gh #615: the channel decides the *default* tag, and nothing else
//
// The two release lines publish different tags for the same extension, so the
// tag a bare name resolves to is a property of the build, not a constant.
// ---------------------------------------------------------------------------

/// An unstable build resolves a bare name to the tag its own channel publishes.
#[test]
fn an_unstable_build_resolves_a_bare_name_to_the_unstable_tag() {
    assert_eq!(
        lca_registry::expand_shorthand_with("antigravity", lca_registry::Channel::Unstable),
        "ghcr.io/misaalanshori/lca/antigravity:unstable"
    );
}

/// A release build keeps the line tag - the tag #615's release publishes.
#[test]
fn a_release_build_resolves_a_bare_name_to_the_abi_line_tag() {
    assert_eq!(
        lca_registry::expand_shorthand_with("antigravity", lca_registry::Channel::Release),
        format!(
            "ghcr.io/misaalanshori/lca/antigravity:abi-{}",
            lca_ext_abi::ABI_VERSION
        )
    );
}

/// An explicit tag is never rewritten, on either channel: someone who asked for
/// `abi-0.6` gets a fetch of `abi-0.6` (and the absence copy if it is gone),
/// never a silent substitution to a tag the channel likes better.
#[test]
fn an_explicit_tag_is_never_rewritten() {
    for channel in [
        lca_registry::Channel::Release,
        lca_registry::Channel::Unstable,
    ] {
        for source in [
            "antigravity:unstable",
            "antigravity:1.0.1",
            "antigravity:b9653a3e",
            "antigravity:abi-0.6",
        ] {
            let expected = lca_registry::expand_shorthand(source);
            assert_eq!(
                lca_registry::expand_shorthand_with(source, channel),
                expected,
                "{source} on {channel:?}"
            );
        }
        for full in [
            "ghcr.io/misaalanshori/lca/antigravity:abi-0.6",
            "ghcr.io/misaalanshori/lca/antigravity:1.0.1",
            "quay.io/team/ext:1.0",
        ] {
            assert_eq!(
                lca_registry::expand_shorthand_with(full, channel),
                full,
                "{full} on {channel:?}"
            );
        }
    }
}

/// The hub's path: a catalog ref is authored in its release form, so the line
/// tag is the catalog's *default* and moves to the channel - but only in our
/// own namespace, and only that one tag. `extensions/catalog-next.toml` is the
/// authored form this rule reads.
#[test]
fn a_catalog_ref_dated_to_the_line_moves_with_the_channel() {
    let line = lca_ext_abi::ABI_VERSION;
    let authored = format!("ghcr.io/misaalanshori/lca/antigravity:abi-{line}");
    assert_eq!(
        lca_registry::catalog_ref_for_channel(&authored, lca_registry::Channel::Unstable),
        "ghcr.io/misaalanshori/lca/antigravity:unstable"
    );
    assert_eq!(
        lca_registry::catalog_ref_for_channel(&authored, lca_registry::Channel::Release),
        authored,
        "a release build installs the authored ref unchanged"
    );
    // Another line, another org, another registry: as written.
    for untouched in [
        "ghcr.io/misaalanshori/lca/antigravity:abi-0.6",
        "ghcr.io/acme/tools/antigravity:abi-0.7",
        "quay.io/acme/antigravity:abi-0.7",
        "ghcr.io/misaalanshori/lca/antigravity:1.0.1",
    ] {
        assert_eq!(
            lca_registry::catalog_ref_for_channel(untouched, lca_registry::Channel::Unstable),
            untouched,
            "{untouched}"
        );
    }
    // And this build's own channel is a release form (no `LCA_BUILD_VERSION`
    // in a test build), which is what keeps every other row here honest.
    assert_eq!(
        lca_registry::Channel::current(),
        lca_registry::Channel::Release,
        "a test build is a release-form build"
    );
}

/// The channel changes the *ref*, never the *eligibility*: the catalog filter
/// is still the ABI window, so an entry outside it stays hidden on both
/// channels.
#[test]
fn the_unstable_ref_keeps_the_catalog_line_filter() {
    let outside = format!("abi-{}", 999_u32);
    let entry = lca_registry::CatalogEntry {
        name: "outside".to_string(),
        version: "9.0.0".to_string(),
        abi: outside,
        category: "tool".to_string(),
        description: "Not for this host.".to_string(),
        oci_ref: "ghcr.io/misaalanshori/lca/outside:abi-999".to_string(),
        capabilities: Vec::new(),
        min_host: None,
    };
    // The hub applies the window rule to every source's rows (see
    // `crates/lca-cli/src/tui/hub.rs`); the channel rule must not reach it.
    let visible: Vec<_> =
        lca_registry::merge_catalogs(&[(lca_registry::official_source(), vec![entry.clone()])])
            .into_iter()
            .filter(|row| lca_registry::abi_supported(&row.entry))
            .collect();
    assert!(
        visible.is_empty(),
        "out-of-window entries stay hidden: {visible:?}"
    );
    // The ref rule is independent of the filter: it would name a tag, and the
    // filter is what decides the entry is never offered.
    assert_eq!(
        lca_registry::catalog_ref_for_channel(&entry.oci_ref, lca_registry::Channel::Unstable),
        entry.oci_ref,
        "an entry on another line keeps its own tag"
    );
}

// ---------------------------------------------------------------------------
// gh #646: a bare name's channel fallback
//
// `default_refs` is the one place the order is decided; these rows drive the
// resolver over that exact list with the official host swapped for a mock
// registry that serves only the tags a row names. The request sequence is the
// assertion, not just the outcome: a fallback that never tried `:unstable`
// would pass an outcome-only row.
// ---------------------------------------------------------------------------

fn line_tag() -> String {
    format!("abi-{}", lca_ext_abi::ABI_VERSION)
}

/// The production candidate list for a bare name, pointed at the mock.
fn candidates_for(name: &str, channel: lca_registry::Channel, addr: &str) -> Vec<String> {
    lca_registry::default_refs(name, channel)
        .into_iter()
        .map(|reference| reference.replace("ghcr.io", addr))
        .collect()
}

/// The manifest tags in **request order** - the sequence is the assertion.
fn manifest_requests(paths: &[String]) -> Vec<String> {
    paths
        .iter()
        .filter_map(|path| path.split("/manifests/").nth(1))
        .map(str::to_string)
        .collect()
}

// Verifies: gh #646 - an unstable build tries `:unstable`, finds it absent,
// and resolves the build's own ABI line tag; both attempts are in order.
#[tokio::test]
async fn an_unstable_build_falls_back_to_its_abi_line() {
    let line = line_tag();
    let (addr, requests, server) = super::support::mock_oci_tags(&[&line]).await;
    let candidates = candidates_for("openai-compatible", lca_registry::Channel::Unstable, &addr);
    assert_eq!(
        candidates
            .iter()
            .map(|reference| reference.rsplit(':').next().unwrap_or_default())
            .collect::<Vec<_>>(),
        vec!["unstable".to_string(), line.clone()],
        "the production order: unstable first, then the line"
    );
    let resolved = lca_registry::resolve_oci_candidates("openai-compatible", &candidates)
        .await
        .expect("the line tag resolves after the unstable miss");
    assert_eq!(resolved.manifest, MANIFEST);
    assert_eq!(resolved.component, component());
    assert_eq!(
        resolved.source, "openai-compatible",
        "the lockfile keeps the source the user named, not the chosen tag"
    );
    let paths = requests.lock().expect("requests").clone();
    let tags = manifest_requests(&paths);
    eprintln!("registry requests: {tags:?}");
    assert_eq!(
        tags,
        vec!["unstable".to_string(), line.clone()],
        "unstable was tried first, then the line; requests: {paths:?}"
    );
    server.abort();
}

// Verifies: gh #646 - when the unstable channel has the name, it wins and the
// line tag is never tried (the fallback cannot become "always the line").
#[tokio::test]
async fn an_unstable_build_prefers_the_unstable_channel_when_it_has_the_name() {
    let line = line_tag();
    let (addr, requests, server) = super::support::mock_oci_tags(&["unstable", &line]).await;
    let candidates = candidates_for("openai-compatible", lca_registry::Channel::Unstable, &addr);
    let resolved = lca_registry::resolve_oci_candidates("openai-compatible", &candidates)
        .await
        .expect("the unstable tag resolves");
    assert_eq!(resolved.source, "openai-compatible");
    let paths = requests.lock().expect("requests").clone();
    assert_eq!(
        manifest_requests(&paths),
        vec!["unstable".to_string()],
        "the line was not tried: {paths:?}"
    );
    server.abort();
}

// Verifies: gh #646 - a **release** build maps a bare name to its line tag only;
// a present `:unstable` is never reached.
#[tokio::test]
async fn a_release_build_does_not_fall_back_to_unstable() {
    let line = line_tag();
    let (addr, requests, server) = super::support::mock_oci_tags(&["unstable", &line]).await;
    let candidates = candidates_for("openai-compatible", lca_registry::Channel::Release, &addr);
    assert_eq!(
        candidates.len(),
        1,
        "a release has one candidate: {candidates:?}"
    );
    let resolved = lca_registry::resolve_oci_candidates("openai-compatible", &candidates)
        .await
        .expect("the line tag resolves");
    assert_eq!(resolved.source, "openai-compatible");
    let paths = requests.lock().expect("requests").clone();
    assert_eq!(
        manifest_requests(&paths),
        vec![line],
        "unstable was never tried: {paths:?}"
    );
    server.abort();
}

// Verifies: gh #646 - when every ref fails, the refusal lists all of them, so a
// user can see where it looked; the actionable last sentence is kept.
#[tokio::test]
async fn the_refusal_names_every_ref_it_tried() {
    let line = line_tag();
    let (addr, _requests, server) = super::support::mock_oci_tags(&[]).await;
    let candidates = candidates_for("openai-compatible", lca_registry::Channel::Unstable, &addr);
    let error = lca_registry::resolve_oci_candidates("openai-compatible", &candidates)
        .await
        .expect_err("nothing is published");
    let text = error.to_string();
    assert!(
        text.contains("tried") && text.contains("unstable") && text.contains(&line),
        "the refusal lists every tried ref: {text}"
    );
    assert!(
        text.contains("openai-compatible"),
        "the name is named: {text}"
    );
    assert!(
        text.contains("Check the name") || text.contains("specific tag"),
        "the refusal stays actionable: {text}"
    );
    server.abort();
}

/// A loopback server handing out two archive bodies at `/v1.zip` and `/v2.zip`.
async fn serve_two_archives(first: Vec<u8>, second: Vec<u8>) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let first = first.clone();
            let second = second.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let mut read = 0usize;
                while read < buf.len() {
                    match stream.read(&mut buf[read..]).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            read += n;
                            if buf[..read].windows(4).any(|w| w == b"\r\n\r\n") {
                                break;
                            }
                        }
                    }
                }
                let request = String::from_utf8_lossy(&buf[..read]);
                let path = request.split_whitespace().nth(1).unwrap_or("/");
                let body = if path == "/v1.zip" { first } else { second };
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/zip\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes()).await;
                let _ = stream.write_all(&body).await;
            });
        }
    });
    addr.to_string()
}

// Verifies: gh #727 - every source kind sees a manifest-only change behind the
// same component bytes: the component digest stays equal while the package
// digest differs.
#[tokio::test]
async fn every_source_kind_sees_a_manifest_only_change() {
    let wasm = b"same-wasm-bytes";

    // Local path.
    let dir = lca_testkit::scratch_path("lca-registry-727-sources");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    std::fs::write(dir.join("component.wasm"), wasm).expect("component");
    std::fs::write(dir.join("extension.toml"), MANIFEST).expect("manifest v1");
    let local_v1 = resolve_local(&dir.join("component.wasm"), None).expect("local v1");
    std::fs::write(dir.join("extension.toml"), MANIFEST_COMMENTED).expect("manifest v2");
    let local_v2 = resolve_local(&dir.join("component.wasm"), None).expect("local v2");
    assert_eq!(local_v1.digest, local_v2.digest);
    assert_ne!(local_v1.package_digest(), local_v2.package_digest());
    let _ = std::fs::remove_dir_all(&dir);

    // Archive URL.
    let archive_v1 = lca_registry::pack_archive(MANIFEST, wasm).expect("pack v1");
    let archive_v2 = lca_registry::pack_archive(MANIFEST_COMMENTED, wasm).expect("pack v2");
    let host = serve_two_archives(archive_v1, archive_v2).await;
    let a1 = resolve_archive(&format!("http://{host}/v1.zip"))
        .await
        .expect("archive v1");
    let a2 = resolve_archive(&format!("http://{host}/v2.zip"))
        .await
        .expect("archive v2");
    assert_eq!(a1.digest, a2.digest);
    assert_ne!(a1.package_digest(), a2.package_digest());

    // OCI reference, from the fixture registry serving the same component.
    let (reference_v1, server_v1) = mock_oci_serving(MANIFEST, false).await;
    let o1 = resolve_oci(&format!("{reference_v1}:abi-0.4"))
        .await
        .expect("oci v1");
    server_v1.abort();
    let (reference_v2, server_v2) = mock_oci_serving(MANIFEST_COMMENTED, false).await;
    let o2 = resolve_oci(&format!("{reference_v2}:abi-0.4"))
        .await
        .expect("oci v2");
    server_v2.abort();
    assert_eq!(o1.digest, o2.digest);
    assert_ne!(o1.package_digest(), o2.package_digest());

    // Local git repository: two commits, same component bytes, changed manifest.
    if std::process::Command::new("git")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("skip git half: git is not installed");
        return;
    }
    let repo_root = lca_testkit::scratch_path("lca-registry-727-git");
    let _ = std::fs::remove_dir_all(&repo_root);
    let repo = repo_root.join("repo");
    std::fs::create_dir_all(&repo).expect("mkdir");
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .expect("git runs");
        assert!(out.status.success(), "git {args:?}: {:?}", out.stderr);
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    git(&["init", "-q"]);
    std::fs::write(repo.join("extension.toml"), MANIFEST).expect("manifest v1");
    std::fs::write(repo.join("word-count.wasm"), wasm).expect("component");
    git(&["add", "."]);
    git(&["commit", "-qm", "v1"]);
    let sha1 = git(&["rev-parse", "HEAD"]);
    std::fs::write(repo.join("extension.toml"), MANIFEST_COMMENTED).expect("manifest v2");
    git(&["add", "."]);
    git(&["commit", "-qm", "v2"]);
    let sha2 = git(&["rev-parse", "HEAD"]);
    let g1 = lca_registry::resolve(&format!("git+{}#{sha1}", repo.display()), None)
        .await
        .expect("git v1");
    let g2 = lca_registry::resolve(&format!("git+{}#{sha2}", repo.display()), None)
        .await
        .expect("git v2");
    assert_eq!(g1.digest, g2.digest);
    assert_ne!(g1.package_digest(), g2.package_digest());
    let _ = std::fs::remove_dir_all(&repo_root);
}
