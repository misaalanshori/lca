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
/// The `cli-probe` component frozen before the optional `cli-spec` export.
const PRE_CLI_SPEC_COMPONENT: &[u8] =
    include_bytes!("../../../tests/data/pre-cli-spec/cli-probe.wasm");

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

const CLI_ONLY_MANIFEST: &str = include_str!("../../../extensions/cli-only-probe/extension.toml");
const CLI_ONLY_COMPONENT: &[u8] =
    include_bytes!("../../../extensions/cli-only-probe/fixtures/component.wasm");

// Verifies: gh #171 slice 3 - a truly cli-only component (no `command` world
// exports, manifest `worlds = ["cli"]` only) registers a verb from its
// `cli-spec` export, the verb runs the cli world, the unknown-verb refusal
// lists it, and the nil `--help` prints its usage.
#[test]
fn a_cli_only_extension_registers_a_verb_from_its_cli_spec() {
    let sandbox = sandbox("cli-171c-cli-only");
    sandbox.install_component("cli-only-probe", CLI_ONLY_MANIFEST, CLI_ONLY_COMPONENT);

    let output = sandbox.run(None, &["cli-only-probe.probe", "echo", "hi"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        stdout(&output),
        stderr(&output)
    );
    assert_eq!(
        stdout(&output),
        "argc=3\n[0]=cli-only-probe.probe\n[1]=echo\n[2]=hi\n"
    );

    let refused = sandbox.run(None, &["nobody.here"]);
    assert_eq!(
        refused.status.code(),
        Some(2),
        "unknown verb is a usage error"
    );
    let err = stderr(&refused);
    assert!(
        err.contains("no such command `nobody.here`") && err.contains("cli-only-probe.probe"),
        "the refusal lists the cli-only verb: {err}"
    );

    let help = sandbox.run(None, &["cli-only-probe.probe", "--help"]);
    assert_eq!(
        help.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        stdout(&help),
        stderr(&help)
    );
    assert!(
        stdout(&help).starts_with("Usage: lca cli-only-probe.probe"),
        "nil --help prints usage: {}",
        stdout(&help)
    );
    assert!(
        stdout(&help).contains("CLI-only probe: no command world, only cli-spec."),
        "the description crosses: {}",
        stdout(&help)
    );
}

// Verifies: gh #171 slice 3 - per-verb `--help` (and `-h`) prints the usage
// line plus description from the `cli-spec` export WITHOUT running the guest,
// and with an extra word after it `--help` is still an argv word (slice 2).
#[test]
fn per_verb_help_prints_usage_from_the_cli_spec_without_running_the_guest() {
    let sandbox = sandbox_with_cli_probe("cli-171c-help");
    for flag in ["--help", "-h"] {
        let help = sandbox.run(None, &["cli-probe.probe", flag]);
        assert_eq!(
            help.status.code(),
            Some(0),
            "stdout: {}\nstderr: {}",
            stdout(&help),
            stderr(&help)
        );
        assert_eq!(
            stdout(&help),
            "Usage: lca cli-probe.probe echo|stdin|exit N|fail|trap\n\
             CLI delegation probe: echoes argv and stdin, and chooses its exit status.\n",
            "usage comes from the cli-spec export, not the guest's run"
        );
        assert!(
            stderr(&help).is_empty(),
            "help writes no error: {}",
            stderr(&help)
        );
    }

    // The guest's own "--help" answer would be `unknown mode: --help`, exit 1;
    // the output above proves it never ran. With another word, slice 2's argv
    // rule wins: --help is passed through as a word.
    let passed = sandbox.run(None, &["cli-probe.probe", "--help", "extra"]);
    assert_eq!(
        passed.status.code(),
        Some(1),
        "the guest runs and rejects the unknown mode: {} / {}",
        stdout(&passed),
        stderr(&passed)
    );
    assert_eq!(
        stdout(&passed),
        "unknown mode: --help\n",
        "--help with extra words stays an argv word"
    );
}

// Verifies: gh #171 slice 3 - both-worlds precedence is unchanged: the
// command world still names the verb and serves the slash route, the cli
// world still executes the CLI verb, and a command-only extension keeps
// slice 1's joined-argument route.
#[test]
fn a_command_world_extension_keeps_its_slice_one_and_two_behaviour() {
    let both = sandbox_with_cli_probe("cli-171c-both");
    let cli = both.run(None, &["cli-probe.probe", "echo", "kept"]);
    assert_eq!(cli.status.code(), Some(0));
    assert_eq!(
        stdout(&cli),
        "argc=3\n[0]=cli-probe.probe\n[1]=echo\n[2]=kept\n",
        "cli wins execution for the registered verb"
    );
    let help = both.run(None, &["cli-probe.probe", "--help"]);
    assert_eq!(
        help.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        stdout(&help),
        stderr(&help)
    );
    assert!(
        stdout(&help).starts_with("Usage: lca cli-probe.probe echo|stdin|exit N|fail|trap\n"),
        "the command-named verb keeps its cli-spec help: {}",
        stdout(&help)
    );

    let command_only = sandbox("cli-171c-command-only");
    command_only.install_component("conformance", CONFORMANCE_MANIFEST, CONFORMANCE_COMPONENT);
    let output = command_only.run(
        None,
        &["conformance.probe", "echo:", "hello", "world", "--help"],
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
        "echo: hello world --help\n",
        "slice 1 still joins the words, --help included"
    );

    // A slice-2 cli guest (no `cli-spec` export) still loads and runs, and
    // `--help` is not intercepted because there is no spec to print from.
    let old = sandbox("cli-171c-old-cli");
    old.install_component("cli-probe", MANIFEST, PRE_CLI_SPEC_COMPONENT);
    let passed = old.run(None, &["cli-probe.probe", "--help"]);
    assert_eq!(
        passed.status.code(),
        Some(1),
        "without a spec the guest receives --help as a word: {} / {}",
        stdout(&passed),
        stderr(&passed)
    );
    assert_eq!(
        stdout(&passed),
        "unknown mode: --help\n",
        "--help stays an argv word for a slice-2 cli guest"
    );
}
