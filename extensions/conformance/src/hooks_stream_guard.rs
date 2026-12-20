wit_bindgen::generate!({
    path: "../../wit",
    world: "hooks-stream-guard",
    export_macro_name: "export_hooks_stream_guard",
    with: {
        "lca:host/log@0.7.0": generate,
        "lca:host/fs@0.7.0": generate,
        "lca:host/trust@0.7.0": generate,
    },
});

use exports::lca::ext::hook_stream_guard::{Guest, Trigger, Verdict};

pub struct HooksStreamGuardComponent;

impl Guest for HooksStreamGuardComponent {
    fn check_text(tail: String, _window_dropped: bool) -> Verdict {
        match crate::stream_guard_verdict(&tail) {
            lca_protocol::StreamGuardVerdict::Continue => Verdict::Continue,
            lca_protocol::StreamGuardVerdict::Trip(trip) => Verdict::Trip(Trigger {
                rule_id: trip.rule_id,
                reminder: trip.reminder,
            }),
        }
    }
}

export_hooks_stream_guard!(HooksStreamGuardComponent);
