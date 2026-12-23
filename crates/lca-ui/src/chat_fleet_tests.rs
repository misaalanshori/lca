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

#[allow(clippy::too_many_arguments)]
fn worker(
    id: &str,
    name: &str,
    task: &str,
    status: FleetStatus,
    input: u64,
    output: u64,
    cost: f64,
    summary: &str,
    tools: &[(&str, &str, &str, &str)],
) -> FleetWorker {
    let mut w = FleetWorker::new(id, name, task, Some(format!("delegate-{id}")), Some(1));
    w.status = status;
    w.turns = 1;
    w.add_usage(&usage(input, output, cost));
    w.summary = Some(summary.to_string());
    for (call_id, tool, args, result) in tools {
        w.note_tool_call(
            (*call_id).to_string(),
            (*tool).to_string(),
            (*args).to_string(),
        );
        w.note_tool_result(call_id, result);
    }
    w
}

// Verifies: gh #409 §4.2 - the rollup sums every parallel worker (three here,
// more than the footer's two worker rows) and the footer stays at its
// three-row cap: rollup + first two workers, with the rest in the reports.
#[test]
fn the_fleet_rollup_sums_parallel_workers() {
    let (mut chat, shared) =
        chat_with_fleet(None::<fn(&str) -> Vec<(String, lca_protocol::WidgetTree)>>);
    {
        let mut fleet = lca_protocol::fleet::lock(&shared);
        fleet.start_worker(worker(
            "c1",
            "scout",
            "map the auth path",
            FleetStatus::Completed,
            100,
            20,
            0.01,
            "auth mapped",
            &[],
        ));
        fleet.start_worker(worker(
            "c2",
            "reviewer",
            "check the tests",
            FleetStatus::Completed,
            200,
            40,
            0.02,
            "tests checked",
            &[],
        ));
        fleet.start_worker(worker(
            "c3",
            "builder",
            "run the suite",
            FleetStatus::Running,
            300,
            60,
            0.03,
            "",
            &[],
        ));
    }
    let lines = chat.fleet_lines(140);
    assert_eq!(lines.len(), 3, "rollup + two worker rows fit the 3-row cap");
    let plain = strip(&lines);
    assert!(
        plain[0].contains("fleet 3 workers")
            && plain[0].contains("3 turns")
            && plain[0].contains("↑600")
            && plain[0].contains("↓120")
            && plain[0].contains("$0.06"),
        "the rollup sums all three workers: {:?}",
        plain[0]
    );
    assert!(plain[1].contains("scout") && plain[2].contains("reviewer"));
    assert_eq!(chat.handle_key("\x0f"), crate::state::Action::Continue);
    let frame = strip(&chat.viewport(160, 80, 0)).join("\n");
    assert!(
        frame.contains("builder"),
        "the third worker is in the reports:\n{frame}"
    );
}

// Verifies: gh #409 §4.2 - `Ctrl+O` expands the fleet into per-worker Markdown
// reports naming task, status, usage/cost, summary and a tool-history row, and
// the same chord collapses them again. It composes additively with the
// transcript's own expand (tool cards + startup header), not replacing it.
#[test]
fn ctrl_o_expands_the_fleet_to_per_worker_markdown_reports() {
    let (mut chat, shared) =
        chat_with_fleet(None::<fn(&str) -> Vec<(String, lca_protocol::WidgetTree)>>);
    {
        let mut fleet = lca_protocol::fleet::lock(&shared);
        fleet.start_worker(worker(
            "c1",
            "scout",
            "inspect the auth path",
            FleetStatus::Completed,
            120,
            30,
            0.01,
            "found the auth path",
            &[
                ("t1", "read", "src/auth.rs", "ok"),
                ("t2", "shell", "$ cargo test", "running"),
            ],
        ));
        fleet.start_worker(worker(
            "c2",
            "reviewer",
            "check the tests",
            FleetStatus::Failed,
            200,
            50,
            0.02,
            "",
            &[("t3", "grep", "/token/", "error")],
        ));
        if let Some(w) = fleet.worker_mut("c2") {
            w.error = Some("worker exited with code 1".to_string());
        }
    }
    let collapsed = strip(&chat.viewport(160, 80, 0)).join("\n");
    assert!(
        !collapsed.contains("Fleet reports"),
        "reports are collapsed by default:\n{collapsed}"
    );
    assert_eq!(chat.handle_key("\x0f"), crate::state::Action::Continue);
    let expanded = strip(&chat.viewport(160, 80, 0)).join("\n");
    for needle in [
        "Fleet reports (2 workers)",
        "scout",
        "inspect the auth path",
        "done",
        "↑120 ↓30 · $0.01",
        "found the auth path",
        "read src/auth.rs — ok",
        "shell $ cargo test — running",
        "reviewer",
        "failed",
        "↑200 ↓50 · $0.02",
        "worker exited with code 1",
        "grep /token/ — error",
    ] {
        assert!(
            expanded.contains(needle),
            "{needle:?} missing from the expanded reports:\n{expanded}"
        );
    }
}

