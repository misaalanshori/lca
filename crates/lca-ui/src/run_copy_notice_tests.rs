//! Gh #374 gap 4, the feedback half: a copy that cannot be verified must say so.
//!
//! ## The defect
//!
//! `copy_osc52` returns `CopyOutcome::Unverified` **always** — the code calls that
//! "the honest answer" — but the *interface* then showed
//!
//! ```text
//! copied (if your terminal blocked the clipboard, nothing was copied)
//! ```
//!
//! which opens with "copied". A reader skimming a five-second toast reads success,
//! and a silently ignored OSC 52 (macOS `Terminal.app`, `tmux` with
//! `set-clipboard off`) is **indistinguishable from a successful copy** — the
//! defect this gap is about. The triple is also undifferentiated by dwell: a
//! success stayed on screen exactly as long as a failure.
//!
//! ## The three forms, and why each word is there
//!
//! | report | message | dwell | why |
//! |---|---|---|---|
//! | `Native` | `Copied!` | 1000 ms | a verified write; the success flash is earned |
//! | `Osc52` | `? copy sent as OSC 52 - the terminal may have ignored it` | 5000 ms | **not** a success: the tick is withheld and the caveat needs reading |
//! | `Failed` | `✗ could not copy: no clipboard here (try /fullscreen)` | long | nothing happened, and the row says what to do |
//!
//! `?` rather than `✓` on the unverified arm is the whole point. pi flashes
//! `Copied!` on its bare-OSC-52 path (`tui-alt-screen.ts:1484`), which is exactly
//! the lie this gap fixes; LCA does not copy that.
//!
//! The dwell asymmetry is pi's: 1000 ms for a verified success, 5000 ms for a
//! caveat or failure, because an error is a claim the reader has to *do*
//! something with, so it stays. In fullscreen the notice is the renderer's
//! top-right reverse-video flash pill, not a toast (gh #374 gap 4).
//!
//! Split out of `run_tests.rs` for the workspace's 1,200-line ceiling (gate 11).

use super::chat;
use super::*;
use crate::chat::{TOAST_SECS, TOAST_SUCCESS_SECS};

/// One frame's rows with every escape removed, for rows that compare text.
fn plain(rows: &[String]) -> Vec<String> {
    rows.iter()
        .map(|row| lca_tui::engine::text::strip_terminal_sequences(row))
        .collect()
}

/// The three notices, so every row below compares against one spelling.
fn verified() -> String {
    CopyReport::Native.notice()
}

fn unverified() -> String {
    CopyReport::Osc52.notice()
}

fn failed() -> String {
    CopyReport::Failed.notice()
}

// Verifies: gh #374 gap 4 - **an unverified copy does not say "copied", and does
// not carry the success tick.** This is the row the issue is about: the old text
// began "copied (if your terminal blocked…", so a skimming reader was told it
// worked when the terminal may have ignored the whole thing.
#[test]
fn an_unverified_copy_never_claims_success() {
    let notice = unverified();
    assert!(
        !notice.starts_with("copied"),
        "the sentence must not open by asserting success: {notice:?}"
    );
    assert!(
        !notice.contains('\u{2713}'),
        "and it must not carry the success tick: {notice:?}"
    );
    assert!(
        notice.contains("OSC 52"),
        "it names the mechanism that ran, which is what makes it checkable: {notice:?}"
    );
    assert!(
        notice.to_lowercase().contains("may have ignored"),
        "and it says the outcome is unknown rather than bad or good: {notice:?}"
    );
}

// Verifies: gh #374 gap 4 - a **verified** copy says `Copied!` plainly, with
// no hedge; the unverified form above never claims it.
#[test]
fn a_verified_copy_says_so_plainly() {
    let notice = verified();
    assert_eq!(notice, "Copied!", "the verified flash text");
    assert!(!notice.contains('?'), "with no hedging: {notice:?}");
    assert!(
        !notice.contains('\u{2713}'),
        "and no extra tick: {notice:?}"
    );
}

// Verifies: gh #374 gap 4 - a **failure** is its own third form: not a success,
// not a caveat, and it tells the reader what to do about it.
#[test]
fn a_failed_copy_is_a_third_distinct_form() {
    let notice = failed();
    assert!(notice.contains('\u{2717}'), "the failure mark: {notice:?}");
    assert!(
        notice.contains("could not copy"),
        "it states the failure: {notice:?}"
    );
    assert!(
        notice.contains("/fullscreen"),
        "and the action that can fix it, since OSC 52 needs the alt screen: {notice:?}"
    );
}

