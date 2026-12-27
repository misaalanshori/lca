//! The install tree and the consent surface (FR-DIST-6/7, FR-PERM-2): the
//! canonical grant hash, the consent sentences, the update prompt, and the
//! directory the component lands in.
//!
//! Split out of `tests/registry.rs` at the subjects gh #561's production split
//! created, so a row sits beside the module that owns it.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use super::support::{
    MANIFEST, MANIFEST_COMMENTED, MANIFEST_FS_READ, MANIFEST_FS_READ_WRITE, MANIFEST_REORDERED,
    MANIFEST_WIDENED, MANIFEST_WITH_RESOURCES, MANIFEST_WITH_SKILLS, MANIFEST_WITH_WORLD,
    component, tree,
};
use lca_registry::grant_hash;

// Verifies: the FR-DIST-7 comparison basis - the hash is over the declared
// **authority** (gh #631): reordering, re-commenting, and re-wording change
// nothing, and any declaration that widens what the extension can do changes
// it. A hash over the manifest text could not tell those apart, which is how
// a reason typo used to re-prompt while a new skill pack did not.
#[test]
fn the_grant_hash_is_canonical_and_value_sensitive() {
    let a = grant_hash(MANIFEST).expect("hash");
    let b = grant_hash(MANIFEST_REORDERED).expect("hash");
    assert_eq!(a, b, "same grants, different written order, same hash");
    assert!(a.starts_with("sha256:"));

    assert_eq!(
        a,
        grant_hash(MANIFEST_COMMENTED).expect("hash"),
        "a comment is not authority"
    );
    assert_eq!(
        a,
        grant_hash(&MANIFEST.replace("Runs wc", "Runs other")).expect("hash"),
        "a consent sentence's wording is display, not authority"
    );

    let widened = grant_hash(MANIFEST_WIDENED).expect("hash");
    assert_ne!(a, widened, "a new capability changes the hash");
    assert_ne!(
        a,
        grant_hash(MANIFEST_WITH_SKILLS).expect("hash"),
        "a new resource kind changes the hash"
    );
    assert_ne!(
        a,
        grant_hash(MANIFEST_WITH_WORLD).expect("hash"),
        "a new world changes the hash"
    );
    assert_ne!(
        grant_hash(MANIFEST_FS_READ).expect("hash"),
        grant_hash(MANIFEST_FS_READ_WRITE).expect("hash"),
        "the fs mode is authority"
    );
}

// Verifies: the install boundary never joins an attacker-supplied
// manifest name onto the filesystem (FR-DIST-5 consent path; ADR-0010's
// unzip). A path-traversal name is refused before any write, and no
// directory escapes the tree.
#[test]
fn install_refuses_a_manifest_name_that_escapes_the_tree() {
    let root = lca_testkit::scratch_path("lca-registry-traversal");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("mkdir");
    let tree = lca_registry::InstallTree::new(root.clone());

    let component = component();
    let resolved = lca_registry::Resolved {
        digest: lca_registry::Resolved::digest_of(&component),
        source: "https://example.invalid/evil.zip".to_string(),
        commit: String::new(),
        manifest: MANIFEST.replace("word-count", "../../escape"),
        component,
        resources: Vec::new(),
    };
    let err = tree
        .install(resolved)
        .expect_err("traversal must be refused");
    assert!(
        err.to_string().contains("not a valid extension name"),
        "{err}"
    );
    // Nothing was written two levels above the tree.
    assert!(
        !root.parent().expect("parent").join("escape").exists(),
        "nothing escaped the install tree"
    );
}

