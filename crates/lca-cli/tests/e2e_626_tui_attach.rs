//! Gh #626: **`--attach` reaches the turn in TUI mode**, in a real pane.
//!
//! The wiring bug: `run.rs` handed the interface `&invocation.file_images` — the
//! images `@path` tokens expanded to — where it meant the run's attachments. With
//! no `@path` in the prompt that list is empty, so every `--attach` image was
//! dropped with no message, in the one mode a user is most likely to attach one.
//!
//! The two lists are distinct types now (`AtFileImages` and `Attachments`), so the
//! old call site does not compile; this row is the behavioural half: the image a
//! user attached is **on the turn's user record** and in the pane.
//!
//! The headless twin lives at `crates/lca-cli/tests/e2e.rs`
//! (`attach_flag_stages_an_image_on_the_user_record`); that path was already
//! wired, which is why the defect survived — only the interface dropped them.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

/// A one-pixel PNG: real enough that the image store's own sniffer accepts it,
/// so nothing in this row depends on a fake magic number being tolerated.
#[cfg(unix)]
const ONE_PIXEL_PNG: &[u8] = &[
    0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, b'I', b'H', b'D', b'R',
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0a, b'I', b'D', b'A', b'T', 0x78, 0x9c, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, b'I', b'E', b'N', b'D', 0xae,
    0x42, 0x60, 0x82,
];

// Verifies: gh #626 - the image `--attach` names is staged onto the **first turn
// the interface submits**, and the pane says it is there. Before the fix the
// session log carried no attachment at all and the pane showed nothing: the
// image was thrown away between the command line and the turn.
#[cfg(unix)]
#[test]
fn an_attached_image_reaches_the_turn_in_tui_mode() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![Reply::Sse(sse_text_with_usage(
        "attached-answer",
        20,
        0,
    ))]));
    let sandbox = sandbox("attach-626");
    sandbox.approve_loopback_net(serde_json::json!({}));
    let png = sandbox.project().join("shot.png");
    std::fs::write(&png, ONE_PIXEL_PNG).expect("write the image");

    let session = Tmux::new("tui-attach");
    // No `-p`: the interface opens, and the first prompt typed there is the turn
    // the attachment rides.
    session.spawn(
        &sandbox,
        Some(&mock),
        true,
        &[],
        &["--attach", png.to_str().expect("utf-8 path")],
    );
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(45),
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(20));
    session.send(&["describe the picture", "Enter"]);
    session.wait_for("attached-answer", std::time::Duration::from_secs(30));
    session.wait_settled_for("done", std::time::Duration::from_secs(20));

    let log = find_session_log(&sandbox.state_dir()).expect("a session log");
    let record = std::fs::read_to_string(&log).expect("read the log");
    assert!(
        record.contains("\"attachments\":[\""),
        "the image's content hash is on the user record: {record}"
    );
    assert!(
        record.contains("[image attachment"),
        "and the model-visible stub rides the message text: {record}"
    );
    // And the provider's own view: the bytes rode the turn, not just the record.
    // `test-model` is not a vision profile, so the wire carries the *stub* (what
    // a text-only model is told) rather than an image part - the same shape the
    // headless row pins, and the reason the assertion is on the text.
    let wire = mock.bodies().join("\n");
    assert!(
        wire.contains("image attachment"),
        "the turn's request carries the attachment stub:\n{wire}"
    );
    // The pane's half of the receipt: the turn ran with the image staged, and
    // nothing warned about a dropped file.
    let pane = session.capture_with_history();
    assert!(
        pane.contains("attached-answer"),
        "the turn answered in the pane:\n{pane}"
    );
    assert!(
        !pane.contains("warning"),
        "nothing was dropped with a warning:\n{pane}"
    );

    session.send(&["/exit", "Enter"]);
    wait_for_session_end(&sandbox.state_dir(), std::time::Duration::from_secs(15));
}