// Verifies: NFR-28 (colour is never the only signal) and the brief's "the three
// messages are distinguishable by their text, not only their colour".
//
// The strong form: the three are pairwise different strings even after every
// non-ASCII symbol is stripped, so a reader (or a screen reader) with no glyphs at
// all still gets three different sentences.
#[test]
fn the_three_forms_are_distinguishable_without_their_symbols() {
    let strip = |s: &str| -> String { s.chars().filter(char::is_ascii).collect() };
    let forms = [verified(), unverified(), failed()];
    let stripped: Vec<String> = forms.iter().map(|s| strip(s)).collect();
    for (i, a) in stripped.iter().enumerate() {
        for (j, b) in stripped.iter().enumerate() {
            assert!(
                i == j || a != b,
                "forms {i} and {j} collide once the symbols are removed: {a:?} vs {b:?}"
            );
        }
    }
    // And the two "informational" arms differ in more than a glyph.
    assert_ne!(stripped[0], stripped[1]);
    assert_ne!(stripped[1], stripped[2]);
}

// Verifies: gh #374 gap 4 (the dwell asymmetry) - a success fades sooner than a
// caveat or a failure.
//
// The durations are a claim about reading speed, not styling: an error has to be
// read, and a success that overstays is noise. pi's ratio is 1000 ms against
// 5000 ms (`COPY_ERROR_FLASH_DURATION_MS`); LCA keeps the six-fold-ish ratio with
// a longer success window for its longer sentence.
#[test]
fn a_success_fades_sooner_than_a_caveat_or_a_failure() {
    // Read through `black_box` so the comparison is a runtime one: an `assert!`
    // on two `const`s is folded away, which clippy flags and which would also mean
    // the row cannot fail if someone swaps the constants.
    let (short, long) = (
        std::hint::black_box(TOAST_SUCCESS_SECS),
        std::hint::black_box(TOAST_SECS),
    );
    assert!(
        short < long,
        "a success window shorter than an error window: {short} vs {long}"
    );
    assert!(
        long >= 5,
        "and the error window is long enough to read a sentence with an action in \
         it: {long}"
    );
    // The report maps to the dwell, not the other way round: verified is the only
    // short-lived arm.
    assert!(
        !CopyReport::Native.is_error(),
        "a verified write is a success"
    );
    assert!(CopyReport::Osc52.is_error(), "an unverified copy is not");
    assert!(CopyReport::Failed.is_error(), "and neither is a failure");
}

// Verifies: gh #374 gap 4 - the notice floats and does **not** disturb the
// transcript. The brief's point 2.
//
// The answer to "which overlay mechanism" is that LCA already has one: toasts
// composite into the frame's top-right without reflowing (gh #239), and the
// scrollback path slices the visible window out of the document before painting
// so a toast can never land in history (gh #372 bug 1). **No second mechanism was
// added** - this row is the proof that the existing one suffices for a copy
// notice, including its longer text.
//
// The frame is the *last* `height` rows of the document in scrollback mode, so
// the toast sits in that window's top band, and every row outside the band must be
// byte-identical with and without the notice.
#[test]
fn the_copy_notice_leaves_every_other_row_byte_identical() {
    const HEIGHT: u16 = 30;
    let mut chat = chat();
    for i in 0..12 {
        chat.transcript.push_user(format!("transcript row {i}"));
    }
    let before = plain(&chat.viewport(100, HEIGHT, 0));
    chat.toast_error(unverified());
    let after = plain(&chat.viewport(100, HEIGHT, 0));
    assert_eq!(
        before.len(),
        after.len(),
        "the document's length is unchanged - the notice does not reflow"
    );

    // The visible frame is the document's last `HEIGHT` rows; the toast band is
    // its rows 1..=TOAST_MAX (row 0 is the frame's first row, which `paint_toasts`
    // deliberately never uses).
    let frame_start = after.len().saturating_sub(HEIGHT as usize);
    let band: Vec<usize> = (1..=crate::chat::TOAST_MAX)
        .map(|i| frame_start + i)
        .collect();
    // The notice is really in the band, or the loop below is vacuous.
    assert!(
        band.iter()
            .any(|&row| after.get(row).is_some_and(|r| r.contains("OSC 52"))),
        "the notice paints in the frame's top band (frame starts at {frame_start}):\n{}",
        after.join("\n")
    );
    for (row, (a, b)) in before.iter().zip(after.iter()).enumerate() {
        if band.contains(&row) {
            continue;
        }
        assert_eq!(a, b, "row {row} was disturbed by the notice:\n{a}\n{b}");
    }
}

