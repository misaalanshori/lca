//! The update consent prompt end to end (gh #631): a widening asks and a "no"
//! writes nothing, a yes applies it, and a tree whose manifest the lockfile
//! does not approve asks again instead of trusting itself.
//!
//! Driven through the real binary with piped stdin, because the rule under test
//! is about what the *user* is shown and what declining does - neither is
//! observable from the registry crate alone.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

use common::*;
use std::path::PathBuf;

const V1: &str = r#"name = "word-count"
version = "1.0.0"
abi = "0.7"
worlds = ["tool"]
description = "Counts words."

[capabilities.process]
reason = "Runs wc for you."
"#;

/// v2 adds a skill pack: a `resources` kind reaches the model's prompt, so it
/// is authority no approved set covers.
const V2_WIDENED: &str = r#"name = "word-count"
version = "2.0.0"
abi = "0.7"
worlds = ["tool"]
description = "Counts words."
resources = ["skills"]

[capabilities.process]
reason = "Runs wc for you."
"#;

/// v3 adds a world: a new hook into the turn.
const V3_WIDENED: &str = r#"name = "word-count"
version = "3.0.0"
abi = "0.7"
worlds = ["tool", "hooks-tool-call"]
description = "Counts words."
resources = ["skills"]

[capabilities.process]
reason = "Runs wc for you."
"#;

/// Write a package directory (`extension.toml` + the component beside it) and
/// return the component path `ext install` takes.
fn package(sandbox: &Sandbox, manifest: &str, bytes: &[u8]) -> PathBuf {
    let dir = sandbox.project().join("pkg");
    std::fs::create_dir_all(&dir).expect("mkdir pkg");
    std::fs::write(dir.join("extension.toml"), manifest).expect("write manifest");
    let component = dir.join("word-count.wasm");
    std::fs::write(&component, bytes).expect("write component");
    component
}

fn installed_manifest(sandbox: &Sandbox) -> String {
    std::fs::read_to_string(sandbox.extensions_root().join("word-count/extension.toml"))
        .expect("installed manifest")
}

fn lockfile(sandbox: &Sandbox) -> serde_json::Value {
    let text =
        std::fs::read_to_string(sandbox.extensions_root().join("lockfile.json")).expect("lockfile");
    serde_json::from_str(&text).expect("lockfile parses")
}

// Verifies: gh #631's headline through the user's eyes - `ext update` of a
// widening upgrade asks, and declining leaves the installed version in place
// with its recorded approval untouched.
#[test]
fn a_widening_update_asks_and_a_no_installs_nothing() {
    let sandbox = sandbox("ext-update-widening");
    let component = package(&sandbox, V1, b"v1-component-bytes");
    let install = sandbox.run_with_stdin(
        None,
        &["ext", "install", &component.to_string_lossy()],
        "y\n",
    );
    assert!(
        install.status.success(),
        "install failed: {}",
        stderr(&install)
    );
    let before = lockfile(&sandbox);

    // v2 widens: a skill pack the user never approved.
    package(&sandbox, V2_WIDENED, b"v2-component-bytes");
    let declined = sandbox.run_with_stdin(None, &["ext", "update", "word-count"], "n\n");
    let out = stdout(&declined);
    assert!(
        out.contains("asks for MORE than you approved"),
        "the widening must be named: {out}"
    );
    assert!(
        out.contains("Ship data files (skills)"),
        "the consent screen shows what is being added: {out}"
    );
    assert!(
        out.contains("kept the installed version"),
        "declining says so: {out}"
    );
    assert_eq!(installed_manifest(&sandbox), V1, "v1 is still installed");
    assert_eq!(lockfile(&sandbox), before, "the approval is untouched");

    // The same update, allowed: it applies and records the new approval.
    let accepted = sandbox.run_with_stdin(None, &["ext", "update", "word-count"], "y\n");
    let out = stdout(&accepted);
    assert!(out.contains("updated word-count"), "{out}");
    assert_eq!(installed_manifest(&sandbox), V2_WIDENED);
    assert_ne!(
        lockfile(&sandbox)["extensions"]["word-count"]["grant_hash"],
        before["extensions"]["word-count"]["grant_hash"],
        "the approval moved with the authority"
    );
}

