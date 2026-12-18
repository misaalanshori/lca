//! Gh #171 slice 2: `lca <extension>.<command>` on an extension whose manifest
//! opts into `worlds = [..., "cli"]` runs a real WASI command - argv boundaries
//! kept, stdio inherited, exit status propagated - while a `command`-world-only
//! extension keeps slice 1's route.
//!
//! These rows drive the real binary (`CARGO_BIN_EXE_lca`) because stdio and the
//! exit code are the contract. The fixture is `extensions/cli-probe`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

mod common;

use common::{Sandbox, sandbox, stderr, stdout};

const MANIFEST: &str = include_str!("../../../extensions/cli-probe/extension.toml");
const COMPONENT: &[u8] = include_bytes!("../../../extensions/cli-probe/fixtures/component.wasm");
const CONFORMANCE_MANIFEST: &str = include_str!("../../../extensions/conformance/extension.toml");
const CONFORMANCE_COMPONENT: &[u8] =
    include_bytes!("../../../extensions/conformance/fixtures/tool-world.wasm");

fn sandbox_with_cli_probe(name: &str) -> Sandbox {
    let sandbox = sandbox(name);
    sandbox.install_component("cli-probe", MANIFEST, COMPONENT);
    sandbox
}

// Verifies: gh #171 slice 2 - the `cli` world receives the real argv tail:
// argv[0] is the registered verb, the words follow with their boundaries kept,
// and an empty word and a space-bearing word both round-trip.
#[test]
fn a_cli_world_extension_receives_its_argv_words_and_echoes_them() {
    let sandbox = sandbox_with_cli_probe("cli-world-171b-argv");
    let output = sandbox.run(
        None,
        &["cli-probe.probe", "echo", "hello world", "", "tail"],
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
        "argc=5\n[0]=cli-probe.probe\n[1]=echo\n[2]=hello world\n[3]=\n[4]=tail\n",
        "argv boundaries, the empty word, and a space in a word all survive"
    );
}

// Verifies: gh #171 slice 2 - a guest that calls wasi:cli/exit exits with that
// code, and `lca` carries it as its own.
#[test]
fn a_cli_world_extension_exits_and_lca_carries_the_exit_code() {
    let sandbox = sandbox_with_cli_probe("cli-world-171b-exit");
    let output = sandbox.run(None, &["cli-probe.probe", "exit", "7"]);
    assert_eq!(
        output.status.code(),
        Some(7),
        "stdout: {}\nstderr: {}",
        stdout(&output),
        stderr(&output)
    );
    assert!(stdout(&output).is_empty(), "the exit mode writes nothing");
}

// Verifies: gh #171 slice 2 - the guest reads its stdin through the inherited
// host stream and writes it back through stdout, exit 0.
#[test]
fn a_cli_world_extension_reads_stdin_and_writes_stdout() {
    let sandbox = sandbox_with_cli_probe("cli-world-171b-stdin");
    let input = "hello from stdin\nsecond line\n";
    let output = sandbox.run_with_stdin(None, &["cli-probe.probe", "stdin"], input);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        stdout(&output),
        stderr(&output)
    );
    assert_eq!(
        stdout(&output),
        input,
        "stdin is copied through to stdout byte-for-byte"
    );
}

// Verifies: gh #171 slice 2 - a guest trap is an error with a non-zero exit,
// never a host panic.
#[test]
fn a_cli_world_guest_trap_is_an_error_with_nonzero_exit_not_a_panic() {
    let sandbox = sandbox_with_cli_probe("cli-world-171b-trap");
    let output = sandbox.run(None, &["cli-probe.probe", "trap"]);
    let code = output.status.code();
    assert!(
        code.is_some_and(|code| code != 0),
        "a guest trap exits non-zero, not 0: {code:?}"
    );
    assert!(
        stdout(&output).is_empty(),
        "nothing printed before the trap"
    );
    let err = stderr(&output);
    assert!(
        err.contains("cli-probe") && err.contains("crashed"),
        "the error names the extension and the crash: {err}"
    );
    assert!(
        !err.contains("panicked"),
        "the host did not panic over a guest trap: {err}"
    );
}

// Verifies: gh #171 slice 2 - when an extension declares both `cli` and
// `command`, the CLI verb runs the `cli` world (not the command-world notice),
// and the command world's answer is distinct so the precedence is observable.
#[test]
fn a_cli_world_wins_over_the_command_world_for_the_cli_verb() {
    let sandbox = sandbox_with_cli_probe("cli-world-171b-precedence");
    let output = sandbox.run(None, &["cli-probe.probe"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        stdout(&output),
        stderr(&output)
    );
    let out = stdout(&output);
    assert_eq!(
        out, "argc=1\n[0]=cli-probe.probe\n",
        "the cli world ran with argv[0] = the verb"
    );
    assert!(
        !out.contains("interactive route"),
        "the command world's slash notice must not be what the CLI verb prints: {out}"
    );
}

// Verifies: gh #171 slice 1 unchanged - a `command`-world-only extension still
// routes `lca <verb>` through slice 1's plan executor.
#[test]
fn a_command_world_only_extension_still_uses_the_slice_one_route() {
    let sandbox = sandbox("cli-world-171b-command-only");
    sandbox.install_component("conformance", CONFORMANCE_MANIFEST, CONFORMANCE_COMPONENT);
    let output = sandbox.run(None, &["conformance.probe", "chain"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        stdout(&output),
        stderr(&output)
    );
    assert_eq!(stdout(&output), "chain first\nchain second\n");
}

// Verifies: gh #171 slice 2 - an installed `cli`-world extension whose manifest
// does not grant `[capabilities.cli]` is refused by name at load, so the verb
// runs nothing.
#[test]
fn an_installed_cli_world_without_the_capability_runs_nothing_and_names_it() {
    let sandbox = sandbox("cli-world-171b-no-capability");
    let manifest_without_cli = "name = \"cli-probe\"\nversion = \"0.1.0\"\nabi = \"0.7\"\n\
        worlds = [\"command\", \"cli\"]\n\
        description = \"CLI delegation probe without the cli grant.\"\n\
        license = \"Apache-2.0\"\n";
    sandbox.install_component("cli-probe", manifest_without_cli, COMPONENT);
    let output = sandbox.run(None, &["cli-probe.probe", "echo", "never"]);
    assert_ne!(output.status.code(), Some(0), "the verb cannot run");
    assert!(
        stdout(&output).is_empty(),
        "nothing ran: {}",
        stdout(&output)
    );
    let err = stderr(&output);
    assert!(
        err.contains("`cli`") && err.contains("[capabilities.cli]"),
        "the load refusal names the capability and the grant: {err}"
    );
}
