//! Gh #171 slice 4: the hidden `lca __complete` runtime completion query.
//!
//! These rows drive the real binary (`CARGO_BIN_EXE_lca`) because the contract
//! is argv in, line-per-candidate stdout, and exit 0. Fixtures: `conformance`
//! (`command` world with a candidate list), `formatter` (`command` world with
//! `Completion::File`), `cli-probe` (`command` world with `Completion::None`
//! and both worlds), and `cli-only-probe` (a `cli-spec` verb with no command
//! world).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

mod common;

use common::{Sandbox, sandbox, stderr, stdout};

const CONFORMANCE_MANIFEST: &str = include_str!("../../../extensions/conformance/extension.toml");
const CONFORMANCE_COMPONENT: &[u8] =
    include_bytes!("../../../extensions/conformance/fixtures/tool-world.wasm");
const FORMATTER_MANIFEST: &str = include_str!("../../../extensions/formatter/extension.toml");
const FORMATTER_COMPONENT: &[u8] =
    include_bytes!("../../../extensions/formatter/fixtures/component.wasm");
const CLI_PROBE_MANIFEST: &str = include_str!("../../../extensions/cli-probe/extension.toml");
const CLI_PROBE_COMPONENT: &[u8] =
    include_bytes!("../../../extensions/cli-probe/fixtures/component.wasm");
const CLI_ONLY_MANIFEST: &str = include_str!("../../../extensions/cli-only-probe/extension.toml");
const CLI_ONLY_COMPONENT: &[u8] =
    include_bytes!("../../../extensions/cli-only-probe/fixtures/component.wasm");
const COMPLETE_PROBE_MANIFEST: &str =
    include_str!("../../../extensions/complete-probe/extension.toml");
const COMPLETE_PROBE_COMPONENT: &[u8] =
    include_bytes!("../../../extensions/complete-probe/fixtures/component.wasm");

fn sandbox_with_cli_pair(name: &str) -> Sandbox {
    let sandbox = sandbox(name);
    sandbox.install_component("cli-probe", CLI_PROBE_MANIFEST, CLI_PROBE_COMPONENT);
    sandbox.install_component("cli-only-probe", CLI_ONLY_MANIFEST, CLI_ONLY_COMPONENT);
    sandbox
}

fn lines(output: &std::process::Output) -> Vec<String> {
    stdout(output)
        .lines()
        .map(str::to_string)
        .collect::<Vec<_>>()
}

// Verifies: gh #171 slice 4 - a partial first word completes registered
// extension verbs (command-world and cli-only), sorted, with a non-matching
// prefix returning nothing and exit 0; static built-in subcommand names are
// not emitted (the shell owns the fixed built-in surface).
#[test]
fn the_completion_query_lists_registered_extension_verbs_for_a_partial_first_word() {
    let sandbox = sandbox_with_cli_pair("complete-171d-verbs");

    let cli = sandbox.run(None, &["__complete", "cli"]);
    assert_eq!(cli.status.code(), Some(0), "exit 0: {}", stderr(&cli));
    assert_eq!(
        lines(&cli),
        vec![
            "cli-only-probe.probe".to_string(),
            "cli-probe.probe".to_string()
        ],
        "both a cli-spec verb and a command-world verb, sorted"
    );
    assert!(stderr(&cli).is_empty(), "no diagnostics: {}", stderr(&cli));

    let conf = sandbox.run(None, &["__complete", "conf"]);
    assert_eq!(conf.status.code(), Some(0));
    assert!(
        lines(&conf).is_empty(),
        "built-in `config` is not emitted by the extension-verb query: {:?}",
        lines(&conf)
    );

    let none = sandbox.run(None, &["__complete", "zzz"]);
    assert_eq!(none.status.code(), Some(0), "an empty answer still exits 0");
    assert!(stdout(&none).is_empty(), "no candidates: {}", stdout(&none));
    assert!(stderr(&none).is_empty());
}

// Verifies: gh #171 slice 4 - a command-world verb's argument candidates come
// from its `command-spec.completion`: `candidates(list)` filters by the last
// word, `none` and `file` print nothing, an unknown verb prints nothing, and
// a trailing empty word asks for the whole candidate list.
#[test]
fn a_command_world_verbs_argument_candidates_come_from_its_spec_completion() {
    let conformance = sandbox("complete-171d-args-list");
    conformance.install_component("conformance", CONFORMANCE_MANIFEST, CONFORMANCE_COMPONENT);

    let all = conformance.run(None, &["__complete", "conformance.probe", ""]);
    assert_eq!(all.status.code(), Some(0), "exit 0: {}", stderr(&all));
    assert_eq!(
        lines(&all),
        vec![
            "chain".to_string(),
            "deploy".to_string(),
            "insert:".to_string(),
            "submit".to_string()
        ],
        "the trailing empty word asks for every candidate, sorted"
    );

    let filtered = conformance.run(None, &["__complete", "conformance.probe", "i"]);
    assert_eq!(filtered.status.code(), Some(0));
    assert_eq!(lines(&filtered), vec!["insert:".to_string()]);

    // `file` (formatter.formatter) prints nothing: the shell falls back to
    // filenames on empty output.
    let formatter = sandbox("complete-171d-args-file");
    formatter.install_component("formatter", FORMATTER_MANIFEST, FORMATTER_COMPONENT);
    let file = formatter.run(None, &["__complete", "formatter.formatter", "src"]);
    assert_eq!(file.status.code(), Some(0));
    assert!(
        stdout(&file).is_empty(),
        "file completion prints no candidates: {}",
        stdout(&file)
    );

    // `none` (cli-probe.probe's command spec) prints nothing too.
    let none = sandbox_with_cli_pair("complete-171d-args-none");
    let none = none.run(None, &["__complete", "cli-probe.probe", "so"]);
    assert_eq!(none.status.code(), Some(0));
    assert!(stdout(&none).is_empty());
}

