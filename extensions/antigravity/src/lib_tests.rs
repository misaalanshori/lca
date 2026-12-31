use super::*;

// Verifies: ADR-0029 - an image maps to Gemini's `inlineData` part with
// the base64 payload; text stays a `text` part.
#[test]
fn an_image_maps_to_an_inline_data_part() {
    let request = lca_protocol::CompletionRequest {
        messages: vec![lca_protocol::ChatMessage {
            role: lca_protocol::MessageRole::User,
            content: vec![
                lca_protocol::ContentBlock::Text {
                    text: "look".to_string(),
                },
                lca_protocol::ContentBlock::Image {
                    media_type: "image/png".to_string(),
                    bytes: vec![1, 2, 3],
                },
            ],
            tool_calls: Vec::new(),
            tool_call_id: None,
            usage: None,
            extras: Default::default(),
        }],
        tools: Vec::new(),
        model: "gemini".to_string(),
        stable_prefix: 0,
        extras: Default::default(),
    };
    let body = build_request(&request, "sys", "mock-project", "gemini-3.8-flash-low");
    let inner = &body["request"];
    let parts = inner["contents"][0]["parts"].as_array().expect("parts");
    assert_eq!(parts[0]["text"], "look");
    assert_eq!(parts[1]["inlineData"]["mimeType"], "image/png");
    assert_eq!(parts[1]["inlineData"]["data"], "AQID");
}

fn tool_message(
    call_id: &str,
    text: &str,
    image: Option<(&str, &[u8])>,
) -> lca_protocol::ChatMessage {
    let mut content = vec![lca_protocol::ContentBlock::Text {
        text: text.to_string(),
    }];
    if let Some((media_type, bytes)) = image {
        content.push(lca_protocol::ContentBlock::Image {
            media_type: media_type.to_string(),
            bytes: bytes.to_vec(),
        });
    }
    lca_protocol::ChatMessage {
        role: lca_protocol::MessageRole::Tool,
        content,
        tool_calls: Vec::new(),
        tool_call_id: Some(call_id.to_string()),
        usage: None,
        extras: Default::default(),
    }
}

fn tool_request(messages: Vec<lca_protocol::ChatMessage>) -> lca_protocol::CompletionRequest {
    lca_protocol::CompletionRequest {
        messages,
        tools: Vec::new(),
        model: "gemini".to_string(),
        stable_prefix: 0,
        extras: Default::default(),
    }
}

// Verifies: gh #113 - a tool result image reaches Gemini as an inlineData
// part after the functionResponse in the same user content.
#[test]
fn a_tool_result_image_maps_to_inline_data_after_the_function_response() {
    let request = tool_request(vec![tool_message(
        "call-7",
        "read shot.png",
        Some(("image/png", &[1, 2, 3])),
    )]);
    let body = build_request(&request, "sys", "mock-project", "gemini-3.8-flash-low");
    let contents = body["request"]["contents"].as_array().expect("contents");
    assert_eq!(contents.len(), 1, "one tool result turn: {contents:?}");
    assert_eq!(contents[0]["role"], "user");
    let parts = contents[0]["parts"].as_array().expect("parts");
    assert!(
        parts[0].get("functionResponse").is_some(),
        "the functionResponse comes first: {parts:?}"
    );
    assert_eq!(parts[1]["inlineData"]["mimeType"], "image/png");
    assert_eq!(parts[1]["inlineData"]["data"], "AQID");
}

// Verifies: gh #113 - parallel tool results share one user content, with
// every functionResponse before the inlineData parts they carry.
#[test]
fn parallel_tool_result_images_follow_all_function_responses() {
    let request = tool_request(vec![
        tool_message("call-1", "first", Some(("image/png", &[1, 2, 3]))),
        tool_message("call-2", "second", Some(("image/png", &[4, 5, 6]))),
    ]);
    let body = build_request(&request, "sys", "mock-project", "gemini-3.8-flash-low");
    let contents = body["request"]["contents"].as_array().expect("contents");
    assert_eq!(contents.len(), 1, "one shared user content: {contents:?}");
    let parts = contents[0]["parts"].as_array().expect("parts");
    assert_eq!(parts.len(), 4, "two responses then two images: {parts:?}");
    for part in &parts[..2] {
        assert!(
            part.get("functionResponse").is_some(),
            "the response parts lead: {parts:?}"
        );
    }
    assert_eq!(parts[2]["inlineData"]["data"], "AQID");
    assert_eq!(parts[3]["inlineData"]["data"], "BAUG");
}