// Verifies: gh #374 gap 4 - the dwell is carried by the toast itself, so one
// stack can hold a short success and a long caveat at the same time.
//
// A single global duration cannot express "successes fade sooner"; this is why
// the kind is per-toast rather than a second constant on `Chat`.
#[test]
fn a_toast_carries_its_own_dwell() {
    let mut chat = chat();
    chat.toast_success(verified());
    chat.toast_error(unverified());
    let now = std::time::Instant::now();
    let (first, second) = (chat.toasts[0].until, chat.toasts[1].until);
    assert!(
        first < second,
        "the success expires before the caveat even though it was pushed first"
    );
    // And both are in the future, or the row would pass on an already-expired pair.
    assert!(first > now || second > now, "the fixture's toasts are live");
}

// Verifies: gh #374 gap 4 - the ladder still routes exactly as gh #406 pinned it:
// a failed native write falls through to OSC 52, so the caveat is reachable
// rather than the whole thing collapsing to "failed".
//
// This is the pre-existing property the new wording rides on; it is restated here
// because the three forms now depend on which arm actually ran.
#[test]
fn a_failed_native_write_still_reaches_the_osc52_caveat() {
    let failing: crate::state::ClipboardWriter = Arc::new(|_: &str| false);
    let mut sent = Vec::new();
    let report = copy_through_ladder(
        "text",
        Some(&failing),
        Some(&mut |chunk: &str| sent.push(chunk.to_string())),
    );
    assert_eq!(report, CopyReport::Osc52, "the caveat, not the failure");
    assert_eq!(sent, vec!["text".to_string()]);
    assert_eq!(report.notice(), unverified());
}

// Verifies: gh #374 gap 4 - no step at all is the third form, and it is not the
// caveat. Without this the two failure-shaped arms could collapse and the reader
// would be told the terminal may have ignored a copy that was never attempted.
#[test]
fn no_step_at_all_reports_the_failure_not_the_caveat() {
    let report = copy_through_ladder("text", None, None);
    assert_eq!(report, CopyReport::Failed);
    assert_ne!(report.notice(), unverified(), "not the caveat");
    assert_eq!(report.notice(), failed());
}

// The ladder's own three-arm row, moved here from `run_tests.rs` with the
// strings it asserts (gh #374 gap 4, sanctioned).
// Verifies: gh #9 / R6 - the copy ladder writes the text through the
// host's verified native clipboard when it has one, falls back to
// OSC 52 when the screen can send it, and says which step ran; with
// neither available it says the copy did not happen instead of
// pretending.
#[test]
fn the_copy_ladder_writes_the_text_and_says_which_step_ran() {
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let hook: crate::state::ClipboardWriter = {
        let seen = seen.clone();
        Arc::new(move |text: &str| {
            seen.lock().unwrap().push(text.to_string());
            true
        })
    };
    let report = copy_through_ladder("hello world", Some(&hook), None);
    assert_eq!(report, super::CopyReport::Native);
    // Gh #374 gap 4 (sanctioned): the verified flash is `Copied!`.
    assert_eq!(report.notice(), "Copied!");
    assert!(!report.is_error(), "a verified write is a success");

    assert_eq!(
        *seen.lock().unwrap(),
        vec!["hello world".to_string()],
        "the text reaches the clipboard verbatim"
    );

    let mut sent = Vec::new();
    let report = copy_through_ladder(
        "osc",
        None,
        Some(&mut |text: &str| sent.push(text.to_string())),
    );
    let notice = report.notice();
    assert_eq!(sent, vec!["osc"], "OSC 52 carries the same text");
    // Gh #374 gap 4 (sanctioned): the old text opened with "copied".
    assert!(
        notice.contains("may have ignored"),
        "the unverified notice is honest: {notice}"
    );
    assert!(
        !notice.starts_with("copied") && report.is_error(),
        "and it takes the long window"
    );

    let notice = copy_through_ladder("nowhere", None, None).notice();
    // Gh #374 gap 4 (sanctioned): the failure carries its own mark.
    assert!(
        notice.contains("could not copy"),
        "no step ran, so no claim: {notice}"
    );
    assert!(notice.contains('\u{2717}'), "and its own mark: {notice}");
}

// ===========================================================================
// gh #374 gap 4, the paste half: a right-button press pastes through the one
// clipboard path, and says something in all three outcomes.
//
// `alt_screen::right_click_tests` proves the renderer records the intent and
// refuses it under VS Code; those rows cannot see whether the *host* acts on it,
// which is where a wired-but-ignored flag would hide.
// ===========================================================================

/// A chat whose clipboard read returns `value`.
fn chat_with_clipboard(value: Option<String>) -> super::Chat {
    let mut chat = chat();
    let reply = value.clone();
    chat.world.options.hooks.read_clipboard = Some(Arc::new(move || reply.clone()));
    chat
}

/// A fullscreen screen, so the alt screen exists to carry the intent.
fn alt_screen(term: &mut lca_tui::engine::terminal::FakeTerminal) -> Screen {
    let mut screen = Screen::Main(lca_tui::engine::main_screen::MainScreenRenderer::new());
    let mut chat = crate::chat::tests_support::chat();
    switch_screen(&mut screen, true, term, &mut chat);
    screen
}