#[test]
fn the_reports_collapse_again() {
    let (mut chat, shared) =
        chat_with_fleet(None::<fn(&str) -> Vec<(String, lca_protocol::WidgetTree)>>);
    {
        let mut fleet = lca_protocol::fleet::lock(&shared);
        fleet.start_worker(worker(
            "c1",
            "scout",
            "inspect the auth path",
            FleetStatus::Completed,
            120,
            30,
            0.01,
            "found the auth path",
            &[("t1", "read", "src/auth.rs", "ok")],
        ));
    }
    assert_eq!(chat.handle_key("\x0f"), crate::state::Action::Continue);
    let expanded = strip(&chat.viewport(160, 80, 0)).join("\n");
    assert!(expanded.contains("Fleet reports (1 worker)"));
    assert!(expanded.contains("read src/auth.rs — ok"));
    assert_eq!(chat.handle_key("\x0f"), crate::state::Action::Continue);
    let collapsed = strip(&chat.viewport(160, 80, 0)).join("\n");
    assert!(
        !collapsed.contains("Fleet reports") && !collapsed.contains("read src/auth.rs — ok"),
        "the same chord collapsed the reports:\n{collapsed}"
    );
    assert!(
        collapsed.contains("fleet 1 worker"),
        "the compact rollup row remains:\n{collapsed}"
    );
}

// Verifies: gh #409 §4.2 - a worker row carries a recent-tools ring over the
// tail of its tool history: at most three calls, newest last, oldest calls
// outside the cap counted in `+N more`, and each entry carries the transcript's
// status glyph and role (ok success, error error).
#[test]
fn a_worker_row_shows_its_recent_tools_and_plus_n_more() {
    let (chat, shared) =
        chat_with_fleet(None::<fn(&str) -> Vec<(String, lca_protocol::WidgetTree)>>);
    {
        let mut fleet = lca_protocol::fleet::lock(&shared);
        let mut w = FleetWorker::new(
            "c1",
            "scout",
            "map the auth path",
            Some("delegate-c1".to_string()),
            Some(1),
        );
        w.turns = 4;
        w.status = FleetStatus::Completed;
        w.note_tool_call("t1".to_string(), "read".to_string(), "a.rs".to_string());
        w.note_tool_result("t1", "ok");
        w.note_tool_call("t2".to_string(), "grep".to_string(), "/token/".to_string());
        w.note_tool_result("t2", "ok");
        w.note_tool_call(
            "t3".to_string(),
            "shell".to_string(),
            "$ cargo test".to_string(),
        );
        w.note_tool_result("t3", "error");
        w.note_tool_call("t4".to_string(), "write".to_string(), "b.rs".to_string());
        w.note_tool_result("t4", "ok");
        fleet.start_worker(w);
    }
    let lines = chat.fleet_lines(180);
    assert_eq!(lines.len(), 2, "rollup + one worker row");
    let row = &lines[1];
    let plain = strip(std::slice::from_ref(row)).remove(0);
    for needle in ["✓ grep", "✗ shell", "✓ write", "+1 more"] {
        assert!(plain.contains(needle), "{needle:?} missing from:\n{plain}");
    }
    assert!(
        !plain.contains("read"),
        "the oldest call falls outside the ring and is counted in `+1 more`:\n{plain}"
    );
    assert!(
        row.contains(&(chat.theme.success)("✓ grep")),
        "an ok call carries the transcript's success SGR: {row:?}"
    );
    assert!(
        row.contains(&(chat.theme.error)("✗ shell")),
        "an error call carries the transcript's error SGR: {row:?}"
    );
    assert!(
        plain.contains("✓ grep · ✗ shell · ✓ write · +1 more"),
        "the ring is the tail in call order followed by the hidden count:\n{plain}"
    );
}

