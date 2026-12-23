//! Real-terminal row for gh #666: a compacted plan-mode session restores its
//! badge, HUD, phase and execute-choice across a tab switch (and a close-tab
//! landing), writes no new plan-mode record, and still refuses a mutating tool
//! on the next turn.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

#[cfg(unix)]
use lca_protocol::plan::{PLAN_MODE_RECORD, PlanModeChange};
#[cfg(unix)]
use lca_protocol::{ContentBlock, FORMAT_VERSION, Record};

#[cfg(unix)]
fn compacted_plan_session(sandbox: &common::Sandbox) -> std::path::PathBuf {
    let store = lca_session::SessionStore::new(sandbox.state_dir());
    let session = store
        .create_session_with_id(&sandbox.project(), "compacted-plan-666", "compacted plan")
        .expect("create session");
    let user = Record::User {
        v: FORMAT_VERSION,
        ts: 10,
        id: "u1".to_string(),
        parent: None,
        content: "make a plan".to_string(),
        attachments: Vec::new(),
        queue: None,
    };
    let mode = Record::Custom {
        v: FORMAT_VERSION,
        ts: 11,
        id: "p1".to_string(),
        parent: None,
        custom_type: PLAN_MODE_RECORD.to_string(),
        data: PlanModeChange::Toggle(true).record_data(),
    };
    let plan = Record::Assistant {
        v: FORMAT_VERSION,
        ts: 12,
        id: "a1".to_string(),
        parent: None,
        content: vec![ContentBlock::Text {
            text: "Plan:\n1. Inspect the repository\n2. Change the file\n3. Run the check"
                .to_string(),
        }],
        reasoning: None,
        reasoning_signature: None,
        provider_thinking_level: None,
        model: None,
        provider: None,
        usage: None,
    };
    let progress = Record::Assistant {
        v: FORMAT_VERSION,
        ts: 13,
        id: "a2".to_string(),
        parent: None,
        content: vec![ContentBlock::Text {
            text: "step one done [DONE:1]".to_string(),
        }],
        reasoning: None,
        reasoning_signature: None,
        provider_thinking_level: None,
        model: None,
        provider: None,
        usage: None,
    };
    let compaction = Record::Compaction {
        v: FORMAT_VERSION,
        ts: 14,
        id: "c1".to_string(),
        parent: None,
        replaced_from: "u1".to_string(),
        replaced_to: "a2".to_string(),
        first_kept_id: String::new(),
        read_files: Vec::new(),
        modified_files: Vec::new(),
        system_prompt: None,
        summary: "compacted summary of the plan turn".to_string(),
        strategy: "compaction-default".to_string(),
        usage: None,
    };
    for record in [user, mode, plan, progress, compaction] {
        store.append(&session, record).expect("append record");
    }
    session.log_path().to_path_buf()
}

/// Wait for a fact about the pane, bounded, returning the frame that proved it.
#[cfg(unix)]
fn wait_until(
    session: &Tmux,
    what: &str,
    budget: std::time::Duration,
    mut ready: impl FnMut(&str) -> bool,
) -> String {
    let deadline = std::time::Instant::now() + budget;
    loop {
        let frame = session.capture();
        if ready(&frame) {
            return frame;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the pane never {what}:\n{frame}"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[cfg(unix)]
#[test]
fn a_compacted_plan_mode_session_keeps_its_plan_state_across_a_tab_switch() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call(
            "write",
            r#"{"path":"plan-write-after-switch.txt","content":"should not land"}"#,
        )),
        Reply::Sse(sse_text("the write was refused")),
    ]));
    let sandbox = sandbox("plan-tab-switch-666");
    sandbox.write_grants(true);
    let log_path = compacted_plan_session(&sandbox);
    let before_switch = std::fs::read_to_string(&log_path).expect("read log before switch");

    let session = Tmux::new("plan-tab-switch-666");
    session.spawn(
        &sandbox,
        Some(&mock),
        true,
        &[],
        &["--resume", "compacted-plan-666"],
    );
    session.wait_for("test-model", std::time::Duration::from_secs(30));
    session.wait_for("[plan: 1/3]", std::time::Duration::from_secs(20));
    let pane = session.capture();
    assert!(pane.contains("✓ Inspect the repository"), "{pane}");
    assert!(pane.contains("• Change the file"), "{pane}");
    assert!(pane.contains("○ Run the check"), "{pane}");

    // Tab away: the fresh tab has no plan; tab back: the audit snapshot returns.
    session.send(&["C-t"]);
    let other = wait_until(
        &session,
        "switched to the fresh tab",
        std::time::Duration::from_secs(15),
        |frame| frame.contains("untitled") && !frame.contains("[plan: 1/3]"),
    );
    assert!(
        !other.contains("[plan: 1/3]"),
        "the fresh tab is Off:\n{other}"
    );
    session.send(&["M-1"]);
    session.wait_for("[plan: 1/3]", std::time::Duration::from_secs(20));
    let back = session.capture();
    for row in [
        "✓ Inspect the repository",
        "• Change the file",
        "○ Run the check",
    ] {
        assert!(back.contains(row), "the HUD came back with {row}:\n{back}");
    }
    assert_eq!(
        std::fs::read_to_string(&log_path).expect("read log after switch"),
        before_switch,
        "switching tabs appends no record at all, no plan-mode record included"
    );

    // Close-tab landing: enter the fresh tab, then close it; the compacted tab
    // it lands on gets the same audit restore.
    session.send(&["M-2"]);
    let other = wait_until(
        &session,
        "switched to the fresh tab again",
        std::time::Duration::from_secs(15),
        |frame| frame.contains("untitled") && !frame.contains("[plan: 1/3]"),
    );
    assert!(!other.contains("[plan: 1/3]"), "{other}");
    session.send(&["C-w"]);
    session.wait_for("[plan: 1/3]", std::time::Duration::from_secs(20));
    let landed = session.capture();
    assert!(landed.contains("✓ Inspect the repository"), "{landed}");
    assert!(landed.contains("• Change the file"), "{landed}");
    assert_eq!(
        std::fs::read_to_string(&log_path).expect("read log after close landing"),
        before_switch,
        "the close-tab landing appends no record either"
    );

    // Still planning on the next turn: the mutating call is refused.
    session.paste_text("write the file now");
    session.send(&["Enter"]);
    session.wait_for(
        "write plan-write-after-switch.txt",
        std::time::Duration::from_secs(60),
    );
    let mut refusal = String::new();
    for _ in 0..30 {
        refusal = std::fs::read_to_string(&log_path).unwrap_or_default();
        if refusal.contains("plan mode is on") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(
        refusal.contains("plan mode is on"),
        "the post-switch turn is still read-only: {refusal:?}"
    );
    assert!(
        !sandbox
            .project()
            .join("plan-write-after-switch.txt")
            .exists(),
        "nothing ran: the mutating call never wrote"
    );

    // The planning turn offers the execute-choice; choose stay, then quit.
    session.wait_for("Plan ready. What next?", std::time::Duration::from_secs(20));
    session.send(&["Escape"]);
    session.wait_for(
        "plan mode: staying read-only; nothing was executed",
        std::time::Duration::from_secs(15),
    );
    session.send(&["/exit", "Enter"]);
    wait_for_pane_end(&session, std::time::Duration::from_secs(15));
}