fn assistant_with_call(signature: Option<&str>) -> lca_protocol::ChatMessage {
    lca_protocol::ChatMessage {
        role: lca_protocol::MessageRole::Assistant,
        content: vec![lca_protocol::ContentBlock::Reasoning {
            reasoning: "thinking…".to_string(),
            signature: signature.map(str::to_string),
        }],
        tool_calls: vec![lca_protocol::ToolCall {
            call_id: "call-5".to_string(),
            name: "default_api:list".to_string(),
            arguments: "{}".to_string(),
            parent_call_id: None,
        }],
        tool_call_id: None,
        usage: None,
        extras: Default::default(),
    }
}

fn function_call_part(body: &serde_json::Value) -> serde_json::Value {
    body["request"]["contents"][0]["parts"]
        .as_array()
        .expect("parts")
        .iter()
        .find(|part| part.get("functionCall").is_some())
        .expect("functionCall part")
        .clone()
}

// Verifies: thought_signature fix — the persisted Reasoning
// signature is echoed on replayed functionCall parts, which is what
// Gemini's generateContent API requires (HTTP 400 otherwise). Gh #352:
// the placement matters as much as the presence — the Cloud Code
// gateway rejected a nested signature live (both casings), so the part
// must carry it as a **sibling** of `functionCall`, and this row asserts
// the negative too (a mapping that nested it would still find the key
// with a `part["thoughtSignature"]` lookup on a flattened view, so the
// sibling assertion is the one that catches it).
#[test]
fn a_signed_reasoning_block_echoes_thought_signature_on_function_calls() {
    let request = lca_protocol::CompletionRequest {
        messages: vec![assistant_with_call(Some("sig-abc-123"))],
        tools: Vec::new(),
        model: "gemini".to_string(),
        stable_prefix: 0,
        extras: Default::default(),
    };
    let body = build_request(&request, "sys", "mock-project", "gemini-3.8-flash-low");
    let part = function_call_part(&body);
    assert_eq!(part["thoughtSignature"], "sig-abc-123");
    assert_eq!(part["functionCall"]["name"], "default_api:list");
    assert!(
        part["functionCall"].get("thoughtSignature").is_none()
            && part["functionCall"].get("thought_signature").is_none(),
        "the signature is a sibling of functionCall, never nested inside it: {part}"
    );
}

// Verifies: thought_signature fix — unsigned history sends no
// thoughtSignature key at all (never an empty one), on the part or
// inside the call.
#[test]
fn an_unsigned_reasoning_block_sends_no_thought_signature() {
    let request = lca_protocol::CompletionRequest {
        messages: vec![assistant_with_call(None)],
        tools: Vec::new(),
        model: "gemini".to_string(),
        stable_prefix: 0,
        extras: Default::default(),
    };
    let body = build_request(&request, "sys", "mock-project", "gemini-3.8-flash-low");
    let part = function_call_part(&body);
    assert!(
        part.get("thoughtSignature").is_none(),
        "absent means absent, not empty: {part}"
    );
    assert!(part["functionCall"].get("thoughtSignature").is_none());
}

// Verifies: gh #352 - **the redacted shape replays too.** Some vendors keep
// the signature and redact the reasoning text (`text` empty, `signature`
// present), which the typed case has to express because it carries both
// fields. The old extras-key reconstruction produced exactly this shape, so a
// conversion that dropped an empty-text block would regress a live path.
#[test]
fn a_redacted_reasoning_block_still_echoes_its_signature() {
    let mut message = assistant_with_call(Some("sig-redacted"));
    message.content = vec![lca_protocol::ContentBlock::Reasoning {
        reasoning: String::new(),
        signature: Some("sig-redacted".to_string()),
    }];
    let request = lca_protocol::CompletionRequest {
        messages: vec![message],
        tools: Vec::new(),
        model: "gemini".to_string(),
        stable_prefix: 0,
        extras: Default::default(),
    };
    let body = build_request(&request, "sys", "mock-project", "gemini-3.8-flash-low");
    let part = function_call_part(&body);
    assert_eq!(part["thoughtSignature"], "sig-redacted");
}
