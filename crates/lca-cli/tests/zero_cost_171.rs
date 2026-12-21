//! Gh #171's zero-cost row: a built-in subcommand never reads the extension
//! registry, and the external-verb path is what does.
//!
//! This is the one in-process row: the proof is a count of calls to
//! `registry::assemble` (`lca_cli::registry::assemble_count`), which a
//! subprocess cannot observe. It lives in its own integration-test binary
//! with one test, so setting the sandbox environment for the process is safe
//! under both nextest (process per test) and plain `cargo test` (one test in
//! this binary).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

mod common;

use common::sandbox;

const MANIFEST: &str = include_str!("../../../extensions/conformance/extension.toml");
const COMPONENT: &[u8] = include_bytes!("../../../extensions/conformance/fixtures/tool-world.wasm");

// Verifies: gh #171 - `lca config` (a built-in subcommand) leaves the registry
// assembly count at zero, while `lca conformance.probe chain` (the external
// verb) assembles the one registry the slash route's command table comes from.
#[test]
fn a_builtin_subcommand_never_reads_the_extension_registry() {
    let sandbox = sandbox("cli-171-zero-cost");
    sandbox.install_component("conformance", MANIFEST, COMPONENT);

    // SAFETY: this binary contains exactly this one test (`cargo test` runs
    // its threads, but there is no sibling test to race with), and `run`
    // resolves `data_dir()` and the project from the process environment.
    unsafe {
        std::env::set_var("HOME", &sandbox.home);
        std::env::set_var("USERPROFILE", &sandbox.home);
        std::env::set_var("XDG_DATA_HOME", &sandbox.data);
        std::env::set_var("APPDATA", &sandbox.data);
        std::env::set_var("LOCALAPPDATA", &sandbox.data);
        std::env::set_var("XDG_CONFIG_HOME", sandbox.home.join(".config"));
        std::env::set_var("LCA_UPDATE_CHECK", "false");
        std::env::remove_var("OPENAI_MODEL");
        std::env::remove_var("LCA_PROVIDER");
    }
    std::env::set_current_dir(sandbox.project()).expect("enter the sandbox project");
    let runtime = common::rt();

    let before = lca_cli::registry::assemble_count();
    let builtin = lca_cli::Cli::parse_from(["lca", "config"]);
    let code = runtime.block_on(lca_cli::run(builtin));
    assert_eq!(code, 0, "`lca config` exits ok");
    let after_builtin = lca_cli::registry::assemble_count();
    assert_eq!(
        after_builtin, before,
        "a built-in subcommand must not assemble the extension registry"
    );

    // Positive control: the count is wired to the path the external verb
    // takes, so the zero above is a measurement rather than a dead counter.
    let external = lca_cli::Cli::parse_from(["lca", "conformance.probe", "chain"]);
    let code = runtime.block_on(lca_cli::run(external));
    assert_eq!(code, 0, "the external command exits ok");
    assert_eq!(
        lca_cli::registry::assemble_count(),
        after_builtin + 1,
        "the external verb assembles the extension registry exactly once"
    );

    // Gh #171 slice 4: the hidden completion query is the one completion
    // path that assembles the registry, and it does so exactly once.
    let complete = lca_cli::Cli::parse_from(["lca", "__complete", "conf"]);
    let code = runtime.block_on(lca_cli::run(complete));
    assert_eq!(code, 0, "the completion query exits ok");
    assert_eq!(
        lca_cli::registry::assemble_count(),
        after_builtin + 2,
        "the completion query assembles the extension registry exactly once"
    );
}
