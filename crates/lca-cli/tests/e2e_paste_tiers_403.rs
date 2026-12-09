//! Gh #403 gap 3, in a real pane: a paste is classified into three tiers, and
//! the classification runs on the **paste sequence** the terminal sends, not on a
//! synthetic key.
//!
//! The unit rows live beside the rule (`crates/lca-tui/src/widgets/editor_seams_tests.rs`
//! for the text tiers, `crates/lca-ui/src/run_copy_notice_tests.rs` for the
//! clipboard routes). These are the end-to-end halves: `Tmux::paste_text` is a
//! genuine bracketed paste (`ESC[200~…ESC[201~` through tmux's own buffer), so a
//! tier that only worked for typed keys would fail here.
//!
//! pi's thresholds (`packages/tui/src/components/editor.ts:1276-1301` @ `c63b40f4a`):
//! **more than 10 lines, or more than 1000 characters** becomes a
//! `[paste #N …]` chip; anything smaller is text. The boundary is exercised by
//! the unit rows; these rows exercise what a user sees.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

/// Start a pane with a mock provider, wait for the interface, and return it.
///
/// The runtime comes in from the caller and stays alive there: the mock's listener
/// lives on it, so a helper that built and dropped one would shut the server down
/// before the pane's first request (measured: `tcp connect error (retries
/// exhausted after 3)`).
#[cfg(unix)]
fn pane(runtime: &tokio::runtime::Runtime, tag: &str) -> (Sandbox, Tmux, common::Mock) {
    let mock = runtime.block_on(common::start_mock(vec![common::Reply::Sse(
        common::sse_text("ack"),
    )]));
    let sandbox = common::sandbox(tag);
    let session = Tmux::new(tag);
    session.spawn(&sandbox, Some(&mock), true, &[], &["--yolo"]);
    session.wait_for("[session in", std::time::Duration::from_secs(30));
    // No `wait_for_input_ready` here: it types a probe string and backspaces it, and
    // the residue races the paste this row is about. Waiting for a painted frame is
    // the readiness the paste needs.
    session.wait_until_painted(std::time::Duration::from_secs(20));
    (sandbox, session, mock)
}

// Verifies: gh #403 gap 3 tier 1 - a **short** paste is text: it lands in the
// composer as typed characters and a submit sends it. This is the anti-regression
// row for the whole slice: a classifier that chipped everything would still pass
// the two rows below.
#[cfg(unix)]
#[test]
fn a_short_paste_lands_as_text_in_a_real_pane() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal rows are Unix-only)");
        return;
    }
    let runtime = common::rt();
    let (_sandbox, session, mock) = pane(&runtime, "paste-tier-short");
    session.paste_text("short-paste-probe");
    let frame = session.wait_settled_for("short-paste-probe", std::time::Duration::from_secs(20));
    assert!(
        !frame.contains("[paste #"),
        "a short paste is not chipped:\n{frame}"
    );
    session.send(&["Enter"]);
    let after = session.wait_settled_for("ack", std::time::Duration::from_secs(45));
    assert!(
        after.contains("short-paste-probe"),
        "the submitted line is in the transcript:\n{after}"
    );
    // And the request the model got carried it: the buffer's text is what a submit
    // sends, so the proof is the wire, not the pane.
    let bodies = mock.bodies();
    assert!(
        bodies.iter().any(|body| body.contains("short-paste-probe")),
        "the pasted text reached the provider request: {bodies:?}"
    );
}

// Verifies: gh #403 gap 3 tier 2 - a **modest multi-line** paste keeps its lines
// and is not chipped: pi's shape for this tier is plain text, so each line is in
// the composer on its own row.
#[cfg(unix)]
#[test]
fn a_multi_line_paste_keeps_its_lines_in_a_real_pane() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal rows are Unix-only)");
        return;
    }
    let runtime = common::rt();
    let (_sandbox, session, mock) = pane(&runtime, "paste-tier-multi");
    session.paste_text("alpha-one\nbeta-two\ngamma-three\ndelta-four");
    let frame = session.wait_settled_for("delta-four", std::time::Duration::from_secs(20));
    for line in ["alpha-one", "beta-two", "gamma-three", "delta-four"] {
        assert!(
            frame.contains(line),
            "line `{line}` is in the composer:\n{frame}"
        );
    }
    assert!(
        !frame.contains("[paste #"),
        "four lines are modest, so no chip:\n{frame}"
    );
    // And a submit sends all four: the provider request carries every line.
    session.send(&["Enter"]);
    let after = session.wait_settled_for("ack", std::time::Duration::from_secs(45));
    assert!(
        after.contains("alpha-one") && after.contains("delta-four"),
        "the whole paste was submitted:\n{after}"
    );
    let bodies = mock.bodies();
    assert!(
        bodies.iter().any(|body| body.contains("alpha-one")
            && body.contains("gamma-three")
            && body.contains("delta-four")),
        "every line reached the provider request: {bodies:?}"
    );
}