// Verifies: gh #409 §4.2 - the live `▸ <current tool>` line and the ring
// agree: the in-flight call is the ring's running entry (dim `…`), its name
// is the one the `▸` line reports, and no other entry claims to be running.
#[test]
fn a_running_tool_in_the_ring_is_the_current_one() {
    let (chat, shared) =
        chat_with_fleet(None::<fn(&str) -> Vec<(String, lca_protocol::WidgetTree)>>);
    {
        let mut fleet = lca_protocol::fleet::lock(&shared);
        let mut w = FleetWorker::new(
            "c1",
            "scout",
            "map the auth path",
            Some("delegate-c1".to_string()),
            Some(1),
        );
        w.turns = 3;
        w.note_tool_call(
            "t1".to_string(),
            "read".to_string(),
            "src/auth.rs".to_string(),
        );
        w.note_tool_result("t1", "ok");
        w.note_tool_call("t2".to_string(), "grep".to_string(), "/token/".to_string());
        w.note_tool_result("t2", "ok");
        w.note_tool_call(
            "t3".to_string(),
            "shell".to_string(),
            "{\"command\":\"sleep 2\"}".to_string(),
        );
        w.current_tool = Some("shell $ sleep 2".to_string());
        fleet.start_worker(w);
    }
    let lines = chat.fleet_lines(180);
    let row = &lines[1];
    let plain = strip(std::slice::from_ref(row)).remove(0);
    assert!(
        plain.contains("▸ shell $ sleep 2"),
        "the live line names the current call:\n{plain}"
    );
    assert!(
        plain.contains("… shell"),
        "the ring marks the same call running:\n{plain}"
    );
    assert!(
        row.contains(&(chat.theme.dim)("… shell")),
        "the running entry carries the transcript's dim SGR: {row:?}"
    );
    assert_eq!(
        plain.matches('…').count(),
        1,
        "only the current call is marked running:\n{plain}"
    );
    let live_tool = plain
        .split("▸ ")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .unwrap_or("");
    assert_eq!(
        live_tool, "shell",
        "the ▸ line and the ring's running entry name the same tool:\n{plain}"
    );

    {
        let mut fleet = lca_protocol::fleet::lock(&shared);
        if let Some(w) = fleet.worker_mut("c1") {
            w.note_tool_result("t3", "ok");
            w.current_tool = None;
        }
    }
    let settled = chat.fleet_lines(180);
    let plain = strip(&settled).remove(1);
    assert!(
        plain.contains("✓ shell"),
        "the settled call remains in the ring as ok:\n{plain}"
    );
    assert!(
        !plain.contains("▸"),
        "the current-call line leaves when the call settles:\n{plain}"
    );
}

// Verifies: gh #409 §4.2 - the fleet row and the Ctrl+O per-worker report
// name the role preset, so a reader can see what a worker was allowed to do
// (not only the display name it was given).
#[test]
fn the_fleet_row_and_report_name_the_role() {
    let (mut chat, shared) =
        chat_with_fleet(None::<fn(&str) -> Vec<(String, lca_protocol::WidgetTree)>>);
    {
        let mut fleet = lca_protocol::fleet::lock(&shared);
        fleet.start_worker(
            FleetWorker::new(
                "c1",
                "scout",
                "inspect the auth path",
                Some("delegate-a".to_string()),
                Some(1),
            )
            .with_role("scout"),
        );
        fleet.start_worker(
            FleetWorker::new(
                "c2",
                "second",
                "check the tests",
                Some("delegate-b".to_string()),
                Some(2),
            )
            .with_role("reviewer"),
        );
    }
    let plain = strip(&chat.fleet_lines(160));
    assert!(
        plain[1].contains("scout [scout]"),
        "the worker row names its role: {}",
        plain[1]
    );
    assert!(
        plain[2].contains("second [reviewer]"),
        "a different display name still shows its role: {}",
        plain[2]
    );

    assert_eq!(chat.handle_key("\x0f"), crate::state::Action::Continue);
    let expanded = strip(&chat.viewport(160, 80, 0)).join("\n");
    assert!(
        expanded.contains("Fleet reports (2 workers)")
            && expanded.contains("- role: scout")
            && expanded.contains("- role: reviewer"),
        "the Ctrl+O reports name each worker's role:\n{expanded}"
    );
}

