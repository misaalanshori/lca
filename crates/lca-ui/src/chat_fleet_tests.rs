//! The delegate fleet's live footer rows (gh #409 §4.2): the per-worker row's
//! fields, the rollup's summed usage, and the shared `footer` region's
//! three-row cap. The rows drive the real `Chat` viewport, not a helper.

use std::sync::{Arc, Mutex};

use super::{options, strip};
use crate::chat::Chat;
use lca_protocol::Usage;
use lca_protocol::fleet::{Fleet, FleetStatus, FleetWorker, SharedFleet};
use lca_tui::engine::keybindings::KeybindingsManager;

fn chat_with_fleet(
    footer_guest: Option<
        impl Fn(&str) -> Vec<(String, lca_protocol::WidgetTree)> + Send + Sync + 'static,
    >,
) -> (Chat, SharedFleet) {
    let shared: SharedFleet = Arc::new(Mutex::new(Fleet::new()));
    let mut opts = options();
    // The colored theme proves the status glyph carries its role SGR.
    opts.plain = false;
    opts.fleet = Some(shared.clone());
    opts.render_regions =
        footer_guest.map(|render| Arc::new(render) as crate::state::RegionRenderer);
    let chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    (chat, shared)
}

fn usage(input: u64, output: u64, cost: f64) -> Usage {
    Usage {
        input,
        output,
        cost,
        ..Default::default()
    }
}

// Verifies: gh #409 §4.2 - a worker's live footer row carries its status
// icon, role/name, turns, ↑/↓ tokens, cost, task and the live `▸ current tool`
// line while a call is in flight; the row reaches the composed frame with the
// icon's accent SGR intact.
#[test]
fn a_fleet_row_shows_the_childs_status_tokens_and_current_call() {
    let (mut chat, shared) =
        chat_with_fleet(None::<fn(&str) -> Vec<(String, lca_protocol::WidgetTree)>>);
    {
        let mut fleet = lca_protocol::fleet::lock(&shared);
        let mut worker = FleetWorker::new(
            "call-1",
            "scout",
            "find the oauth path",
            Some("delegate-abc".to_string()),
            Some(4242),
        );
        worker.turns = 2;
        worker.add_usage(&usage(1200, 340, 0.01));
        worker.current_tool = Some("read src/auth.rs".to_string());
        fleet.start_worker(worker);
    }
    let lines = chat.fleet_lines(120);
    assert_eq!(lines.len(), 2, "rollup + one worker row");
    let plain = strip(&lines).join("\n");
    for needle in [
        FleetStatus::Running.glyph(),
        "scout",
        "find the oauth path",
        "2 turns",
        "↑1.2k",
        "↓340",
        "$0.01",
        "▸ read src/auth.rs",
    ] {
        assert!(plain.contains(needle), "{needle:?} missing from:\n{plain}");
    }
    assert!(
        lines[1].contains('\u{1b}'),
        "the running icon carries its role SGR: {:?}",
        lines[1]
    );
    let frame = strip(&chat.viewport(120, 30, 0)).join("\n");
    assert!(
        frame.contains("scout") && frame.contains("▸ read src/auth.rs"),
        "the live row reaches the composed frame:\n{frame}"
    );
}

// Verifies: gh #409 §4.2 - two children get one row each and the rollup sums
// their turns, input/output tokens and cost; the rollup is the header row so
// two workers plus the total fit the footer region's three-row cap exactly,
// leaving no row for an extension's `footer` answer.
#[test]
fn the_fleet_rollup_sums_the_childrens_usage() {
    fn guest(region: &str) -> Vec<(String, lca_protocol::WidgetTree)> {
        if region == "footer" {
            vec![(
                "ext".to_string(),
                lca_protocol::WidgetTree {
                    nodes: vec![lca_protocol::Widget::Text {
                        content: "guest footer row".to_string(),
                        role: "muted".to_string(),
                    }],
                },
            )]
        } else {
            Vec::new()
        }
    }
    let (mut chat, shared) = chat_with_fleet(Some(guest));
    {
        let mut fleet = lca_protocol::fleet::lock(&shared);
        let mut first = FleetWorker::new("c1", "scout", "inspect auth", None, Some(1));
        first.turns = 1;
        first.add_usage(&usage(120, 30, 0.01));
        first.status = FleetStatus::Completed;
        first.current_tool = None;
        fleet.start_worker(first);
        let mut second = FleetWorker::new("c2", "reviewer", "check tests", None, Some(2));
        second.turns = 2;
        second.add_usage(&usage(200, 50, 0.02));
        second.status = FleetStatus::Aborted;
        second.error = Some("aborted by the user".to_string());
        fleet.start_worker(second);
    }
    let lines = chat.fleet_lines(140);
    assert_eq!(lines.len(), 3, "rollup + two worker rows");
    let plain = strip(&lines);
    assert!(
        plain[0].contains("fleet 2 workers")
            && plain[0].contains("3 turns")
            && plain[0].contains("↑320")
            && plain[0].contains("↓80")
            && plain[0].contains("$0.03"),
        "the header line is the summed rollup: {:?}",
        plain[0]
    );
    assert!(
        plain[1].contains("scout")
            && plain[1].contains("↑120")
            && plain[1].contains("↓30")
            && plain[1].contains("$0.01"),
        "the first child's own row: {:?}",
        plain[1]
    );
    assert!(
        plain[2].contains("reviewer")
            && plain[2].contains("↑200")
            && plain[2].contains("↓50")
            && plain[2].contains("$0.02")
            && plain[2].contains(FleetStatus::Aborted.glyph()),
        "the second child's own row: {:?}",
        plain[2]
    );
    let frame = strip(&chat.viewport(140, 30, 0)).join("\n");
    assert!(
        frame.contains("fleet 2 workers") && frame.contains("reviewer"),
        "the fleet reaches the frame:\n{frame}"
    );
    assert!(
        !frame.contains("guest footer row"),
        "three fleet rows fill the region cap; the extension row is elided:\n{frame}"
    );
}
