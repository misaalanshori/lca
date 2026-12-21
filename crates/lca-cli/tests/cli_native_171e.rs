//! Gh #171 slice 5: compiled-in (native) CLI entry points.
//!
//! A native handle that declares `World::Cli`, answers `cli_spec()` and
//! implements `run_cli(argv)` registers a dotted verb through the same
//! registry/planning path as a WASM `cli` guest. These rows drive the real
//! binary (`CARGO_BIN_EXE_lca`) with no installed component, so the verb can
//! only come from the compiled-in handle.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

mod common;

use common::{sandbox, stderr, stdout};
use lca_cli::{Cli, Command};

const NATIVE_VERB: &str = "native-cli-example.probe";

// Verifies: gh #171 slice 5 - a compiled-in handle with a cli-spec name
// registers a dotted verb with no WASM loaded, receives argv with its
// boundaries kept, and its exit code becomes lca's.
#[test]
fn a_native_handle_with_a_cli_spec_registers_and_runs_a_dotted_cli_verb() {
    let sandbox = sandbox("cli-171e-native-run");

    let output = sandbox.run(None, &[NATIVE_VERB, "echo", "hello world", "", "tail"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        stdout(&output),
        stderr(&output)
    );
    assert_eq!(
        stdout(&output),
        "argc=5\n[0]=native-cli-example.probe\n[1]=echo\n[2]=hello world\n[3]=\n[4]=tail\n",
        "argv[0] is the verb, and spaces and empty words survive"
    );
    assert!(
        !sandbox.extensions_root().exists(),
        "no installed component tree exists for the compiled-in verb"
    );

    let exit = sandbox.run(None, &[NATIVE_VERB, "exit", "7"]);
    assert_eq!(
        exit.status.code(),
        Some(7),
        "stdout: {}\nstderr: {}",
        stdout(&exit),
        stderr(&exit)
    );
    assert!(stdout(&exit).is_empty(), "exit mode writes nothing");
}

// Verifies: gh #171 slice 5 + slice 3 - `lca <native-verb> --help`/`-h`
// prints the cli-spec usage and description without calling run_cli (whose
// unknown-mode arm would print and exit 2 if `--help` were passed through).
#[test]
fn a_native_cli_verbs_help_prints_usage_without_running_it() {
    let sandbox = sandbox("cli-171e-native-help");
    let usage = "Usage: lca native-cli-example.probe echo|exit N|quiet\n\
                 Native-linked CLI example: echoes argv and chooses its exit status.\n";
    for flag in ["--help", "-h"] {
        let output = sandbox.run(None, &[NATIVE_VERB, flag]);
        assert_eq!(
            output.status.code(),
            Some(0),
            "stdout: {}\nstderr: {}",
            stdout(&output),
            stderr(&output)
        );
        assert_eq!(stdout(&output), usage, "the spec's usage crossed");
        assert!(
            !stdout(&output).contains("argc=") && !stdout(&output).contains("unknown mode"),
            "run_cli did not run for --help: {}",
            stdout(&output)
        );
    }
}

// Verifies: gh #171 slice 5 + slice 4 - the runtime completion query reads
// the same registry table, so the native cli-spec verb appears for a partial
// first word (and has no argument candidates, like any cli-only verb).
#[test]
fn the_completion_query_offers_the_native_cli_verb() {
    let sandbox = sandbox("cli-171e-complete");

    let verbs = sandbox.run(None, &["__complete", "native"]);
    assert_eq!(
        verbs.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        stdout(&verbs),
        stderr(&verbs)
    );
    assert_eq!(stdout(&verbs), "native-cli-example.probe\n");
    assert!(
        stderr(&verbs).is_empty(),
        "no diagnostics: {}",
        stderr(&verbs)
    );

    let args = sandbox.run(None, &["__complete", NATIVE_VERB, ""]);
    assert_eq!(args.status.code(), Some(0));
    assert!(
        stdout(&args).is_empty(),
        "a native cli-only verb carries a hint only, no argument completion: {}",
        stdout(&args)
    );

    let bare_slot = sandbox.run(None, &["__complete", "stat"]);
    assert_eq!(bare_slot.status.code(), Some(0));
    assert!(
        stdout(&bare_slot).is_empty(),
        "the native bare built-in slot `stats` is not a CLI verb candidate: {}",
        stdout(&bare_slot)
    );
}

// Verifies: gh #171 slice 5 + slice 1 - a bare word (including a native
// built-in slot like `stats`) still parses as a message, never as a CLI verb;
// only the dotted namespaced shape splits to the external route.
#[test]
fn a_bare_word_still_sends_a_message_and_is_not_a_verb() {
    let parsed = Cli::try_parse_from(["lca", "stats"]).expect("stats parses");
    assert!(
        parsed.command.is_none(),
        "bare stats stays a message, not an external verb: {:?}",
        parsed.command
    );
    assert_eq!(parsed.messages, vec!["stats".to_string()]);

    let external = Cli::try_parse_from(["lca", NATIVE_VERB]).expect("verb parses");
    assert!(
        matches!(
            &external.command,
            Some(Command::External(words)) if words == &vec![NATIVE_VERB.to_string()]
        ),
        "the dotted native verb takes the external route: {:?}",
        external.command
    );
    assert!(
        external.messages.is_empty(),
        "no message is captured for a verb"
    );
}
