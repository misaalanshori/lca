//! Gh #645: an external MCP server behind the extension sandbox.
//!
//! Phase 1's stdio rows are here; phase 2's HTTP rows are in the `http_rows`
//! module beside them, and both drive the same fresh component through the same
//! host.
//!
//! The guest (`extensions/mcp-server`) speaks JSON-RPC over the host's
//! `process` pipes and exports the server's tools through the `tool-catalog`
//! world. These rows drive the **committed component** through the real host:
//! the fixture server is a Python script on the workspace, so the process never
//! leaves the sandbox's declared command.
//!
//! Unix-only: the fixture is a `#!/usr/bin/env python3` script and the test
//! relies on a POSIX executable bit. The client rules that do not need a
//! process (id matching, timeout, notifications) have their own native rows in
//! the extension crate; this file is the sandbox boundary.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

// A test root is a crate root, so its siblings are reached with `#[path]`
// (gh #552's rule). Phase 1's rows are unchanged; phase 2's live beside their
// mock in `mcp_server_645/http.rs`, and the harness they share is beside them.
#[path = "mcp_server_645/harness.rs"]
mod harness;
use harness::*;
#[path = "mcp_server_645/http.rs"]
mod http_rows;

use lca_ext_abi::ExtensionDispatch;
use lca_ext_host::ExtHost;
use lca_protocol::ToolResultStatus;

// Verifies: gh #645 - the server's tools are listed through the catalog world,
// with the schemas the server declared.
#[test]
fn an_mcp_servers_tools_are_listed_through_the_tool_world() {
    let Some(fixture) = fresh_component() else {
        return;
    };
    let sandbox = Sandbox::new("list");
    let mut host = ExtHost::new(limits(100_000_000), sandbox.env());
    let extension = host.load(&fixture, MANIFEST).expect("the component loads");
    let specs = extension.tool_specs().expect("the catalog lists");
    assert!(
        specs.len() >= 5,
        "echo, snapshot, noise, hang and spin: {specs:?}"
    );
    let echo = spec_named(&specs, "echo");
    assert_eq!(echo.description, "Echoes its text argument back.");
    assert!(
        echo.parameters.to_string().contains("\"text\""),
        "the server's inputSchema crosses: {}",
        echo.parameters
    );
    let _ = spec_named(&specs, "snapshot");
}

// Verifies: gh #645 - a call reaches the server and its text and structured
// payload come back through the catalog result.
#[test]
fn a_tool_call_reaches_the_server_and_its_result_comes_back() {
    let Some(fixture) = fresh_component() else {
        return;
    };
    let sandbox = Sandbox::new("call");
    let mut host = ExtHost::new(limits(100_000_000), sandbox.env());
    let extension = host.load(&fixture, MANIFEST).expect("the component loads");
    let specs = extension.tool_specs().expect("the catalog lists");
    let echo = spec_named(&specs, "echo").name.clone();
    let result = block_on(extension.execute_tool(&call(&echo, r#"{"text":"hello"}"#)))
        .expect("the call runs");
    assert_eq!(result.status, ToolResultStatus::Ok);
    assert_eq!(result.content, "echo: hello");

    let snapshot = spec_named(&specs, "snapshot").name.clone();
    let result =
        block_on(extension.execute_tool(&call(&snapshot, "{}"))).expect("the snapshot runs");
    assert_eq!(result.status, ToolResultStatus::Ok);
    assert_eq!(result.content, "snapshot taken");
    let structured = result
        .extras
        .get("structured_content")
        .expect("structured content crosses as the declared extras key");
    assert!(
        structured.contains("\"kind\":\"snapshot\""),
        "the payload is the server's: {structured}"
    );
}

// Verifies: gh #645 - a reply for an unknown id is dropped by the guest, and
// the real reply (sent after it) is the one that answers the call.
#[test]
fn a_reply_for_an_unknown_id_is_dropped() {
    let Some(fixture) = fresh_component() else {
        return;
    };
    let sandbox = Sandbox::new("noise");
    let mut host = ExtHost::new(limits(100_000_000), sandbox.env());
    let extension = host.load(&fixture, MANIFEST).expect("the component loads");
    let specs = extension.tool_specs().expect("the catalog lists");
    let noise = spec_named(&specs, "noise").name.clone();
    let result = block_on(extension.execute_tool(&call(&noise, r#"{"text":"still here"}"#)))
        .expect("the call runs");
    assert_eq!(result.status, ToolResultStatus::Ok);
    assert_eq!(result.content, "echo: still here");
}

// Verifies: gh #645, FR-PERM-3 - a manifest without `process` cannot spawn, the
// refusal is recorded, and nothing is listed (the guest's error is named, not
// silently turned into an empty catalog that pretends the server has no tools).
#[test]
fn an_undeclared_capability_is_refused_at_the_import_boundary() {
    let Some(fixture) = fresh_component() else {
        return;
    };
    let sandbox = Sandbox::new("denied");
    let mut host = ExtHost::new(limits(100_000_000), sandbox.env());
    let extension = host
        .load(&fixture, &manifest_without_process())
        .expect("the world links with the import denied");
    let specs = extension
        .tool_specs()
        .expect("an empty catalog is not an error");
    assert!(specs.is_empty(), "no tools without the spawn: {specs:?}");
    assert!(
        extension.denial_count() >= 1,
        "the refused spawn is recorded"
    );
    assert!(
        extension
            .denials()
            .iter()
            .any(|denial| denial.capability == "process"),
        "the denial names process: {:?}",
        extension.denials()
    );
}

// Verifies: gh #645 - the guest is bounded: a spinning tool traps on fuel
// instead of hanging the turn (the probe's fuel pin, on this guest).
#[test]
fn the_extension_is_bounded() {
    let Some(fixture) = fresh_component() else {
        return;
    };
    let sandbox = Sandbox::new("fuel");
    let mut host = ExtHost::new(limits(5_000_000), sandbox.env());
    let extension = host.load(&fixture, MANIFEST).expect("the component loads");
    let specs = extension.tool_specs().expect("the catalog lists");
    let spin = spec_named(&specs, "spin").name.clone();
    let error = block_on(extension.execute_tool(&call(&spin, "{}")))
        .expect_err("the spin exhausts the fuel");
    let text = format!("{error:?}").to_lowercase();
    assert!(
        text.contains("fuel") || text.contains("trap") || text.contains("exhaust"),
        "the failure names the bound: {error:?}"
    );
}