// Verifies: gh #631 - a tree whose manifest no longer matches the recorded
// approval (an update interrupted between the file write and the lockfile
// save) asks again, and says which state it is rather than claiming the new
// version "asks for more".
#[test]
fn a_torn_tree_asks_again_instead_of_trusting_itself() {
    let sandbox = sandbox("ext-update-torn");
    let component = package(&sandbox, V1, b"v1-component-bytes");
    let install = sandbox.run_with_stdin(
        None,
        &["ext", "install", &component.to_string_lossy()],
        "y\n",
    );
    assert!(install.status.success(), "{}", stderr(&install));
    let approved = lockfile(&sandbox)["extensions"]["word-count"]["grant_hash"].clone();

    // The torn state: `extension.toml` is already v3, the lockfile still
    // approves v1, and the v3 component was never written.
    std::fs::write(
        sandbox.extensions_root().join("word-count/extension.toml"),
        V3_WIDENED,
    )
    .expect("tear the manifest");
    assert_eq!(
        lockfile(&sandbox)["extensions"]["word-count"]["grant_hash"],
        approved,
        "the lockfile still names the approved v1"
    );

    package(&sandbox, V3_WIDENED, b"v3-component-bytes");
    let output = sandbox.run_with_stdin(None, &["ext", "update", "word-count"], "n\n");
    let out = stdout(&output);
    assert!(
        out.contains("do not match what you approved"),
        "a torn tree is named as one, not guessed at: {out}"
    );
    assert!(
        out.contains("kept the installed version"),
        "declining keeps the tree: {out}"
    );
    assert!(
        !out.contains("asks for MORE"),
        "the message must not claim a widening it cannot verify: {out}"
    );
    assert_eq!(
        lockfile(&sandbox)["extensions"]["word-count"]["grant_hash"],
        approved,
        "nothing was approved by a declined prompt"
    );

    // `ext info` is the "what did I approve" surface, so it must not print the
    // recorded approval beside consent lines from a tree it does not describe.
    let info = sandbox.run(None, &["ext", "info", "word-count"]);
    let out = stdout(&info);
    assert!(
        out.contains("the installed files do not match this approval"),
        "info names the disagreement: {out}"
    );
}

// Verifies: gh #727 - a manifest that widens access is an update and asks even
// when the component bytes are unchanged; declining keeps both files, accepting
// installs it and a second update says up to date.
#[test]
fn a_wider_manifest_asks_even_when_the_component_is_unchanged() {
    let sandbox = sandbox("ext-update-727-wider");
    let component = package(&sandbox, V1, b"same-component-bytes");
    let install = sandbox.run_with_stdin(
        None,
        &["ext", "install", &component.to_string_lossy()],
        "y\n",
    );
    assert!(install.status.success(), "{}", stderr(&install));
    let before = lockfile(&sandbox);

    package(&sandbox, V2_WIDENED, b"same-component-bytes");
    let declined = sandbox.run_with_stdin(None, &["ext", "update", "word-count"], "n\n");
    let out = stdout(&declined);
    assert!(
        out.contains("manifest changed (1.0.0 -> 2.0.0)"),
        "the output names the changed part and both versions: {out}"
    );
    assert!(
        out.contains("asks for MORE than you approved"),
        "a wider manifest reaches the permission question: {out}"
    );
    assert_eq!(installed_manifest(&sandbox), V1, "declining keeps v1");
    assert_eq!(lockfile(&sandbox), before, "the lockfile is untouched");

    let accepted = sandbox.run_with_stdin(None, &["ext", "update", "word-count"], "y\n");
    let out = stdout(&accepted);
    assert!(out.contains("updated word-count"), "{out}");
    assert_eq!(installed_manifest(&sandbox), V2_WIDENED);
    let after = lockfile(&sandbox);
    assert_eq!(
        after["extensions"]["word-count"]["digest"], before["extensions"]["word-count"]["digest"],
        "the component digest is the same"
    );
    assert_ne!(
        after["extensions"]["word-count"]["package_digest"],
        before["extensions"]["word-count"]["package_digest"],
        "the package digest changed with the manifest"
    );

    let info = sandbox.run(None, &["ext", "info", "word-count"]);
    let out = stdout(&info);
    assert!(
        out.lines()
            .any(|line| line.starts_with("package:  sha256:")),
        "ext info prints the recorded package digest: {out}"
    );

    let again = sandbox.run_with_stdin(None, &["ext", "update", "word-count"], "y\n");
    let out = stdout(&again);
    assert!(
        out.contains("up to date"),
        "second update says up to date: {out}"
    );
    assert_eq!(installed_manifest(&sandbox), V2_WIDENED);
}

// Verifies: gh #727 - a damaged tree is not "up to date" even when the
// component and the source are unchanged; the update asks again about a tree
// that no longer matches its recorded approval.
#[test]
fn a_damaged_tree_with_the_same_component_asks_again() {
    let sandbox = sandbox("ext-update-727-damaged");
    let component = package(&sandbox, V1, b"same-component-bytes");
    let install = sandbox.run_with_stdin(
        None,
        &["ext", "install", &component.to_string_lossy()],
        "y\n",
    );
    assert!(install.status.success(), "{}", stderr(&install));
    std::fs::write(
        sandbox.extensions_root().join("word-count/extension.toml"),
        V3_WIDENED,
    )
    .expect("damage the manifest");

    let output = sandbox.run_with_stdin(None, &["ext", "update", "word-count"], "n\n");
    let out = stdout(&output);
    assert!(
        !out.contains("up to date"),
        "a damaged tree is never up to date: {out}"
    );
    assert!(
        out.contains("do not match what you approved"),
        "the damaged tree asks again with its state named: {out}"
    );
    assert!(
        out.contains("manifest changed"),
        "the changed part is named: {out}"
    );
    assert!(
        out.contains("kept the installed version"),
        "declining keeps the tree: {out}"
    );
}

