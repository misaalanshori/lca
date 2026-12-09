//! gh #596 - MCP prompts are deliberately not surfaced, and the absence is
//! pinned rather than assumed.
//!
//! # The decision
//!
//! pi's MCP client declares no `prompts` capability, never calls
//! `prompts/list` or `prompts/get`, and registers no command, skill or tool
//! from a prompt (the owner's decision for this issue). LCA already matched
//! that shape; what this row adds is the guard that keeps it matching: the
//! client must not advertise a capability it never honours, and no code path
//! may turn a prompt into a surface the model can reach.
//!
//! # Why a source scan
//!
//! The behavioural half is elsewhere: `lca-mcp`'s
//! `the_initialize_request_does_not_advertise_prompts` parses the payload, and
//! the two `a_prompts_list_changed_notification_is_ignored*` rows inject the
//! notification. This row pins the *class*: a future "the spec has it" that
//! calls a prompt method or adds the capability has to delete this row, not
//! merely forget one.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failure.

use std::path::{Path, PathBuf};

fn rust_sources(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap_or_else(|err| panic!("read {dir:?}: {err}")) {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

/// Code only: comment lines removed, so a doc comment that names the methods
/// this row forbids cannot trip it (the same rule gh #489's source guards use).
fn code_only(text: &str) -> String {
    text.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n")
}

// Verifies: gh #596 - no code path turns an MCP prompt into a command, skill or
// tool: the client never calls `prompts/list` or `prompts/get`, and the
// initialize payload it sends declares no `prompts` capability.
#[test]
fn no_mcp_prompt_reaches_the_model_as_a_command_or_skill() {
    let mut checked = 0;
    for root in ["crates/lca-mcp/src", "crates/lca-cli/src"] {
        for path in rust_sources(Path::new(root)) {
            let source = std::fs::read_to_string(&path)
                .unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
            let code = code_only(&source);
            // The quoted method, not the bare substring: the notification the
            // row itself injects is `notifications/prompts/list_changed`, and
            // a server may send it; what the client must never do is *call*
            // `"prompts/list"` or `"prompts/get"`.
            for method in ["\"prompts/list\"", "\"prompts/get\""] {
                assert!(
                    !code.contains(method),
                    "{} calls {method}; MCP prompts are not surfaced (gh #596), so \
                     nothing may list or fetch them",
                    path.display()
                );
            }
            checked += 1;
        }
    }
    assert!(
        checked > 10,
        "the scan found {checked} sources; the walk lost the tree"
    );

    let params = lca_mcp::wire::initialize_params();
    assert!(
        params["capabilities"].get("prompts").is_none(),
        "the initialize payload advertises a prompts capability it never honours: {params}"
    );
    assert_eq!(
        params["capabilities"],
        serde_json::json!({}),
        "no client capability is declared: {params}"
    );
}
