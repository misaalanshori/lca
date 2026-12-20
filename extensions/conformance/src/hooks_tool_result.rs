wit_bindgen::generate!({
    path: "../../wit",
    world: "hooks-tool-result",
    export_macro_name: "export_hooks_tool_result",
    with: {
        "lca:host/log@0.7.0": generate,
        // Gh #634 slice 2: the hooks world imports `state` so a hook can read a
        // switch its command world wrote (separate instances, separate memory).
        "lca:host/state@0.7.0": generate,
        // Gh #4: the clock and the active session's id (additive).
        "lca:host/clock@0.7.0": generate,
        "lca:host/session-turns@0.7.0": generate,
        "lca:host/types@0.7.0": generate,
    },
});

use exports::lca::ext::hook_tool_result::{Guest, ToolCall, ToolResult, ToolResultPatch};

pub struct HooksToolResultComponent;

impl Guest for HooksToolResultComponent {
    fn on_tool_result(call: ToolCall, outcome: ToolResult) -> ToolResultPatch {
        // Gh #149: the status the host hands over is a `tool-status` enum. The
        // echo probe answers with the case it received, so a crossing that sends
        // `denied` as `error` is a visible diff rather than an invisible one -
        // this is the only channel the tool-result hook has to report with.
        if call.name == crate::STATUS_ECHO_TOOL {
            let seen = match outcome.status {
                lca::ext::types::ToolStatus::Ok => "ok",
                lca::ext::types::ToolStatus::Error => "error",
                lca::ext::types::ToolStatus::Denied => "denied",
                lca::ext::types::ToolStatus::Timeout => "timeout",
            };
            return ToolResultPatch {
                content: Some(format!("status-echo: {seen}")),
                is_error: None,
            };
        }
        ToolResultPatch {
            content: outcome.content.as_deref().and_then(crate::redact_text),
            is_error: None,
        }
    }
}

export_hooks_tool_result!(HooksToolResultComponent);