/// The conformance fixture is a real component `prepare` can compile.
const REAL_COMPONENT: &[u8] =
    include_bytes!("../../../extensions/conformance/fixtures/tool-world.wasm");

// Verifies: gh #770 - installing an extension prepares its compiled copy
// before the first start, and an update prepares it again in the replaced
// folder.
#[test]
fn an_install_prepares_the_extension_before_the_first_start() {
    let sandbox = sandbox("ext-install-prepares");
    let component = package(&sandbox, V1, REAL_COMPONENT);
    let install = sandbox.run_with_stdin(
        None,
        &["ext", "install", &component.to_string_lossy()],
        "y\n",
    );
    assert!(install.status.success(), "{}", stderr(&install));
    let compiled = sandbox.extensions_root().join("word-count/compiled");
    let bins = || -> Vec<std::path::PathBuf> {
        std::fs::read_dir(&compiled)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.path())
                    .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("bin"))
                    .collect()
            })
            .unwrap_or_default()
    };
    assert_eq!(
        bins().len(),
        1,
        "the install prepared one compiled copy before first start"
    );

    package(&sandbox, V2_WIDENED, REAL_COMPONENT);
    let update = sandbox.run_with_stdin(None, &["ext", "update", "word-count"], "y\n");
    assert!(update.status.success(), "{}", stderr(&update));
    assert_eq!(
        bins().len(),
        1,
        "the update replaced the folder and prepared a new copy"
    );
}

// Verifies: gh #770 - `ext info` names a component changed after install.
#[test]
fn ext_info_names_a_component_changed_after_install() {
    let sandbox = sandbox("ext-info-changed");
    let component = package(&sandbox, V1, REAL_COMPONENT);
    let install = sandbox.run_with_stdin(
        None,
        &["ext", "install", &component.to_string_lossy()],
        "y\n",
    );
    assert!(install.status.success(), "{}", stderr(&install));
    let installed = std::fs::read_dir(sandbox.extensions_root().join("word-count"))
        .expect("read install dir")
        .flatten()
        .map(|entry| entry.path())
        .find(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("sha256-") && name.ends_with(".wasm"))
        })
        .expect("installed component");
    let mut bytes = std::fs::read(&installed).expect("read component");
    bytes[0] ^= 0xff;
    std::fs::write(&installed, bytes).expect("tamper");
    let info = sandbox.run(None, &["ext", "info", "word-count"]);
    let out = stdout(&info);
    assert!(
        out.contains("file: changed after install"),
        "info names the changed file: {out}"
    );
}

/// The installed component path under the sandbox's word-count tree.
fn installed_component(sandbox: &Sandbox) -> PathBuf {
    std::fs::read_dir(sandbox.extensions_root().join("word-count"))
        .expect("read install dir")
        .flatten()
        .map(|entry| entry.path())
        .find(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("sha256-") && name.ends_with(".wasm"))
        })
        .expect("installed component")
}

// Verifies: gh #727 - a changed component file is not "up to date" and
// `ext update` repairs it from the source.
#[test]
fn a_changed_component_file_is_repaired_by_ext_update() {
    let sandbox = sandbox("ext-update-727-changed-component");
    let component = package(&sandbox, V1, b"v1-component-bytes");
    let install = sandbox.run_with_stdin(
        None,
        &["ext", "install", &component.to_string_lossy()],
        "y\n",
    );
    assert!(install.status.success(), "{}", stderr(&install));
    let installed = installed_component(&sandbox);
    std::fs::write(&installed, b"damaged-component-bytes").expect("damage component");
    let output = sandbox.run_with_stdin(None, &["ext", "update", "word-count"], "y\n");
    let out = stdout(&output);
    assert!(
        !out.contains("up to date"),
        "a damaged tree is not up to date: {out}"
    );
    assert_eq!(
        std::fs::read(&installed).expect("read repaired component"),
        b"v1-component-bytes",
        "the update restores the component bytes"
    );
}

// Verifies: gh #727 - a deleted component file is not "up to date" and
// `ext update` restores it from the source.
#[test]
fn a_deleted_component_file_is_repaired_by_ext_update() {
    let sandbox = sandbox("ext-update-727-deleted-component");
    let component = package(&sandbox, V1, b"v1-component-bytes");
    let install = sandbox.run_with_stdin(
        None,
        &["ext", "install", &component.to_string_lossy()],
        "y\n",
    );
    assert!(install.status.success(), "{}", stderr(&install));
    let installed = installed_component(&sandbox);
    std::fs::remove_file(&installed).expect("delete component");
    let output = sandbox.run_with_stdin(None, &["ext", "update", "word-count"], "y\n");
    let out = stdout(&output);
    assert!(
        !out.contains("up to date"),
        "a missing component is not up to date: {out}"
    );
    assert_eq!(
        std::fs::read(&installed).expect("read repaired component"),
        b"v1-component-bytes",
        "the update restores the component bytes"
    );
}
