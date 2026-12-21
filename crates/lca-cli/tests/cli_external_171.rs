//! Gh #171 slice 1: `lca <extension>.<command> [args...]` delegates to an
//! installed extension's `command` world, and everything else stays as it is.
//!
//! These rows drive the real binary (`CARGO_BIN_EXE_lca`) because the surface
//! is the CLI parser, the exit code, and stdout/stderr. The fixture is the
//! committed conformance component: its `conformance.probe` command's `chain`
//! arm answers two `show-widget` lines in order, and its `echo:` arm reports
//! the exact argument string it received.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

mod common;

use common::{Sandbox, sandbox, stderr, stdout};

const MANIFEST: &str = include_str!("../../../extensions/conformance/extension.toml");
const COMPONENT: &[u8] = include_bytes!("../../../extensions/conformance/fixtures/tool-world.wasm");

fn sandbox_with_conformance(name: &str) -> Sandbox {
    let sandbox = sandbox(name);
    sandbox.install_component("conformance", MANIFEST, COMPONENT);
    sandbox
}

// Verifies: gh #171 - a verb shaped like an installed extension's registered
// command (`conformance.probe`) runs it through the command world, and its
// `show-widget` plan reaches stdout in order with exit 0.
#[test]
fn an_unknown_subcommand_resolves_to_an_installed_extensions_command() {
    let sandbox = sandbox_with_conformance("cli-171-verb");
    let output = sandbox.run(None, &["conformance.probe", "chain"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        stdout(&output),
        stderr(&output)
    );
    assert_eq!(
        stdout(&output),
        "chain first\nchain second\n",
        "the command's ordered plan printed in order"
    );
}

// Verifies: gh #171 - an unknown verb with no matching command is refused by
// name (exit 2) and the refusal lists the commands that do exist, sorted.
#[test]
fn an_unknown_subcommand_with_no_match_is_refused_by_name_and_lists_the_commands() {
    let sandbox = sandbox_with_conformance("cli-171-unknown");
    let output = sandbox.run(None, &["nobody.here"]);
    assert_eq!(output.status.code(), Some(2), "a usage error");
    let err = stderr(&output);
    assert!(
        err.contains("error: no such command `nobody.here`"),
        "the refusal names the verb: {err}"
    );
    assert!(
        err.contains(
            "installed extension commands: conformance.login, conformance.logout, \
             conformance.probe, conformance.usage, native-cli-example.probe, \
             openai-compatible.login, openai-compatible.logout, openai-compatible.usage, \
             stats"
        ),
        "the refusal lists every registered command: {err}"
    );
    assert!(
        err.contains("run `lca --help` for built-in commands"),
        "and points at the built-in table the lookup does not cover: {err}"
    );
}

// Verifies: gh #171 - the clap fallback is not advertised as a command, and
// the built-in help keeps its positional `MESSAGE...` entry.
#[test]
fn help_does_not_advertise_the_fallback_as_a_command() {
    let sandbox = sandbox("cli-171-help");
    let output = sandbox.run(None, &["--help"]);
    assert_eq!(output.status.code(), Some(0), "help exits 0");
    let help = stdout(&output);
    for builtin in ["resume", "fork", "export", "config", "ext", "mcp", "doctor"] {
        assert!(
            help.contains(builtin),
            "built-ins stay listed ({builtin}): {help}"
        );
    }
    assert!(
        help.contains("[MESSAGE]..."),
        "the positional messages stay documented: {help}"
    );
    let commands_section = help
        .split("Commands:")
        .nth(1)
        .and_then(|rest| rest.split("Arguments:").next())
        .unwrap_or("");
    for line in commands_section.lines() {
        let name = line.split_whitespace().next().unwrap_or("");
        assert_ne!(
            name, "external",
            "the fallback is not a command row: {line}"
        );
        assert_ne!(
            name, "External",
            "the fallback is not a command row: {line}"
        );
    }
    assert!(
        !help.contains("An unrecognised subcommand"),
        "the fallback variant's doc text never reaches --help: {help}"
    );
}

// Verifies: gh #171 - the words after the verb are delivered as one argument
// string (`command` world's `run(argument: string)`), including a flag-shaped
// word: there is no per-verb `--help`, `--help` is the command's argument.
#[test]
fn argv_beyond_the_verb_is_delivered_or_refused_by_name() {
    let sandbox = sandbox_with_conformance("cli-171-argv");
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
        "argv beyond the verb joined with single spaces, flags included"
    );
}

// Verifies: gh #171 - an effect that needs the editor/session is refused by
// its WIT name with exit 2 (a CLI call has nowhere to insert or submit).
#[test]
fn an_effect_that_needs_the_interface_is_refused_by_name() {
    let sandbox = sandbox_with_conformance("cli-171-effect");
    let output = sandbox.run(None, &["conformance.probe", "submit"]);
    assert_eq!(output.status.code(), Some(2), "a usage error");
    let err = stderr(&output);
    assert!(
        err.contains("`conformance.probe` returned `submit-prompt`"),
        "the refusal names the effect: {err}"
    );
    assert!(
        err.contains("needs the interactive interface") && err.contains("/conformance.probe"),
        "and says where it can run: {err}"
    );
    assert!(
        stdout(&output).is_empty(),
        "nothing printed for the refusal"
    );
}