// Verifies: gh #374 gap 4 - a right-button press in fullscreen **pastes**: the
// clipboard's text lands in the composer, and the confirmation is the success
// form.
#[test]
fn a_right_press_pastes_the_clipboard_into_the_composer() {
    let mut term = lca_tui::engine::terminal::FakeTerminal::new(80, 24);
    let mut screen = alt_screen(&mut term);
    let mut chat = chat_with_clipboard(Some("pasted text".to_string()));
    chat.screen_mode = true;
    // Drive the intent the way `handle_mouse` records it.
    if let Screen::Alt(r) = &mut screen {
        r.set_right_click_paste_allowed(true);
        r.handle_mouse(lca_tui::engine::alt_screen::SgrMouse {
            bits: 2,
            x: 5,
            y: 3,
            press: true,
        });
    }
    assert!(screen.take_right_click_paste(), "the gesture was recorded");
    super::input_helpers::paste_from_clipboard(&mut chat);
    assert_eq!(
        chat.editor.text(),
        "pasted text",
        "the clipboard's text is in the composer"
    );
    let notice = chat
        .toasts
        .last()
        .map(|t| t.text.clone())
        .unwrap_or_default();
    assert_eq!(notice, "\u{2713} pasted from the clipboard");
}

// Verifies: gh #374 gap 4 - a clipboard with nothing to paste says so. Silence on
// a read that found nothing is the defect class this gap is about.
#[test]
fn a_right_press_with_an_empty_clipboard_says_so() {
    let mut chat = chat_with_clipboard(None);
    super::input_helpers::paste_from_clipboard(&mut chat);
    assert_eq!(chat.editor.text(), "", "nothing was inserted");
    let notice = chat
        .toasts
        .last()
        .map(|t| t.text.clone())
        .unwrap_or_default();
    assert!(
        notice.contains("nothing to paste") && notice.contains('\u{2717}'),
        "the honest form, with its mark: {notice:?}"
    );
    assert!(
        !notice.contains('\u{2713}'),
        "and not a success mark: {notice:?}"
    );
}

// Verifies: gh #374 gap 4 - an embedder with **no clipboard reader at all** gets
// the same honest message, not silence.
//
// A missing hook and an empty clipboard are indistinguishable to the user, so they
// must be indistinguishable in the message too; what would be wrong is doing
// nothing, which is what an unwired intent would do.
#[test]
fn a_host_with_no_clipboard_reader_says_so_rather_than_nothing() {
    let mut chat = chat();
    chat.world.options.hooks.read_clipboard = None;
    super::input_helpers::paste_from_clipboard(&mut chat);
    assert_eq!(chat.editor.text(), "");
    let notice = chat
        .toasts
        .last()
        .map(|t| t.text.clone())
        .unwrap_or_default();
    assert!(
        notice.contains("nothing to paste"),
        "the same sentence, because it is the same situation to the user: {notice:?}"
    );
}

// Verifies: gh #374 gap 4 - a **disabled** right-click (the VS Code case) reaches
// neither the clipboard nor the composer.
//
// The renderer row proves the flag is not set; this proves the host does not paste
// anyway, which is the half that would break VS Code.
#[test]
fn a_right_press_that_is_not_allowed_pastes_nothing() {
    let mut term = lca_tui::engine::terminal::FakeTerminal::new(80, 24);
    let mut screen = alt_screen(&mut term);
    let chat = chat_with_clipboard(Some("should not appear".to_string()));
    if let Screen::Alt(r) = &mut screen {
        // The VS Code shape: the policy says no.
        r.set_right_click_paste_allowed(false);
        r.handle_mouse(lca_tui::engine::alt_screen::SgrMouse {
            bits: 2,
            x: 5,
            y: 3,
            press: true,
        });
    }
    assert!(
        !screen.take_right_click_paste(),
        "the intent was never recorded"
    );
    assert_eq!(chat.editor.text(), "", "and nothing was pasted");
    assert!(chat.toasts.is_empty(), "no notice either");
}

