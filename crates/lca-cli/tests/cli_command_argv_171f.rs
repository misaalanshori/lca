//! Gh #171 slice 6: the `command` world's optional `command-argv` export on
//! the CLI path.
//!
//! A command guest that exports `lca:ext/command-argv` receives the raw words
//! after the verb with their boundaries kept; a pre-change guest (the frozen
//! `tests/data/pre-command-argv` witness) still loads and receives slice 1's
//! one space-joined string.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

mod common;

use common::{sandbox, stderr, stdout};

const MANIFEST: &str = include_str!("../../../extensions/conformance/extension.toml");
const COMPONENT: &[u8] = include_bytes!("../../../extensions/conformance/fixtures/tool-world.wasm");
const PRE_COMMAND_ARGV: &[u8] =
    include_bytes!("../../../tests/data/pre-command-argv/conformance-tool-world.wasm");

// Verifies: gh #171 slice 6 - a command with the argv export receives the raw
// argv tail, preserving order, an empty word, and a word with an embedded
// space, instead of the slice-1 joined string.
#[test]
fn a_command_with_the_argv_export_receives_real_argv_boundaries_from_the_cli() {
    let sandbox = sandbox("cli-171f-argv");
    sandbox.install_component("conformance", MANIFEST, COMPONENT);

    let output = sandbox.run(
        None,
        &["conformance.probe", "argv", "hello world", "", "tail"],
    );
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        stdout(&output),
        stderr(&output)
    );
    assert_eq!(
        stdout(&output),
        "argc=4\n[0]=argv\n[1]=hello world\n[2]=\n[3]=tail\n",
        "the argv export sees the words with boundaries kept and order preserved"
    );
}

// Verifies: gh #171 slice 6 + slice 1 - a guest built before the optional
// `command-argv` export still links and its `invoke` receives the joined
// single-string argument unchanged.
#[test]
fn a_slice_one_command_guest_without_the_argv_export_still_gets_the_joined_string() {
    let sandbox = sandbox("cli-171f-pre-argv");
    sandbox.install_component("conformance", MANIFEST, PRE_COMMAND_ARGV);

    let output = sandbox.run(
        None,
        &["conformance.probe", "echo:hello", "world", "--help"],
    );
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        stdout(&output),
        stderr(&output)
    );
    assert_eq!(
        stdout(&output),
        "echo:hello world --help\n",
        "the frozen pre-change guest still gets the slice-1 joined argument"
    );
}

// Verifies: gh #171 slice 6 + slice 1/3 - the argv export changes only how
// arguments are delivered: ordered effects, CLI-side refusals for interactive
// effects, and the dialog-capable command declaration path are unchanged.
#[test]
fn effects_and_the_dialog_capable_command_path_are_unchanged() {
    let sandbox = sandbox("cli-171f-effects");
    sandbox.install_component("conformance", MANIFEST, COMPONENT);

    let chain = sandbox.run(None, &["conformance.probe", "chain"]);
    assert_eq!(chain.status.code(), Some(0), "stderr: {}", stderr(&chain));
    assert_eq!(stdout(&chain), "chain first\nchain second\n");

    let deploy = sandbox.run(None, &["conformance.probe", "deploy"]);
    assert_eq!(deploy.status.code(), Some(2), "interactive gate refused");
    assert_eq!(stdout(&deploy), "deploy: asking first\n");
    let err = stderr(&deploy);
    assert!(
        err.contains("`confirm`") && err.contains("needs the interactive interface"),
        "the confirm effect keeps its CLI refusal: {err}"
    );
}