// Verifies: FR-DIST-6 (digest and source recorded, reused) and the
// SRDD install tree: component named by content digest, manifest
// beside it, lockfile at the top; remove forgets both (FR-DIST... the
// ext remove command's backing store).
#[test]
fn install_records_by_digest_and_roundtrips() {
    let tree = tree("install");
    let digest = lca_registry::Resolved::digest_of(&component());
    let resolved = lca_registry::Resolved {
        manifest: MANIFEST.to_string(),
        component: component(),
        digest: digest.clone(),
        source: "ghcr.io/example/word-count:abi-0.4".to_string(),
        commit: String::new(),
        resources: Vec::new(),
    };
    let entry = tree.install(resolved).expect("install");
    assert_eq!(entry.digest, digest);
    assert_eq!(entry.source, "ghcr.io/example/word-count:abi-0.4");
    assert_eq!(entry.version, "1.0.0");
    assert_eq!(entry.abi, "0.4");
    assert_eq!(entry.grant_hash, grant_hash(MANIFEST).expect("hash"));

    // The component is on disk under its digest (load-by-digest has a
    // filename to open, FR-DIST-8).
    let bytes = tree
        .component("word-count", &digest)
        .expect("read back by digest");
    assert_eq!(bytes, component());
    assert!(tree.manifest_path("word-count").exists());
    assert!(tree.lockfile_path().exists());

    let listed = tree.list().expect("list");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].0, "word-count");

    assert!(tree.remove("word-count").expect("remove"), "removed");
    assert!(!tree.manifest_path("word-count").exists());
    assert!(tree.list().expect("list").is_empty());
    assert!(!tree.remove("word-count").expect("second remove is a no-op"));
}

// Verifies: the consent screen's content - the capability catalog's
// sentences, the required reason shown verbatim with its suffix
// (FR-DIST-5: the local path applies this same flow).
#[test]
fn consent_lines_are_the_catalog_sentences() {
    let lines = lca_registry::consent_lines(MANIFEST).expect("lines");
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(
        lines[0],
        "Runs wc for you. Each command still asks for your approval."
    );

    let provider = r#"name = "p"
version = "1.0.0"
abi = "0.4"
worlds = ["provider"]
description = "x"

[capabilities.net]
hosts = ["api.openai.com", "*.googleapis.com"]

[capabilities.oauth]
redirect_path = "/callback"

[capabilities.credentials]
namespace = "p"
"#;
    let lines = lca_registry::consent_lines(provider).expect("lines");
    assert_eq!(lines.len(), 3, "{lines:?}");
    // Content, not position: the capability table iterates in map order.
    assert!(
        lines
            .iter()
            .any(|l| l.contains("api.openai.com") && l.contains("any subdomain of googleapis.com")),
        "{lines:?}"
    );
    assert!(lines.iter().any(|l| l.contains("local port")), "{lines:?}");
    assert!(
        lines.iter().any(|l| l.contains("saved credentials")),
        "{lines:?}"
    );

    let completer = r#"name = "c"
version = "1.0.0"
abi = "0.4"
worlds = ["compaction"]
description = "x"

[capabilities.completion]
reason = "Summarizes older parts of the conversation when compacting."
"#;
    let lines = lca_registry::consent_lines(completer).expect("lines");
    assert_eq!(
        lines[0],
        "Summarizes older parts of the conversation when compacting. \
         This lets it ask the current model for a response."
    );

    let unknown = lca_registry::consent_lines("name=\"x\"\n[capabilities.mystery]\nreason=\"r\"")
        .expect_err("unknown capability");
    assert!(unknown.to_string().contains("mystery"), "{unknown}");
}

// Verifies: FR-DIST-7's prompt rule - a widened capability set prompts,
// an identical, narrower, or re-worded one does not (gh #631: the comparison
// is set inclusion over facts, so "narrowing" needs no separate rule).
#[test]
fn an_update_prompts_only_when_grants_widen() {
    assert!(
        !lca_registry::update_widens_grants(MANIFEST, MANIFEST).expect("compare"),
        "identical never prompts"
    );
    assert!(
        !lca_registry::update_widens_grants(MANIFEST_WIDENED, MANIFEST).expect("compare"),
        "narrowing never prompts"
    );
    assert!(
        lca_registry::update_widens_grants(MANIFEST, MANIFEST_WIDENED).expect("compare"),
        "a new capability prompts (FR-DIST-7)"
    );
    assert!(
        !lca_registry::update_widens_grants(MANIFEST, &MANIFEST.replace("Runs wc", "Runs other"))
            .expect("compare"),
        "a re-worded consent sentence does not prompt"
    );
    assert!(
        !lca_registry::update_widens_grants(MANIFEST, MANIFEST_COMMENTED).expect("compare"),
        "a comment does not prompt"
    );
}