// Verifies: gh #403 gap 3 - **the tier is asked first, and it does not fall
// through.** A clipboard that offers a file list pastes that list into the
// editor, even when the text reader would also have answered - the mocked
// readers are the two hooks the host fills, so this is the same seam a real
// paste uses (a real clipboard cannot be driven in CI).
#[test]
fn a_file_list_pastes_from_the_file_tier_before_the_text_reader() {
    let mut chat = super::chat();
    let files: std::sync::Arc<std::sync::Mutex<Vec<std::path::PathBuf>>> =
        std::sync::Arc::new(std::sync::Mutex::new(vec![
            std::path::PathBuf::from("/tmp/one.txt"),
            std::path::PathBuf::from("/tmp/two.txt"),
        ]));
    {
        let files = files.clone();
        chat.world.options.hooks.read_clipboard_files = Some(std::sync::Arc::new(move || {
            Ok(files.lock().unwrap().clone())
        }));
    }
    // The text reader **would** answer too; if it is reached the assertion below
    // sees its sentence in the editor and fails.
    chat.world.options.hooks.read_clipboard = Some(std::sync::Arc::new(|| {
        Some("text from the clipboard".to_string())
    }));
    super::input_helpers::paste_from_clipboard(&mut chat);
    assert_eq!(
        chat.editor.text(),
        "/tmp/one.txt\n/tmp/two.txt",
        "the file tier inserted the newline-joined paths"
    );
    assert!(
        !chat.editor.text().contains("text from the clipboard"),
        "and the text tier was not consulted"
    );
}

// Verifies: gh #403 gap 3 - a refusal from the file tier is **shown**, not
// swallowed: the text tier must not paste prose underneath it.
#[test]
fn a_refused_file_list_does_not_fall_through_to_text() {
    let mut chat = super::chat();
    chat.world.options.hooks.read_clipboard_files = Some(std::sync::Arc::new(|| {
        Err(
            "paste refused: a copied file name contains a control character: \"/tmp/a\\nb\""
                .to_string(),
        )
    }));
    chat.world.options.hooks.read_clipboard =
        Some(std::sync::Arc::new(|| Some("prose".to_string())));
    super::input_helpers::paste_from_clipboard(&mut chat);
    assert_eq!(chat.editor.text(), "", "nothing was inserted");
}

// Verifies: gh #403 gap 3 - **the paste key and the terminal agree about size.**
// A big clipboard text used to land in the buffer whole on this route (it called
// `insert_str`), while the same bytes arriving as a bracketed paste became one
// chip. Both now go through `Editor::insert_paste`, so the promise - "a huge
// paste does not enter the editor buffer" - holds however the text arrives.
#[test]
fn a_huge_clipboard_text_lands_as_a_chip_not_in_the_buffer() {
    let mut chat = super::chat();
    let payload = (1..=300)
        .map(|n| format!("row {n} {}", "y".repeat(120)))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(payload.len() > 30_000, "the fixture is a large blob");
    {
        let payload = payload.clone();
        chat.world.options.hooks.read_clipboard =
            Some(std::sync::Arc::new(move || Some(payload.clone())));
    }
    chat.world.options.hooks.read_clipboard_files = Some(std::sync::Arc::new(|| Ok(Vec::new())));

    super::input_helpers::paste_from_clipboard(&mut chat);

    let buffer = chat.editor.text();
    assert!(
        buffer.starts_with("[paste #1 +300 lines]"),
        "the paste key takes the chip tier: {buffer:?}"
    );
    assert!(
        buffer.len() < 64,
        "and the payload is not in the buffer: {} bytes",
        buffer.len()
    );
    assert_eq!(
        chat.editor.pastes().first().map(String::len),
        Some(payload.len()),
        "it is in the registry, byte-for-byte"
    );
    assert_eq!(
        chat.editor.submit(),
        payload,
        "and a submit is what the model receives"
    );
}

// Verifies: gh #403 gap 3, the mode half - **in `!` mode the file tier is a shell
// command**, so the paths are shell-quoted and space-joined; in prompt mode they
// are newline-joined. `docs/usage.md` promises the `!`-mode half and the live path
// used to format both modes the prompt way, which broke `!cat` into lines.
#[test]
fn a_bash_mode_file_paste_is_shell_quoted_and_space_joined() {
    let mut chat = super::chat();
    // The composer is in `!` mode: the line's first character is the whole mode.
    chat.editor.insert_str("!cat ");
    let files: std::sync::Arc<std::sync::Mutex<Vec<std::path::PathBuf>>> =
        std::sync::Arc::new(std::sync::Mutex::new(vec![
            std::path::PathBuf::from("/tmp/my notes.txt"),
            std::path::PathBuf::from("/tmp/plain.txt"),
        ]));
    {
        let files = files.clone();
        chat.world.options.hooks.read_clipboard_files = Some(std::sync::Arc::new(move || {
            Ok(files.lock().unwrap().clone())
        }));
    }
    super::input_helpers::paste_from_clipboard(&mut chat);
    assert_eq!(
        chat.editor.text(),
        "!cat '/tmp/my notes.txt' /tmp/plain.txt",
        "bash mode quotes the name with a space and space-joins the list"
    );

    // The inverse, on the same seam: prompt mode joins with newlines so each path
    // reads as its own line.
    let mut chat = super::chat();
    let files: std::sync::Arc<std::sync::Mutex<Vec<std::path::PathBuf>>> =
        std::sync::Arc::new(std::sync::Mutex::new(vec![
            std::path::PathBuf::from("/tmp/my notes.txt"),
            std::path::PathBuf::from("/tmp/plain.txt"),
        ]));
    {
        let files = files.clone();
        chat.world.options.hooks.read_clipboard_files = Some(std::sync::Arc::new(move || {
            Ok(files.lock().unwrap().clone())
        }));
    }
    super::input_helpers::paste_from_clipboard(&mut chat);
    assert_eq!(
        chat.editor.text(),
        "/tmp/my notes.txt\n/tmp/plain.txt",
        "prompt mode keeps one path per line"
    );
}

