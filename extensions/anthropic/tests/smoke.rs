//! Live Anthropic smoke (NFR-23 pattern): two tiny turns against the
//! real gateway. No credentials exist here, so these skip — that is
//! correct. To run them, hand a key by file reference only:
//! `export LCA_SMOKE_ANTHROPIC_KEY=$(cat <file>)`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::sync::{Arc, Mutex};

fn smoke_key() -> Option<String> {
    let Ok(key) = std::env::var("LCA_SMOKE_ANTHROPIC_KEY") else {
        eprintln!("skipping: LCA_SMOKE_ANTHROPIC_KEY is not set (NFR-23)");
        return None;
    };
    if key.is_empty() {
        eprintln!("skipping: LCA_SMOKE_ANTHROPIC_KEY is empty (NFR-23)");
        return None;
    }
    Some(key)
}

fn smoke_cap(key: &str, tag: &str) -> Arc<lca_tools::Capabilities> {
    let root = lca_testkit::scratch_path(&format!("lca-anthropic-smoke-{tag}"));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["project", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).expect("mkdir");
    }
    let mut grants = anthropic::manifest_grants();
    grants
        .adhoc_net
        .push(lca_permissions::parse_net_pattern("api.anthropic.com").expect("gateway pattern"));
    let cap = Arc::new(lca_tools::Capabilities::new(
        "anthropic",
        grants,
        lca_permissions::ScopeRoots {
            workspace: root.join("project"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        Arc::new(Mutex::new(SmokePrompt)),
        Arc::new(Mutex::new(
            lca_permissions::GrantStore::open(&root.join("grants.json")).expect("store"),
        )),
        root.join("project"),
        None,
    ));
    cap.credentials_set("api_key", key).expect("seed");
    cap
}

#[test]
fn anthropic_live_smoke() {
    let Some(key) = smoke_key() else {
        return;
    };
    let cap = smoke_cap(&key, "text");
    let request = lca_protocol::CompletionRequest {
        messages: vec![lca_protocol::ChatMessage::text(
            lca_protocol::MessageRole::User,
            "reply with exactly: smoke-ok",
        )],
        tools: Vec::new(),
        model: "claude-haiku-5-5".to_string(),
        stable_prefix: 0,
        extras: Default::default(),
    };
    let mut text = String::new();
    anthropic::run_provider_stream(cap.as_ref(), &request, &mut |event| {
        if let lca_protocol::StreamEvent::TextDelta { delta } = event {
            text.push_str(&delta);
        }
        true
    })
    .expect("live turn streams");
    assert!(text.contains("smoke-ok"), "the gateway answered: {text}");
}

// Verifies: gh #732 - an ordinary tool round on an adaptive model produces no
// prefix binding mismatch when LCA resends the assistant answer and tool result.
#[test]
fn an_ordinary_tool_round_drops_no_thinking() {
    use std::collections::HashMap;

    use lca_protocol::{
        ChatMessage, CompletionRequest, ContentBlock, MessageRole, ProviderCap, StreamEvent,
        ToolCall, ToolSpec,
    };

    let Some(key) = smoke_key() else {
        return;
    };
    let cap = smoke_cap(&key, "tool-round");
    let tools = vec![ToolSpec {
        name: "read".to_string(),
        description: "Read one file".to_string(),
        parameters: serde_json::json!({
            "type": "object",
            "properties": {"path": {"type": "string"}},
            "required": ["path"]
        }),
        output_schema: None,
        exposure: lca_protocol::ToolExposure::Direct,
        namespace: None,
        annotations: None,
        extras: Default::default(),
    }];
    let first = CompletionRequest {
        messages: vec![ChatMessage::text(
            MessageRole::User,
            "Call the read tool for a.txt. You must call the tool.",
        )],
        tools: tools.clone(),
        model: "claude-opus-5-6".to_string(),
        stable_prefix: 0,
        extras: Default::default(),
    };

    let mut content: Vec<ContentBlock> = Vec::new();
    let mut tool_calls: Vec<ToolCall> = Vec::new();
    let mut thinking_at: HashMap<u64, usize> = HashMap::new();
    let mut open_thinking: Option<u64> = None;
    let mut open_text: Option<usize> = None;
    let mut open_calls: HashMap<String, (String, String)> = HashMap::new();
    anthropic::run_provider_stream(cap.as_ref(), &first, &mut |event| {
        match event {
            StreamEvent::VendorEvent { kind, payload }
                if kind == lca_protocol::THINKING_START_KIND =>
            {
                let index = payload.get("index").and_then(|v| v.as_u64()).unwrap_or(0);
                let redacted = payload
                    .get("redacted")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                content.push(ContentBlock::Reasoning {
                    reasoning: String::new(),
                    signature: if redacted { Some(String::new()) } else { None },
                });
                thinking_at.insert(index, content.len() - 1);
                open_thinking = Some(index);
                open_text = None;
            }
            StreamEvent::ReasoningDelta { delta } => {
                if let Some(index) = open_thinking
                    && let Some(&at) = thinking_at.get(&index)
                    && let ContentBlock::Reasoning { reasoning, .. } = &mut content[at]
                {
                    reasoning.push_str(&delta);
                }
            }
            StreamEvent::VendorEvent { kind, payload }
                if kind == lca_protocol::THINKING_SIGNATURE_KIND =>
            {
                let index = payload.get("index").and_then(|v| v.as_u64()).unwrap_or(0);
                if let Some(&at) = thinking_at.get(&index)
                    && let ContentBlock::Reasoning {
                        reasoning,
                        signature,
                    } = &mut content[at]
                {
                    let redacted = payload
                        .get("redacted")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    if redacted {
                        reasoning.clear();
                    }
                    *signature = payload
                        .get("signature")
                        .and_then(|v| v.as_str())
                        .map(str::to_string);
                }
                if open_thinking == Some(index) {
                    open_thinking = None;
                }
            }
            StreamEvent::TextDelta { delta } => {
                let at = match open_text {
                    Some(at) => at,
                    None => {
                        content.push(ContentBlock::Text {
                            text: String::new(),
                        });
                        let at = content.len() - 1;
                        open_text = Some(at);
                        at
                    }
                };
                if let ContentBlock::Text { text } = &mut content[at] {
                    text.push_str(&delta);
                }
            }
            StreamEvent::ToolCallStart { call_id, name } => {
                open_calls.insert(call_id, (name, String::new()));
            }
            StreamEvent::ToolCallArgDelta { call_id, delta } => {
                if let Some((_, args)) = open_calls.get_mut(&call_id) {
                    args.push_str(&delta);
                }
            }
            StreamEvent::ToolCallEnd { call_id } => {
                if let Some((name, arguments)) = open_calls.remove(&call_id) {
                    tool_calls.push(ToolCall {
                        call_id,
                        name,
                        arguments,
                        parent_call_id: None,
                    });
                }
            }
            _ => {}
        }
        true
    })
    .expect("first tool-round turn streams");
    assert!(
        !tool_calls.is_empty(),
        "the model called the read tool: content={content:?}"
    );
    assert!(
        content
            .iter()
            .any(|block| matches!(block, ContentBlock::Reasoning { .. })),
        "the adaptive reply carried thinking: {content:?}"
    );

    let call_id = tool_calls[0].call_id.clone();
    let second = CompletionRequest {
        messages: vec![
            first.messages[0].clone(),
            ChatMessage {
                role: MessageRole::Assistant,
                content,
                tool_calls,
                tool_call_id: None,
                usage: None,
                extras: Default::default(),
            },
            ChatMessage::tool_result(call_id, "a.txt contains: hello"),
        ],
        tools,
        model: "claude-opus-5-6".to_string(),
        stable_prefix: 0,
        extras: Default::default(),
    };
    let (url, headers, body, _) =
        anthropic::build_request(cap.as_ref(), &second, &key, false).expect("build second request");
    let refs: Vec<(&str, &str)> = headers
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let handle = ProviderCap::net_request(cap.as_ref(), "POST", &url, &refs, Some(&body))
        .expect("send second request");
    let status = ProviderCap::net_response_status(cap.as_ref(), handle).expect("status");
    let mut response = Vec::new();
    while let Some(chunk) =
        ProviderCap::net_read_body(cap.as_ref(), handle, 64 * 1024).expect("read response")
    {
        response.extend_from_slice(&chunk);
    }
    let _ = ProviderCap::net_close_response(cap.as_ref(), handle);
    let response = String::from_utf8_lossy(&response);
    assert!(
        !response.contains("prefix_binding_mismatch"),
        "the API reported a prefix binding mismatch: {response}"
    );
    assert!(
        (200..300).contains(&status),
        "the second request failed with HTTP {status}: {response}"
    );
}

struct SmokePrompt;
impl lca_permissions::PermissionPrompt for SmokePrompt {
    fn ask(&mut self, _action: &lca_permissions::Action) -> lca_permissions::Decision {
        lca_permissions::Decision::Always
    }
    fn review_proposals(&mut self, _diff: &lca_permissions::ProposalDiff) -> bool {
        false
    }
}