// The fs consent sentence matches the mode: a read-only grant must not
// claim it can write (the install screen is the user's only warning).
#[test]
fn the_fs_consent_sentence_matches_the_granted_mode() {
    let read_only = r#"name = "r"
version = "1.0.0"
abi = "0.4"
worlds = ["context-transform"]
description = "x"

[capabilities.fs]
workspace = "read"
"#;
    let files_line = |manifest: &str| {
        lca_registry::consent_lines(manifest)
            .expect("lines")
            .into_iter()
            .find(|line| line.starts_with("Files:"))
            .expect("an fs line")
    };
    assert_eq!(
        files_line(read_only),
        "Files: workspace (read). It can read those files."
    );
    let read_write = read_only.replace("workspace = \"read\"", "workspace = \"read-write\"");
    assert_eq!(
        files_line(&read_write),
        "Files: workspace (read and write). It can read and write those files."
    );
}

// Verifies: ADR-0030 (an undeclared kind is refused, and the install
// writes the declared bag where the host serves it).
#[test]
fn install_writes_declared_resources_and_refuses_an_undeclared_kind() {
    let install_tree = tree("resources-install");
    let resources = vec![("presets/p.toml".to_string(), b"id = \"x\"".to_vec())];
    install_tree
        .install(lca_registry::Resolved {
            digest: lca_registry::Resolved::digest_of(&component()),
            source: "https://example.invalid/word-count.zip".to_string(),
            commit: String::new(),
            manifest: MANIFEST_WITH_RESOURCES.to_string(),
            component: component(),
            resources: resources.clone(),
        })
        .expect("install");
    assert_eq!(
        std::fs::read(
            install_tree
                .root()
                .join("word-count/resources/presets/p.toml")
        )
        .expect("read"),
        b"id = \"x\""
    );

    let tree2 = tree("resources-undeclared");
    let err = tree2
        .install(lca_registry::Resolved {
            digest: lca_registry::Resolved::digest_of(&component()),
            source: "https://example.invalid/word-count.zip".to_string(),
            commit: String::new(),
            manifest: MANIFEST_WITH_RESOURCES.to_string(),
            component: component(),
            resources: vec![("wads/doom.wad".to_string(), b"x".to_vec())],
        })
        .expect_err("undeclared kind refused");
    assert!(err.to_string().contains("does not declare"), "{err}");
    assert!(
        !tree2.root().join("word-count").exists(),
        "a refused install writes nothing"
    );
}

// Verifies: ADR-0030 (a data-only package: `worlds = []`, resources only).
#[test]
fn a_data_only_package_installs_and_removes() {
    const DATA_MANIFEST: &str = r#"name = "skill-pack"
version = "1.0.0"
abi = "0.4"
worlds = []
description = "A skill pack."
resources = ["skills"]
"#;
    let resources = vec![(
        "skills/commits/SKILL.md".to_string(),
        b"name: commits\n---\nbody".to_vec(),
    )];
    let packed =
        lca_registry::pack_archive_with_resources(DATA_MANIFEST, &[], &resources).expect("pack");
    let archive = lca_registry::read_archive(&packed).expect("read");
    assert!(
        archive.component.is_empty(),
        "no component in a data-only pack"
    );

    let tree = tree("data-only");
    tree.install(lca_registry::Resolved {
        digest: lca_registry::Resolved::digest_of(&[]),
        source: "https://example.invalid/skill-pack.zip".to_string(),
        commit: String::new(),
        manifest: DATA_MANIFEST.to_string(),
        component: Vec::new(),
        resources: resources.clone(),
    })
    .expect("install");
    assert!(
        tree.root()
            .join("skill-pack/resources/skills/commits/SKILL.md")
            .is_file()
    );
    assert!(tree.remove("skill-pack").expect("remove"));
    assert!(!tree.root().join("skill-pack").exists());
}

// ---------------------------------------------------------------------------
// Gh #631: the authority hash, the update decision, and the transaction
// ---------------------------------------------------------------------------

/// Install one package into `tree`, the way `ext install` does.
fn install(
    tree: &lca_registry::InstallTree,
    manifest: &str,
    bytes: &[u8],
) -> lca_registry::LockEntry {
    tree.install(lca_registry::Resolved {
        digest: lca_registry::Resolved::digest_of(bytes),
        source: "https://example.invalid/word-count.zip".to_string(),
        commit: String::new(),
        manifest: manifest.to_string(),
        component: bytes.to_vec(),
        resources: Vec::new(),
    })
    .expect("install")
}