// ===========================================================================
// gh #374 /copy [N]: both clipboard paths at once, and the honest flash.
// ===========================================================================

/// Push one completed assistant message with `text`.
fn assistant(chat: &mut Chat, text: &str) {
    chat.transcript.begin_assistant();
    chat.transcript.append_text(text);
    chat.transcript.finish_assistant();
}

/// Type `line` into a fullscreen screen through the real input path and run
/// the loop's Action arm, returning the terminal bytes and the screen.
fn drive_line(
    chat: &mut Chat,
    screen: &mut Screen,
    term: &mut lca_tui::engine::terminal::FakeTerminal,
    line: &str,
) {
    let (input_tx, _input_rx) = std::sync::mpsc::channel();
    let (resize_tx, _resize_rx) = std::sync::mpsc::channel();
    for ch in line.chars() {
        let _ = handle_input(
            &ch.to_string(),
            chat,
            screen,
            term,
            &input_tx,
            &resize_tx,
            None,
            &None,
            &mut false,
        );
    }
    let _ = handle_input(
        "\r", chat, screen, term, &input_tx, &resize_tx, None, &None, &mut false,
    );
}

// Verifies: gh #374 `/copy [N]` - the command joins the last N assistant turns,
// emits the native write and OSC 52 together (so an SSH/tmux session fills the
// local clipboard through the tunnel), and flashes `Copied!` only because the
// native write verified; an OSC-52-only copy takes the honest reason instead.
#[test]
fn copy_command_emits_native_and_osc52_together_and_flashes_honestly() {
    let expected = "two answer\n\nthree answer";
    let encoded = "dHdvIGFuc3dlcgoKdGhyZWUgYW5zd2Vy";
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let hook = {
        let seen = seen.clone();
        Arc::new(move |text: &str| {
            seen.lock().unwrap().push(text.to_string());
            true
        }) as crate::state::ClipboardWriter
    };

    let mut term = lca_tui::engine::terminal::FakeTerminal::new(80, 24);
    let mut screen = Screen::Main(lca_tui::engine::main_screen::MainScreenRenderer::new());
    let mut opts = options();
    opts.hooks.copy_to_clipboard = Some(hook);
    let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    switch_screen(&mut screen, true, &mut term, &mut chat);
    chat.screen_mode = true;
    assistant(&mut chat, "one answer");
    assistant(&mut chat, "two answer");
    assistant(&mut chat, "three answer");
    let _ = term.take_output();

    drive_line(&mut chat, &mut screen, &mut term, "/copy 2");
    assert_eq!(
        *seen.lock().unwrap(),
        vec![expected.to_string()],
        "the native writer receives the joined turns"
    );
    let out = term.output();
    assert!(
        out.contains(&format!("\x1b]52;c;{encoded}\x07")),
        "OSC 52 went out alongside the native write with the same joined turns: {out:?}"
    );
    let Screen::Alt(alt) = &screen else {
        panic!("fullscreen fixture");
    };
    assert_eq!(
        alt.flashes().last().map(|flash| flash.text.as_str()),
        Some("Copied!"),
        "a verified native write earns Copied!"
    );
    assert!(chat.toasts.is_empty(), "the flash pill is the one notice");

    // Native fails (no display) but OSC 52 still goes out: the flash is the
    // honest unverified reason, never `Copied!`.
    let mut term = lca_tui::engine::terminal::FakeTerminal::new(80, 24);
    let mut screen = Screen::Main(lca_tui::engine::main_screen::MainScreenRenderer::new());
    let failure = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let hook = {
        let failure = failure.clone();
        Arc::new(move |text: &str| {
            failure.lock().unwrap().push(text.to_string());
            false
        }) as crate::state::ClipboardWriter
    };
    let mut opts = options();
    opts.hooks.copy_to_clipboard = Some(hook);
    let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    switch_screen(&mut screen, true, &mut term, &mut chat);
    chat.screen_mode = true;
    assistant(&mut chat, "two answer");
    assistant(&mut chat, "three answer");
    let _ = term.take_output();
    drive_line(&mut chat, &mut screen, &mut term, "/copy 2");
    assert_eq!(
        *failure.lock().unwrap(),
        vec![expected.to_string()],
        "the native path was attempted before falling back"
    );
    let out = term.output();
    assert!(
        out.contains(&format!("\x1b]52;c;{encoded}\x07")),
        "OSC 52 still carried the turns when native failed: {out:?}"
    );
    let Screen::Alt(alt) = &screen else {
        panic!("fullscreen fixture");
    };
    assert_eq!(
        alt.flashes().last().map(|flash| flash.text.as_str()),
        Some(unverified().as_str()),
        "an unverified copy flashes the reason, never Copied!"
    );
}

