wit_bindgen::generate!({
    path: "../../wit",
    world: "hooks-settle",
    export_macro_name: "export_hooks_settle",
    with: {
        "lca:host/log@0.7.0": generate,
    },
});

use exports::lca::ext::hook_agent_before_settle::Guest as SettleGuest;
use exports::lca::ext::hook_turn_end::{Guest as TurnEndGuest, SettleDecision, SettleSummary};

pub struct HooksSettleComponent;

impl TurnEndGuest for HooksSettleComponent {
    fn on_turn_end(summary: SettleSummary) -> SettleDecision {
        if summary.rounds == crate::TURN_STATUS_ECHO_ROUNDS {
            // Gh #149: how the turn ended is a two-case enum on the wire now.
            // Echoing which case arrived is the only channel this world has to
            // report, and it is what makes the host's `turn-status` mapping
            // observable instead of merely compiled.
            let seen = match summary.status {
                lca::ext::types::TurnStatus::Ok => "ok",
                lca::ext::types::TurnStatus::Error => "error",
            };
            return SettleDecision {
                append: Some(format!("settle-echo: {seen}")),
                continue_once: false,
            };
        }
        SettleDecision {
            append: None,
            continue_once: false,
        }
    }
}

impl SettleGuest for HooksSettleComponent {
    fn on_agent_before_settle(_summary: SettleSummary) -> SettleDecision {
        SettleDecision {
            append: None,
            continue_once: false,
        }
    }
}

export_hooks_settle!(HooksSettleComponent);
