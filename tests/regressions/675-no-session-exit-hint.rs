//! GitHub #675: a `--no-session` run must print no resume hint, because the
//! volatile store root the session lives under is deleted when the run exits.
//!
//! The real-pane rows drive `/exit`, the `Ctrl+C` chord and EOF; this file pins
//! the shared gates so a future exit path cannot advertise the doomed temp path
//! again:
//! - the CLI exit builder checks the volatile owner before selecting a session
//!   or building a path;
//! - the fullscreen exit hint checks the same volatile flag;
//! - the host wires the volatile flag from the `VolatileStore` it actually owns.
//!
//! Verifies: gh #675.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::PathBuf;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
    let path = root().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {path:?}: {err}"))
}

fn function_body<'a>(source: &'a str, needle: &str) -> &'a str {
    let at = source
        .find(needle)
        .unwrap_or_else(|| panic!("`{needle}` exists in the source"));
    let body = &source[at..];
    let end = body.find("\n    }\n").unwrap_or(body.len());
    &body[..end]
}

// Verifies: gh #675 - the exit hint is gated on the volatile owner (not on the
// session log or path), and the fullscreen hint is gated on the same flag so
// every exit path is silent in a `--no-session` run.
#[test]
fn a_no_session_exit_prints_no_resume_hint() {
    let close = read("crates/lca-cli/src/tui/close.rs");
    let hint = function_body(&close, "pub(super) fn exit_resume_hint(");
    let gate = hint
        .find("_volatile")
        .unwrap_or_else(|| panic!("the exit hint checks the volatile owner: {hint}"));
    let lookup = hint
        .find("current_session")
        .unwrap_or_else(|| panic!("the hint reads the ended session: {hint}"));
    assert!(
        gate < lookup,
        "the volatile gate must precede every session lookup and path decision: {hint}"
    );

    let run = read("crates/lca-ui/src/run_screen.rs");
    let at = run
        .find("fn exit_hint(")
        .expect("the fullscreen hint exists");
    let tail = &run[at..];
    let fullscreen = &tail[..tail.find("\n}\n").expect("the fullscreen hint has a body")];
    let gate = fullscreen
        .find("volatile")
        .unwrap_or_else(|| panic!("the fullscreen hint checks the volatile flag: {fullscreen}"));
    let command = fullscreen
        .find("resume_command(")
        .unwrap_or_else(|| panic!("the fullscreen hint builds the command: {fullscreen}"));
    assert!(
        gate < command,
        "the volatile gate wins before the command is formatted: {fullscreen}"
    );

    let state = read("crates/lca-ui/src/state.rs");
    assert!(
        state.contains("pub volatile: bool"),
        "UiHooks carries the volatile flag so the interface can suppress its own hint"
    );

    let hooks = read("crates/lca-cli/src/tui/hooks.rs");
    assert!(
        hooks.contains("volatile: self._volatile.is_some()"),
        "the host wires the flag from the VolatileStore it owns"
    );
}