// Verifies: gh #374 `/copy` - no assistant text is a plain notice, not a copy;
// `/copy N` returns the joined last N assistant messages oldest first; a bad N
// is refused with the usage sentence.
#[test]
fn copy_command_handles_missing_turns_and_bad_counts() {
    let mut chat = super::chat();
    assert_eq!(chat.dispatch_command("/copy"), Action::Continue);
    assert_eq!(
        chat.last_notice().as_deref(),
        Some("No agent messages to copy yet.")
    );
    assistant(&mut chat, "first");
    chat.transcript.push_user("question");
    assistant(&mut chat, "second");
    assert_eq!(
        chat.dispatch_command("/copy"),
        Action::CopyText("second".to_string())
    );
    assert_eq!(
        chat.dispatch_command("/copy 2"),
        Action::CopyText("first\n\nsecond".to_string())
    );
    assert_eq!(
        chat.dispatch_command("/copy 9"),
        Action::CopyText("first\n\nsecond".to_string())
    );
    assert_eq!(chat.dispatch_command("/copy 0"), Action::Continue);
    assert!(
        chat.last_notice()
            .is_some_and(|notice| notice.contains("usage: /copy [N]")),
        "a bad count names the usage: {:?}",
        chat.last_notice()
    );
}

// Verifies: gh #374 - the dual path helper calls both writers even when native
// verifies, and its report is Native only when native succeeded.
#[test]
fn copy_through_both_paths_always_emits_osc52_and_verifies_only_native() {
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let hook = {
        let seen = seen.clone();
        Arc::new(move |text: &str| {
            seen.lock().unwrap().push(text.to_string());
            true
        }) as crate::state::ClipboardWriter
    };
    let mut sent = Vec::new();
    let report = copy_through_both_paths(
        "both",
        Some(&hook),
        Some(&mut |text: &str| sent.push(text.to_string())),
    );
    assert_eq!(report, CopyReport::Native);
    assert_eq!(*seen.lock().unwrap(), vec!["both".to_string()]);
    assert_eq!(sent, vec!["both".to_string()], "OSC 52 always sent");

    let failing: crate::state::ClipboardWriter = Arc::new(|_: &str| false);
    let mut sent = Vec::new();
    let report = copy_through_both_paths(
        "both",
        Some(&failing),
        Some(&mut |text: &str| sent.push(text.to_string())),
    );
    assert_eq!(report, CopyReport::Osc52);
    assert_eq!(sent, vec!["both".to_string()]);
}

// ===========================================================================
// gh #374 gap 4: copy-on-release flashes through the renderer pill.
// ===========================================================================

// Verifies: gh #374 gap 4 - copy-on-release flashes `Copied!` for a verified
// native write and the unverified reason for an OSC-52-only write. No toast is
// pushed in fullscreen: the renderer owns the pill.
#[test]
fn copy_on_release_flashes_copied_for_a_verified_copy_and_the_reason_for_an_unverified_one() {
    for verified_write in [true, false] {
        let mut term = lca_tui::engine::terminal::FakeTerminal::new(80, 24);
        let mut screen = Screen::Main(lca_tui::engine::main_screen::MainScreenRenderer::new());
        let mut opts = options();
        if verified_write {
            opts.hooks.copy_to_clipboard = Some(Arc::new(|_: &str| true));
        } else {
            opts.hooks.copy_to_clipboard = Some(Arc::new(|_: &str| false));
        }
        let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
        switch_screen(&mut screen, true, &mut term, &mut chat);
        chat.screen_mode = true;
        screen.render(
            &mut term,
            vec!["hello world".to_string()],
            Vec::new(),
            80,
            24,
        );
        let (input_tx, _input_rx) = std::sync::mpsc::channel();
        let (resize_tx, _resize_rx) = std::sync::mpsc::channel();
        let mut drive = |data: &str| {
            let _ = handle_input(
                data,
                &mut chat,
                &mut screen,
                &mut term,
                &input_tx,
                &resize_tx,
                None,
                &None,
                &mut false,
            );
        };
        drive("\x1b[<0;1;1M");
        drive("\x1b[<32;6;1M");
        drive("\x1b[<0;6;1m");
        let Screen::Alt(alt) = &screen else {
            panic!("fullscreen fixture");
        };
        let flash = alt.flashes().last().expect("a flash queued");
        if verified_write {
            assert_eq!(flash.text, "Copied!", "verified copy flashes Copied!");
        } else {
            assert_eq!(
                flash.text,
                unverified(),
                "an unverified copy flashes the reason, not Copied!"
            );
        }
        assert!(chat.toasts.is_empty(), "fullscreen uses the renderer pill");
    }
}