// Verifies: gh #674 - switching tabs mid-delegate keeps the running tab's
// fleet rows in its parked state (load_records does not clear them), the
// visible tab shows only its own fleet, `Ctrl+O` on return reports the same
// workers, and a new turn clears only its owner tab's fleet.
#[test]
fn switching_tabs_mid_delegate_keeps_the_fleet_and_a_completed_worker_reports_success() {
    use lca_tui::engine::keybindings::KeybindingsManager;
    let shared: SharedFleet = Arc::new(Mutex::new(Fleet::new()));
    let mut opts = options();
    opts.plain = true;
    opts.fleet = Some(shared.clone());
    // Host fixtures for a second tab and session switching.
    opts.hooks.new_session = Some(Arc::new(|| Some("s2".to_string())));
    opts.hooks.switch_session = Some(Arc::new(|id: &str| {
        Some(vec![lca_protocol::Record::User {
            v: lca_protocol::FORMAT_VERSION,
            ts: 1,
            id: format!("{id}-u"),
            parent: None,
            content: format!("history of {id}"),
            attachments: Vec::new(),
            queue: None,
        }])
    }));
    opts.hooks.current_session_id = Some(Arc::new(|| "s1".to_string()));
    let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    chat.handle_key("\x14"); // second tab (s2), active 1
    chat.select_tab(0); // tab 0 visible
    {
        let mut fleet = lca_protocol::fleet::lock(&shared);
        fleet.start_worker(worker(
            "c1",
            "scout",
            "inspect the auth path",
            FleetStatus::Running,
            120,
            30,
            0.01,
            "",
            &[("t1", "read", "src/auth.rs", "ok")],
        ));
    }
    assert!(
        chat.fleet_lines(120)
            .iter()
            .any(|line| line.contains("scout"))
    );
    // Mid-delegate switch away: tab 0's rows stay in its parked fleet and do
    // not appear in tab 1's footer.
    chat.select_tab(1);
    assert!(
        !chat
            .fleet_lines(120)
            .iter()
            .any(|line| line.contains("scout")),
        "the incoming tab does not inherit the running tab's fleet"
    );
    assert_eq!(
        lca_protocol::fleet::lock(&shared).workers().len(),
        1,
        "the tab switch/replay did not clear the running fleet"
    );
    // Switch back: the same row and expanded report are visible.
    chat.select_tab(0);
    let row = strip(&chat.fleet_lines(120)).join("\n");
    assert!(
        row.contains("scout") && row.contains("inspect the auth path"),
        "{row}"
    );
    assert_eq!(chat.handle_key("\x0f"), crate::state::Action::Continue);
    let report = strip(&chat.viewport(160, 80, 0)).join("\n");
    assert!(
        report.contains("Fleet reports (1 worker)") && report.contains("src/auth.rs"),
        "Ctrl+O report survives the tab round trip:\n{report}"
    );
    assert_eq!(chat.handle_key("\x0f"), crate::state::Action::Continue);

    // A new turn in tab 0 clears tab 0's fleet; tab 1's own fleet is untouched.
    chat.select_tab(1);
    {
        let tab1_fleet = chat.live_fleet().expect("tab 1 fleet");
        let mut fleet = lca_protocol::fleet::lock(&tab1_fleet);
        fleet.start_worker(worker(
            "other",
            "reviewer",
            "check tests",
            FleetStatus::Completed,
            10,
            5,
            0.0,
            "done",
            &[],
        ));
    }
    chat.select_tab(0);
    chat.on_turn_event(lca_protocol::TurnEvent::TurnStarted);
    assert!(
        chat.live_fleet()
            .is_some_and(|f| lca_protocol::fleet::lock(&f).is_empty())
    );
    chat.select_tab(1);
    assert_eq!(
        chat.live_fleet()
            .map(|f| lca_protocol::fleet::lock(&f).workers().len()),
        Some(1),
        "tab 1's fleet survives tab 0's new turn"
    );
}
