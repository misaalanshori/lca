//! Gh #767: `lca mcp list` names the connected protocol version.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::common;
use super::{mcp, sandbox};

// Verifies: gh #767 - `lca mcp list` prints the connected protocol version,
// and `--json` carries it.
#[test]
fn the_list_names_the_protocol_version() {
    let server = lca_testkit::LoopbackServer::start(|request| {
        let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap_or_default();
        let id = body.get("id").cloned().unwrap_or_default();
        let method = body
            .get("method")
            .and_then(|value| value.as_str())
            .unwrap_or("");
        match method {
            "initialize" => lca_testkit::LoopbackResponse::json(&serde_json::json!({
                "jsonrpc": "2.0", "id": id,
                "result": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "proto", "version": "1"},
                },
            })),
            "tools/list" => lca_testkit::LoopbackResponse::json(&serde_json::json!({
                "jsonrpc": "2.0", "id": id,
                "result": {"tools": [{"name": "t1", "description": "", "inputSchema": {"type": "object"}}]},
            })),
            _ => lca_testkit::LoopbackResponse::new(202, "text/plain", ""),
        }
    });
    let box_ = sandbox("mcp-list-protocol");
    let added = mcp(
        &box_,
        &["add", "proto", "--url", &format!("{}/mcp", server.url())],
    );
    assert_eq!(added.status.code(), Some(0), "{}", common::stderr(&added));
    let output = mcp(&box_, &["list"]);
    let text = common::stdout(&output);
    assert!(
        text.lines()
            .any(|line| line.trim() == "protocol: 2025-11-25"),
        "the list prints the protocol under the transport: {text}"
    );
    let json_output = mcp(&box_, &["list", "--json"]);
    let report: serde_json::Value =
        serde_json::from_str(&common::stdout(&json_output)).expect("the output is JSON");
    assert_eq!(report["servers"][0]["protocol"], "2025-11-25", "{report}");
}
