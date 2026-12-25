wit_bindgen::generate!({
    path: "../../wit",
    world: "hooks",
    export_macro_name: "export_hooks",
    with: {
        "lca:host/ui-dialogs@0.7.0": generate,
        // Gh #224: the hooks world gained these three imports (fs for the
        // revert snapshot lifecycle, session turns for the shared session id).
        "lca:host/log@0.7.0": generate,
        "lca:host/fs@0.7.0": generate,
        "lca:host/session-turns@0.7.0": generate,
        "lca:host/types@0.7.0": generate,
        // Gh #4: the clock and the extension's own state bag (additive).
        "lca:host/clock@0.7.0": generate,
        "lca:host/state@0.7.0": generate,
        "lca:host/trust@0.7.0": generate,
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

pub struct HooksComponent;

impl PreTurnGuest for HooksComponent {
    /// Gh #198: the pre-turn hook answers the turn's effort override. The
    /// conformance extension observes and never overrides, which is also the
    /// answer the native twin gives (its trait default), so the cross-mode diff
    /// has a defined value on both sides.
    fn on_pre_turn(_prompt: String) -> Option<String> {
        None
    }
}

impl PreToolGuest for HooksComponent {
    fn on_pre_tool_use(call: ToolCall) -> Action {
        // One policy source (crate::pre_tool_action), mapped to the
        // WIT variant: the native twin runs the identical decision.
        match crate::pre_tool_action(&call.name) {
            lca_protocol::HookAction::Allow => Action::Allow,
            lca_protocol::HookAction::Deny(reason) => Action::Deny(reason),
            // Gh #622: the replacement record has no call id to carry - the host
            // keeps the model's, so a hook cannot orphan the call it replaced.
            lca_protocol::HookAction::Replace(replacement) => Action::Replace(ToolReplacement {
                name: replacement.name,
                arguments: replacement.arguments,
            }),
        }
    }
}

impl PostToolGuest for HooksComponent {
    fn on_post_tool_use(_call: PostCall, _outcome: PostResult) {}
}

impl PostTurnGuest for HooksComponent {
    fn on_post_turn_end(_status: exports::lca::ext::hook_post_turn_end::TurnStatus) {}
}

impl AttentionGuest for HooksComponent {
    fn on_attention_required(_reason: String) {}
}

impl CloseGuest for HooksComponent {
    fn on_session_close() {}
}

export_hooks!(HooksComponent);