/// What an update decides, read through the tree exactly as `ext update`
/// reads it: the on-disk manifest, the lockfile's recorded approval, the
/// resolved new manifest.
fn consent_for(tree: &lca_registry::InstallTree, incoming: &str) -> lca_registry::Consent {
    let approved = tree.manifest("word-count").expect("tree manifest");
    let hash = tree
        .entry("word-count")
        .expect("entry")
        .expect("installed")
        .grant_hash;
    lca_registry::update_consent(&approved, &hash, incoming).expect("decision")
}

// Verifies: the headline of gh #631 - a new `resources` kind reaches the
// model's prompt (a skill pack is a prompt-injection surface), so it is
// authority and an update that adds one asks.
#[test]
fn a_new_skill_resource_is_a_widening_and_asks() {
    let t = tree("widens-skills");
    install(&t, MANIFEST, &component());
    assert_eq!(
        consent_for(&t, MANIFEST_WITH_SKILLS),
        lca_registry::Consent::Widened,
        "a skill pack the user never approved must ask"
    );
}

// Verifies: gh #631 - a new `worlds` entry is a new hook into the turn, so it
// is authority too.
#[test]
fn a_new_world_is_a_widening_and_asks() {
    let t = tree("widens-worlds");
    install(&t, MANIFEST, &component());
    assert_eq!(
        consent_for(&t, MANIFEST_WITH_WORLD),
        lca_registry::Consent::Widened,
        "a new world must ask"
    );
}

// Verifies: gh #631 - narrowing a grant is not a widening, so the update
// applies without a prompt. This is the row the old string comparison
// reddened: `"read-write" -> "read"` read as a changed declaration.
#[test]
fn a_narrowed_fs_policy_does_not_ask() {
    let t = tree("narrows-fs");
    install(&t, MANIFEST_FS_READ_WRITE, &component());
    assert_eq!(
        consent_for(&t, MANIFEST_FS_READ),
        lca_registry::Consent::Covered,
        "read-write -> read is a subset, so it never asks"
    );
}

// Verifies: gh #631 - a comment is not parsed into any fact, so an edit that
// only adds one carries the old approval.
#[test]
fn a_comment_only_manifest_edit_does_not_ask() {
    let t = tree("comments");
    install(&t, MANIFEST, &component());
    assert_eq!(
        consent_for(&t, MANIFEST_COMMENTED),
        lca_registry::Consent::Covered,
        "a comment must not re-prompt"
    );
}

// Verifies: the headline's exact torn state - `extension.toml` is v2 on disk
// while the lockfile still approves v1 (a crash between the manifest write
// and the lockfile update), and the v2 it is compared against is itself. The
// prompt must fire even though the two manifests are identical, because the
// recorded approval is the lockfile's, never the tree's own hash.
#[test]
fn an_upgrade_after_a_torn_install_asks_again() {
    let t = tree("torn-asks");
    install(&t, MANIFEST, &component());
    std::fs::write(t.manifest_path("word-count"), MANIFEST_WITH_SKILLS).expect("the torn manifest");

    assert_eq!(
        consent_for(&t, MANIFEST_WITH_SKILLS),
        lca_registry::Consent::Unverified,
        "a manifest the lockfile does not approve cannot approve itself"
    );
}

// Verifies: gh #631 - the disagreement asks even when the incoming authority
// is a *subset* of the torn tree. A `Covered` here would be the bypass in its
// quiet form: the update would apply capability changes nobody approved
// because the only comparison it made was against the wrong document.
#[test]
fn the_next_update_never_trusts_a_manifest_the_lockfile_disagrees_with() {
    let t = tree("torn-narrower");
    install(&t, MANIFEST_FS_READ_WRITE, &component());
    std::fs::write(t.manifest_path("word-count"), MANIFEST_FS_READ).expect("the torn manifest");

    // Comparing the tree against itself would say "covered" (the tree is a
    // subset of itself); comparing against the recorded approval cannot.
    assert!(
        !lca_registry::update_widens_grants(MANIFEST_FS_READ, MANIFEST_FS_READ).expect("compare"),
        "the tree is a subset of itself - this is the answer that used to be taken"
    );
    assert_eq!(
        consent_for(&t, MANIFEST_FS_READ),
        lca_registry::Consent::Unverified,
        "the recorded approval is what decides"
    );
}