// Verifies: gh #403 gap 3 tier 3 - a **huge** paste does not enter the editor
// buffer. The composer shows pi's marker, no line of the payload is on screen,
// and a submit expands it: the model receives the payload, the buffer never held
// it.
#[cfg(unix)]
#[test]
fn a_huge_paste_becomes_a_chip_and_expands_on_submit() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal rows are Unix-only)");
        return;
    }
    let runtime = common::rt();
    let (_sandbox, session, mock) = pane(&runtime, "paste-tier-huge");
    let payload = (1..=12)
        .map(|n| format!("payload-line-{n:02}"))
        .collect::<Vec<_>>()
        .join("\n");
    session.paste_text(&payload);
    let frame = session.wait_settled_for("[paste #1", std::time::Duration::from_secs(20));
    assert!(
        frame.contains("+12 lines]"),
        "the marker names the line count:\n{frame}"
    );
    assert!(
        !frame.contains("payload-line-01"),
        "no line of the payload is in the buffer - the chip is:\n{frame}"
    );
    session.send(&["Enter"]);
    // Expanded on submit: pi's marker is a display for the buffer, and the model
    // sees the bytes. The user band is where the submitted message is replayed.
    let after = session.wait_settled_for("payload-line-12", std::time::Duration::from_secs(45));
    assert!(
        after.contains("payload-line-01") && after.contains("payload-line-12"),
        "the submit carried the whole payload:\n{after}"
    );
    // The bytes on the wire, not just the chip's expansion on screen: the model
    // received every line the chip stood for.
    let bodies = mock.bodies();
    assert!(
        bodies
            .iter()
            .any(|body| body.contains("payload-line-01") && body.contains("payload-line-12")),
        "the expanded payload reached the provider request: {bodies:?}"
    );
}

// Verifies: gh #403 gap 3, the image tier - a pasted image goes to the
// **attachment** path the rest of the tree already has (`/paste` stages it under
// the session's attachments and the transcript shows the placeholder), never into
// the editor as bytes. A real clipboard cannot be driven in a pane (no display
// owner in CI), so the row asserts the *route* the paste key uses: the staging
// seam is `UiHooks::read_clipboard`'s image sibling and the existing gh #126
// rows own the staging itself.
///
/// Named here so the tier list in this file is complete; the behaviour rows are
/// `crates/lca-cli/src/tui/attach.rs`'s (`/paste` stages an image under the
/// session, gh #625's `ensure_materialized` first) and `e2e_626_*` for the HTTP
/// round trip.
#[cfg(unix)]
#[test]
fn the_image_tier_uses_the_attachment_path_not_the_editor() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal rows are Unix-only)");
        return;
    }
    let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/tui/attach.rs"))
        .expect("attach.rs is readable");
    // The image tier stages through the session's attachment store...
    assert!(
        source.contains("store_image_bytes") && source.contains("StagedAttachment"),
        "an image is staged as an attachment, not inserted as text"
    );
    // ...and the *image arm itself* stages and returns `AttachImage`: no branch of it
    // inserts the bytes as editor text. The assertion has to start at the image, not
    // at the `let Some(image)` that selects it - the arm above that `let` is the text
    // tier (the fallback when the clipboard holds no image), and that is where an
    // `InsertText` legitimately lives.
    let arm_start = source
        .find("let png = match lca_tools::clipboard_png")
        .expect("the image arm exists, after the image is in hand");
    let arm = &source[arm_start..];
    let end = arm
        .find("CommandEffect::AttachImage")
        .expect("the image arm stages and shows the attachment");
    assert!(
        !arm[..end].contains("InsertText"),
        "the image arm must never insert bytes as editor text"
    );
    assert!(
        arm[..end].contains("StagedAttachment"),
        "it stages the image for the next message"
    );
}
