//! Gh #393 in a real pane: the meta cards fold, stay folded on resume, and open.
//!
//! The frame-level rows live in `crates/lca-ui/src/transcript/meta_card_tests.rs`; this
//! is the receipt that the same shapes reach a terminal. Three claims, all of them from
//! the issue:
//!
//! 1. a **skill** invocation is one line, not its `SKILL.md`;
//! 2. a **compaction** is a folded card live, and the *same* card on resume - #496's
//!    rule that the two views agree on form, now for the folded shape;
//! 3. **Ctrl+O** opens it, and the summary's markdown arrives.
//!
//! The live marker and the replayed record are asserted separately on purpose: the live
//! event (`TurnEvent::CompactionEnded`) carries `{reason, success}` and no summary, so it
//! is a folded card with nothing behind the fold, while the record replay carries the
//! prose. A row that only ran one of them would let the other drift.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

/// The skill this row installs and invokes.
#[cfg(unix)]
const SKILL: &str = "deploy-cloudflare";

/// The summary's first line, and a markdown bullet the fold must not show until asked.
#[cfg(unix)]
const SUMMARY_FIRST: &str = "SUMMARY-FIRST-LINE";
#[cfg(unix)]
const SUMMARY_BULLET: &str = "- a summarised bullet";

/// Install one skill durably, so it survives the resume as well.
#[cfg(unix)]
fn install_skill(sandbox: &Sandbox) {
    let dir = sandbox.home.join(".lca").join("skills").join(SKILL);
    std::fs::create_dir_all(&dir).expect("mkdir skill");
    std::fs::write(
        dir.join("SKILL.md"),
        format!(
            "---\nname: {SKILL}\ndescription: Deploy to Cloudflare Workers\n---\n\n\
             SKILL-BODY-THAT-MUST-NOT-FLOOD-THE-TRANSCRIPT\n"
        ),
    )
    .expect("write skill");
}

/// The id of the session this sandbox wrote, from its own log directory.
#[cfg(unix)]
fn session_id(sandbox: &Sandbox) -> String {
    let log = find_session_log(&sandbox.state_dir()).expect("a session log was written");
    log.parent()
        .and_then(|dir| dir.file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .expect("the session log lives in a directory named by the id")
}

// Verifies: gh #393 gaps 1, 2 and 4 in a real terminal - **a skill is one line, a
// compaction is a folded card live and on resume, and Ctrl+O opens it.**
#[cfg(unix)]
#[test]
fn a_compacted_session_shows_a_folded_card_that_ctrl_o_opens() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal rows are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        // 1: the turn the compaction summarises.
        Reply::Sse(sse_text("first reply")),
        // 2: the summarisation `/compact` runs.
        // The newlines are escaped **into** the frame: `sse_text` interpolates the
        // text into a JSON string, so a raw newline splits the SSE event and the
        // summary arrives empty ("the model returned an empty summary", measured on
        // the first version of this row).
        Reply::Sse(sse_text(&format!(
            "{SUMMARY_FIRST}\\n\\n{SUMMARY_BULLET}\\n"
        ))),
        // 3: the turn the skill invocation starts, after the compaction, so the skill
        // entry is outside the compacted range and the resume still shows it.
        Reply::Sse(sse_text("skill turn reply")),
    ]));
    let sandbox = sandbox("meta-cards-393");
    sandbox.approve_loopback_net(serde_json::json!({}));
    install_skill(&sandbox);

    let session = Tmux::new("meta-cards-393");
    session.spawn(&sandbox, Some(&mock), true, &[], &[]);
    session.wait_for("[session in", std::time::Duration::from_secs(30));
    session.wait_for_input_ready(std::time::Duration::from_secs(15));

    // 1. A turn, so the compaction below has something to replace.
    session.send(&["say a thing", "Enter"]);
    session.wait_for("first reply", std::time::Duration::from_secs(45));

    // 2. The compaction: a folded card live, with the summary behind the fold. This is
    // the manual path, which used to dump the whole summary into the dock (`compacted:
    // …`) - the same wall gh #393 was filed about, one channel over.
    session.send(&["/compact", "Enter"]);
    let live = session.wait_for("[compaction]", std::time::Duration::from_secs(60));
    assert!(
        live.contains("summarised (manual)"),
        "the manual card names the event:\n{live}"
    );
    assert!(
        live.contains("expand"),
        "and offers the key, because this path has the summary:\n{live}"
    );

    // 3. The skill, after the compaction, so its entry is outside the replaced range
    // and the resume still has it to paint.
    //
    // **Wait for the reply, then read the card from that frame.** Waiting for `[skill]`
    // first matched the *completion popup's* provenance tag (gh #386 draws one) before
    // the command was even submitted - the row would have passed on a menu row.
    session.paste_text(&format!("/skill:{SKILL}"));
    session.send(&["Enter"]);
    let pane = session.wait_for("skill turn reply", std::time::Duration::from_secs(45));
    assert!(
        pane.contains("[skill]") && pane.contains(SKILL),
        "the skill card names the skill:\n{pane}"
    );
    assert!(
        !pane.contains("SKILL-BODY-THAT-MUST-NOT-FLOOD-THE-TRANSCRIPT"),
        "and does not dump its instructions into the transcript:\n{pane}"
    );
    assert!(
        !pane.contains("› /skill:"),
        "and it is a card, not the submitted prompt in a user bubble:\n{pane}"
    );

    // 3. Resume: the replayed record carries the prose, so this is the view that can be
    // opened - and it must arrive folded, like #496's rule for the two views.
    session.send(&["/exit", "Enter"]);
    wait_for_session_end(&sandbox.state_dir(), std::time::Duration::from_secs(30));
    let id = session_id(&sandbox);

    let mock = runtime.block_on(start_mock(vec![Reply::Sse(sse_text("unused"))]));
    let resumed = Tmux::new("meta-cards-393-resume");
    resumed.spawn(&sandbox, Some(&mock), true, &[], &["--resume", &id]);
    let folded = resumed.wait_for("[compaction]", std::time::Duration::from_secs(60));
    assert!(
        !folded.contains(SUMMARY_FIRST),
        "a resumed session paints the same folded card:\n{folded}"
    );
    assert!(
        folded.contains("expand"),
        "and offers the key that opens it:\n{folded}"
    );
    // The skill card survives the resume too - it is the same entry, rebuilt from the
    // record's own marker.
    assert!(
        folded.contains("[skill]"),
        "the skill survives the resume as a card, not as a user bubble:\n{folded}"
    );

    // 4. Ctrl+O: the fold opens and the summary's markdown is on screen.
    resumed.send(&["C-o"]);
    let opened = resumed.wait_for(SUMMARY_FIRST, std::time::Duration::from_secs(20));
    assert!(
        opened.contains(SUMMARY_BULLET),
        "the body is the record's markdown, bullet and all:\n{opened}"
    );
}