// Verifies: gh #171 slice 4 - a `cli`-only verb (slice 3's `cli-spec` name)
// appears in the verb candidates and has no argument candidates.
#[test]
fn a_cli_only_verb_is_offered_with_no_argument_candidates() {
    let sandbox = sandbox("complete-171d-cli-only");
    sandbox.install_component("cli-only-probe", CLI_ONLY_MANIFEST, CLI_ONLY_COMPONENT);

    let verbs = sandbox.run(None, &["__complete", "cli-only"]);
    assert_eq!(verbs.status.code(), Some(0));
    assert_eq!(lines(&verbs), vec!["cli-only-probe.probe".to_string()]);

    let args = sandbox.run(None, &["__complete", "cli-only-probe.probe", ""]);
    assert_eq!(args.status.code(), Some(0));
    assert!(
        stdout(&args).is_empty(),
        "a cli-only verb has hint only, no completion metadata: {}",
        stdout(&args)
    );
}

// Verifies: gh #171 slice 4 - the query never invokes the guest's command
// (`conformance.probe`'s `submit`/`chain` arms would produce effects/refusals
// and a different exit code if run); only the plan-time completion metadata
// is read.
#[test]
fn the_completion_query_never_invokes_a_guest() {
    let sandbox = sandbox("complete-171d-no-guest");
    sandbox.install_component(
        "complete-probe",
        COMPLETE_PROBE_MANIFEST,
        COMPLETE_PROBE_COMPONENT,
    );
    let marker = sandbox.project().join("side-effect.txt");

    let query = sandbox.run(None, &["__complete", "complete-probe.probe", "touch"]);
    assert_eq!(
        query.status.code(),
        Some(0),
        "a completion query exits 0: {}",
        stderr(&query)
    );
    assert_eq!(
        stdout(&query),
        "touch\n",
        "only the candidate line; the guest's `ran` output would mean it ran"
    );
    assert!(stderr(&query).is_empty());
    assert!(
        !marker.exists(),
        "the guest's side-effect write must not happen during completion: {}",
        marker.display()
    );

    // Positive control: the real verb does run the guest and writes the
    // marker, so the absence above is a measurement rather than a dead check.
    let run = sandbox.run(None, &["complete-probe.probe", "touch"]);
    assert_eq!(run.status.code(), Some(0), "stderr: {}", stderr(&run));
    assert_eq!(stdout(&run), "ran\n");
    assert_eq!(
        std::fs::read_to_string(&marker).expect("the real run wrote the marker"),
        "ran"
    );
}

// Verifies: gh #171 slice 4 - `__complete` is hidden from `lca --help` (and
// adds no row/text to the static help), while built-in subcommands remain
// registry-free (`zero_cost_171` pins the assembly count).
#[test]
fn the_completion_query_is_hidden_from_help_and_built_ins_stay_registry_free() {
    let sandbox = sandbox("complete-171d-help");

    let help = sandbox.run(None, &["--help"]);
    assert_eq!(help.status.code(), Some(0), "help exits 0");
    let text = stdout(&help);
    for absent in ["__complete", "Complete", "completion query"] {
        assert!(
            !text.contains(absent),
            "the hidden completion subcommand must not appear in --help ({absent}): {text}"
        );
    }
    assert!(text.contains("Commands:"), "help still lists built-ins");

    // An unknown verb is not a notice: no candidates, exit 0, no stderr.
    let unknown = sandbox.run(None, &["__complete", "nobody.here", "x"]);
    assert_eq!(unknown.status.code(), Some(0));
    assert!(stdout(&unknown).is_empty());
    assert!(stderr(&unknown).is_empty());

    // A built-in still works in the same sandbox and never consults the
    // registry (the in-process count is pinned by `zero_cost_171`).
    let config = sandbox.run(None, &["config"]);
    assert_eq!(
        config.status.code(),
        Some(0),
        "`lca config` still works: {}",
        stderr(&config)
    );
}