// Verifies: gh #631's transaction - a failure after the files are written
// restores the previous version and the previous lockfile entry. The failure
// is injected where it is observable from outside (a directory where the
// lockfile's temp file must go), so no production seam exists for it.
#[test]
fn a_torn_install_leaves_the_previous_version_installed() {
    let t = tree("torn-install");
    let previous = install(&t, MANIFEST, &component());
    // The commit point: `Lockfile::save` writes `lockfile.json.tmp` first.
    std::fs::create_dir_all(t.root().join("lockfile.json.tmp")).expect("block the save");

    let err = t
        .install(lca_registry::Resolved {
            digest: lca_registry::Resolved::digest_of(b"v2-component"),
            source: "https://example.invalid/word-count.zip".to_string(),
            commit: String::new(),
            manifest: MANIFEST_WITH_SKILLS.to_string(),
            component: b"v2-component".to_vec(),
            resources: Vec::new(),
        })
        .expect_err("the lockfile save fails");
    assert!(!err.to_string().is_empty());

    // The old version is still installed, still loads by its digest, and the
    // lockfile still names it - the half-installed v2 is nowhere.
    assert_eq!(
        std::fs::read_to_string(t.manifest_path("word-count")).expect("manifest"),
        MANIFEST
    );
    let after = t
        .entry("word-count")
        .expect("entry")
        .expect("still installed");
    assert_eq!(after.digest, previous.digest, "the lockfile names v1");
    assert_eq!(after.grant_hash, previous.grant_hash);
    assert_eq!(
        t.component("word-count", &previous.digest)
            .expect("v1 loads"),
        component()
    );
    assert!(
        !t.component_path(
            "word-count",
            &lca_registry::Resolved::digest_of(b"v2-component")
        )
        .exists(),
        "v2's component was never published"
    );
}

// Verifies: gh #631 - the lockfile's name is joined onto the tree and handed
// to `remove_dir_all`, so a traversing entry (`"../credentials"`, the shape a
// corrupted or edited lockfile takes) is refused before anything is deleted.
#[test]
fn removing_an_extension_with_a_traversing_name_is_refused() {
    let t = tree("traversing-remove");
    install(&t, MANIFEST, &component());
    // The directory the traversal aims at, beside the install tree.
    let outside = t.root().parent().expect("tree parent").join("credentials");
    std::fs::create_dir_all(&outside).expect("outside dir");
    std::fs::write(outside.join("secret.json"), b"{\"key\":\"sk-live\"}").expect("secret");
    // A lockfile record naming it, as an edited file would.
    std::fs::write(
        t.lockfile_path(),
        serde_json::json!({
            "version": 1,
            "extensions": {
                "../credentials": {
                    "digest": "sha256:0000",
                    "source": "test",
                    "grant_hash": "sha256:0000",
                    "version": "1.0.0",
                    "abi": "0.4"
                }
            }
        })
        .to_string(),
    )
    .expect("hand-written lockfile");

    let err = t
        .remove("../credentials")
        .expect_err("a traversing name must be refused");
    assert!(
        err.to_string().contains("not a valid extension name"),
        "{err}"
    );
    assert!(
        outside.join("secret.json").is_file(),
        "nothing outside the tree was deleted"
    );
}

// Verifies: gh #631 - neither a published install nor a rolled-back one
// leaves a `.staging-*` or `.old-*` directory behind (the old code leaked the
// previous version's `sha256-*.wasm` blob on every update).
#[test]
fn an_install_leaves_no_staging_files() {
    let t = tree("no-staging");
    install(&t, MANIFEST, &component());
    // One failed install (the same injection as the torn-state row), then one
    // that succeeds: both paths must clean up.
    std::fs::create_dir_all(t.root().join("lockfile.json.tmp")).expect("block the save");
    let _ = t.install(lca_registry::Resolved {
        digest: lca_registry::Resolved::digest_of(b"v2-component"),
        source: "https://example.invalid/word-count.zip".to_string(),
        commit: String::new(),
        manifest: MANIFEST_WITH_SKILLS.to_string(),
        component: b"v2-component".to_vec(),
        resources: Vec::new(),
    });
    // A denial the old version recorded: the journal is history, so the
    // update must not publish a tree without it.
    std::fs::write(t.denials_path("word-count"), b"{\"capability\":\"net\"}\n")
        .expect("denial journal");
    std::fs::remove_dir_all(t.root().join("lockfile.json.tmp")).expect("unblock the save");
    install(&t, MANIFEST_WITH_SKILLS, b"v3-component");
    assert_eq!(t.denial_count("word-count"), 1, "the journal survived");

    let leftovers: Vec<String> = std::fs::read_dir(t.root())
        .expect("read tree")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".staging-") || name.starts_with(".old-"))
        .collect();
    assert!(leftovers.is_empty(), "staging leaked: {leftovers:?}");
    assert!(
        !t.component_path(
            "word-count",
            &lca_registry::Resolved::digest_of(&component())
        )
        .exists(),
        "the previous version's component went with its directory"
    );
}

