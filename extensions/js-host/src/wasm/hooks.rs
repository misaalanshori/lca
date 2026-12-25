//! The `hooks` world: JS scripts may register `lca.on(event, handler)` handlers
//! for the six frozen hook points (gh #192 P3). Only `pre-tool-use` carries a
//! verdict (allow, deny with a reason, or replace name/arguments); the rest
//! observe.

#![allow(unsafe_code)] // generated wit-bindgen export shims.

wit_bindgen::generate!({
    path: "../../wit",
    world: "hooks",
    export_macro_name: "export_js_host_hooks",
    with: {
        "lca:host/ui-dialogs@0.7.0": generate,
        "lca:host/log@0.7.0": generate,
        "lca:host/fs@0.7.0": generate,
        "lca:host/session-turns@0.7.0": generate,
        "lca:host/clock@0.7.0": generate,
        "lca:host/state@0.7.0": generate,
        "lca:host/trust@0.7.0": generate,
        "lca:host/types@0.7.0": generate,
    },
});

use exports::lca::ext::hook_attention_required::Guest as AttentionGuest;
use exports::lca::ext::hook_post_tool_use::{
    Guest as PostToolGuest, ToolCall as PostCall, ToolResult as PostResult,
};
use exports::lca::ext::hook_post_turn_end::Guest as PostTurnGuest;
use exports::lca::ext::hook_pre_tool_use::{
    Action, Guest as PreToolGuest, ToolCall, ToolReplacement,
};
use exports::lca::ext::hook_pre_turn::Guest as PreTurnGuest;
use exports::lca::ext::hook_session_close::Guest as CloseGuest;
use serde_json::json;

use super::loader::{self, HookVerdict};

struct JsHooks;

fn observe(event: &str, payload: serde_json::Value) {
    let _ = loader::invoke_hook(event, &payload.to_string());
}

impl PreTurnGuest for JsHooks {
    fn on_pre_turn(prompt: String) -> Option<String> {
        observe("pre-turn", json!({ "prompt": prompt }));
        None
    }
}

impl PreToolGuest for JsHooks {
    fn on_pre_tool_use(call: ToolCall) -> Action {
        let input: serde_json::Value =
            serde_json::from_str(&call.arguments).unwrap_or(serde_json::Value::Null);
        let payload = json!({
            "event": "pre-tool-use",
            "toolName": call.name,
            "toolCallId": call.call_id,
            "arguments": call.arguments,
            "parent": call.parent,
            "input": input,
        });
        match loader::invoke_hook("pre-tool-use", &payload.to_string()) {
            HookVerdict::Allow => Action::Allow,
            HookVerdict::Deny(reason) => Action::Deny(reason),
            HookVerdict::Replace { name, arguments } => {
                Action::Replace(ToolReplacement { name, arguments })
            }
        }
    }
}

impl PostToolGuest for JsHooks {
    fn on_post_tool_use(call: PostCall, outcome: PostResult) {
        observe(
            "post-tool-use",
            json!({
                "event": "post-tool-use",
                "toolName": call.name,
                "toolCallId": call.call_id,
                "arguments": call.arguments,
                "content": outcome.content,
            }),
        );
    }
}

impl PostTurnGuest for JsHooks {
    fn on_post_turn_end(status: exports::lca::ext::hook_post_turn_end::TurnStatus) {
        let name = match status {
            exports::lca::ext::hook_post_turn_end::TurnStatus::Ok => "ok",
            exports::lca::ext::hook_post_turn_end::TurnStatus::Error => "error",
        };
        observe(
            "post-turn-end",
            json!({ "event": "post-turn-end", "status": name }),
        );
    }
}

impl AttentionGuest for JsHooks {
    fn on_attention_required(reason: String) {
        observe(
            "attention-required",
            json!({ "event": "attention-required", "reason": reason }),
        );
    }
}

impl CloseGuest for JsHooks {
    fn on_session_close() {
        observe("session-close", json!({ "event": "session-close" }));
    }
}

export_js_host_hooks!(JsHooks);