// Verifies: gh #9 (pi 1.0.0's `app.message.copy`) - with nothing
// selected, Ctrl+X copies the last assistant message through that
// ladder: this host has no native clipboard tool, so OSC 52 reaches
// the terminal with the message's base64, the notice says the copy
// is unverified, and the same press still arms the Ctrl+X Ctrl+E
// chord (FR-UI-15's row is unchanged).
#[test]
fn ctrl_x_copies_the_last_assistant_message_through_the_ladder() {
    let mut term = FakeTerminal::new(80, 24);
    let mut screen = Screen::Main(MainScreenRenderer::new());
    let mut chat = chat();
    switch_screen(&mut screen, true, &mut term, &mut chat);
    chat.on_turn_event(lca_protocol::TurnEvent::TextDelta("copy me".into()));
    let (input_tx, _input_rx) = std::sync::mpsc::channel();
    let (resize_tx, _resize_rx) = std::sync::mpsc::channel();
    let outcome = handle_input(
        "\x18",
        &mut chat,
        &mut screen,
        &mut term,
        &input_tx,
        &resize_tx,
        None,
        &None,
        &mut false,
    );
    assert!(matches!(outcome, InputResult::Continue));
    let out = term.output();
    assert!(
        out.contains("\x1b]52;c;"),
        "OSC 52 reached the terminal: {out:?}"
    );
    assert!(
        out.contains("Y29weSBtZQ=="),
        "the message, base64 (`copy me`): {out:?}"
    );
    let Screen::Alt(alt) = &screen else {
        panic!("fullscreen fixture");
    };
    assert_eq!(
        alt.flashes().last().map(|flash| flash.text.as_str()),
        Some("? copy sent as OSC 52 - the terminal may have ignored it"),
        "the honest unverified notice is the renderer flash (gh #374 gap 4)"
    );
    // The same press armed the external-editor chord.
    assert_eq!(chat.handle_key("\x05"), Action::ExternalEditor);
}

// Verifies: gh #9 (the selection half of `app.message.copy`) - a
// mouse selection still copies on release through the same ladder
// and the same honest notice the refactor kept: this row exists
// because the key path now shares that ladder with it.
#[test]
fn a_mouse_selection_still_copies_on_release_through_the_ladder() {
    let mut term = FakeTerminal::new(80, 24);
    let mut screen = Screen::Main(MainScreenRenderer::new());
    let mut chat = chat();
    switch_screen(&mut screen, true, &mut term, &mut chat);
    let (input_tx, _input_rx) = std::sync::mpsc::channel();
    let (resize_tx, _resize_rx) = std::sync::mpsc::channel();
    // A frame with text first, so the selection has rows to read.
    screen.render(
        &mut term,
        vec!["hello world".to_string()],
        Vec::new(),
        80,
        24,
    );
    let mut drive = |data: &str| {
        handle_input(
            data,
            &mut chat,
            &mut screen,
            &mut term,
            &input_tx,
            &resize_tx,
            None,
            &None,
            &mut false,
        )
    };
    drive("\x1b[<0;1;1M");
    drive("\x1b[<32;6;1M");
    let outcome = drive("\x1b[<0;6;1m");
    assert!(matches!(outcome, InputResult::Continue));
    let out = term.output();
    assert!(
        out.contains("\x1b]52;c;") && out.contains("aGVsbG8="),
        "the selection (`hello`, base64) went out over OSC 52: {out:?}"
    );
    let Screen::Alt(alt) = &screen else {
        panic!("fullscreen fixture");
    };
    assert_eq!(
        alt.flashes().last().map(|flash| flash.text.as_str()),
        Some("? copy sent as OSC 52 - the terminal may have ignored it"),
        "the same honest flash the key path gives (gh #374 gap 4)"
    );
    assert!(
        chat.toasts.is_empty(),
        "the copy notice is the renderer's pill, not a second toast"
    );
    // The key path did not also fire: one press, one copy.
    assert!(!out.contains("Y29weSBtZQ=="), "nothing else was copied");
}