// Verifies: gh #727 - the package digest covers the manifest text, the
// component digest, and every resource's path and bytes; resource order does
// not change it.
#[test]
fn the_package_digest_covers_manifest_component_and_resources() {
    let make = |manifest: &str, component: &[u8], resources: Vec<(String, Vec<u8>)>| {
        lca_registry::Resolved {
            manifest: manifest.to_string(),
            component: component.to_vec(),
            digest: lca_registry::Resolved::digest_of(component),
            source: "https://example.invalid/word-count.zip".to_string(),
            commit: String::new(),
            resources,
        }
    };
    let a = ("presets/a.toml".to_string(), b"a".to_vec());
    let b = ("presets/b.toml".to_string(), b"b".to_vec());
    let base = make(MANIFEST, &component(), vec![a.clone(), b.clone()]);
    let digest = base.package_digest();
    assert!(digest.starts_with("sha256:"));

    let reordered = make(MANIFEST, &component(), vec![b.clone(), a.clone()]);
    assert_eq!(
        reordered.package_digest(),
        digest,
        "resource order is not part of the identity"
    );

    let manifest_changed = make(
        &format!("{MANIFEST}\n# changed\n"),
        &component(),
        vec![a.clone(), b.clone()],
    );
    assert_ne!(
        manifest_changed.package_digest(),
        digest,
        "a manifest-only change changes the package digest"
    );
    assert_eq!(
        manifest_changed.digest, base.digest,
        "the component digest stays what it is"
    );

    let component_changed = make(MANIFEST, b"other-bytes", vec![a.clone(), b.clone()]);
    assert_ne!(
        component_changed.package_digest(),
        digest,
        "a component change changes the package digest"
    );

    let resource_changed = make(
        MANIFEST,
        &component(),
        vec![
            a.clone(),
            ("presets/b.toml".to_string(), b"changed".to_vec()),
        ],
    );
    assert_ne!(
        resource_changed.package_digest(),
        digest,
        "a resource-only change changes the package digest"
    );

    let added_resource = make(
        MANIFEST,
        &component(),
        vec![a, b, ("presets/c.toml".to_string(), b"c".to_vec())],
    );
    assert_ne!(
        added_resource.package_digest(),
        digest,
        "a new resource changes the package digest"
    );
}

// Verifies: gh #727 - a lockfile written before `package_digest` existed still
// loads (empty field), and its installed identity is computed from the files.
#[test]
fn a_lockfile_without_package_digests_still_loads() {
    let t = tree("old-lockfile");
    let installed = install(&t, MANIFEST_WITH_RESOURCES, &component());
    let mut entry = serde_json::to_value(&installed).expect("entry json");
    entry
        .as_object_mut()
        .expect("entry object")
        .remove("package_digest");
    std::fs::write(
        t.lockfile_path(),
        serde_json::json!({
            "version": 1,
            "extensions": { "word-count": entry }
        })
        .to_string(),
    )
    .expect("old lockfile");

    let loaded = t
        .entry("word-count")
        .expect("load old lockfile")
        .expect("installed");
    assert!(loaded.package_digest.is_empty(), "absent field loads empty");
    assert_eq!(loaded.digest, installed.digest);
    assert_eq!(
        t.installed_package_digest("word-count", &loaded)
            .expect("computed from files"),
        installed.package_digest,
        "an old entry's identity is the one of the files on disk"
    );
}
