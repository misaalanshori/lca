//! Gh #786: an editor session waits for configured MCP servers and offers
//! their tools; permission requests wait for the session id.
//!
//! Verifies: gh #786 - the ACP worker calls `wait_for_startup` before the turn
//! writer and checks cancel after the wait; the permission bridge waits on a
//! condvar for the session id; the e2e rows and docs pin the same contract.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code.

use std::path::PathBuf;

fn read(rel: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {path:?}: {err}"))
}

// Verifies: gh #786 - the ACP worker drains MCP connections at the start of
// every turn, checks cancel immediately after the wait, and the permission
// bridge never writes a request before the session id is known.
#[test]
fn acp_waits_for_mcp_before_the_turn_and_permissions_wait_for_the_session_id() {
    let worker = read("crates/lca-cli/src/acp/worker.rs");
    let wait = worker
        .find("entry.mcp.wait_for_startup()")
        .expect("the worker calls wait_for_startup");
    let writer = worker
        .find("TurnWriter::new(")
        .expect("the worker builds the turn writer");
    assert!(
        wait < writer,
        "wait_for_startup runs before TurnWriter::new: wait={wait} writer={writer}"
    );
    let cancel_check = worker
        .find("if cancel.is_cancelled()")
        .expect("the worker checks cancel after the wait");
    let send = worker
        .find("send_with_cancel(")
        .expect("the worker sends with cancel");
    assert!(
        wait < cancel_check && cancel_check < send,
        "cancel is checked between the wait and the send: wait={wait} check={cancel_check} send={send}"
    );
    assert!(
        !worker.contains("    _mcp:"),
        "the manager is a live field, not only kept alive"
    );
    assert!(
        worker.contains("still connecting; their tools appear once they land"),
        "stderr carries the sentence rpc.rs uses"
    );

    let permission = read("crates/lca-cli/src/acp/permission.rs");
    assert!(
        permission.contains("session_id: Mutex<Option<String>>"),
        "the session id is optional until session creation returns"
    );
    assert!(
        permission.contains("session_id_ready: Condvar")
            && permission.contains(".wait(guard)")
            && permission.contains("session_id_ready.notify_all()"),
        "ask waits on the condvar and set/close wake it"
    );
    assert!(
        permission.contains("let Some(session_id) = self.wait_for_session_id()"),
        "ask refuses to write before the session id exists"
    );

    let e2e = read("crates/lca-cli/tests/e2e_acp/mcp.rs");
    for row in [
        "a_configured_mcp_server_offers_its_tools_in_an_editor_session",
        "a_still_starting_mcp_server_is_omitted_then_offered_on_a_later_turn",
        "session_cancel_during_the_mcp_wait_ends_as_cancelled",
    ] {
        assert!(e2e.contains(row), "the e2e row exists: {row}");
    }
    let docs = read("docs/acp.md");
    assert!(
        docs.contains(
            "The first prompt waits up to 10 seconds for configured direct-exposure MCP servers"
        ),
        "docs/acp.md states the prompt's MCP wait"
    );
}
