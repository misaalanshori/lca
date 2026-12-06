//! Gh #638: **an unterminated bracketed paste must not swallow the keyboard.**
//!
//! # The dead end this closes
//!
//! `\x1b[200~` set `paste_mode = true`, moved every later byte into
//! `paste_buffer`, and cleared `buffer` - and `pending_timeout_ms()` asked only
//! whether `buffer` was empty. So an open paste reported **no** pending timeout,
//! the reader loop never called `flush`, and `flush` itself returned early on an
//! empty buffer. One dropped `\x1b[201~` - an SSH hiccup, a tmux detach, a
//! malformed sender - therefore froze the input path for the life of the
//! process: `Ctrl+C`, `Esc`, `Ctrl+Z`, typing, all of it went into a buffer
//! nothing would deliver, and the user's only way out was `kill -9`.
//!
//! # The three rules
//!
//! 1. **An open paste pends.** [`StdinBuffer::pending_timeout_ms`] answers
//!    [`PASTE_IDLE_TIMEOUT_MS`] while a paste is open, so the reader loop arms
//!    its clock and flushes after half a second of quiet.
//! 2. **The idle window delivers, it does not discard.** The bytes were already
//!    delivered by the terminal; the safe reading of "the end never came" is that
//!    the user pasted this text, so it is flushed as a
//!    [`StdinEvent::Paste`] and the parser returns to ordinary input. Losing a
//!    paste would be worse than reading it.
//! 3. **`Ctrl+C` inside a paste is an interrupt.** A pasted `\x03` is the one
//!    byte where "we are pasting, so take it literally" is wrong - it is the
//!    keystroke a user reaches for when the interface looks stuck - so it ends
//!    the paste (the text before it is the paste) and travels on as input.

use super::*;

/// The paste events in a batch, in order.
fn pastes(events: Vec<StdinEvent>) -> Vec<String> {
    events
        .into_iter()
        .filter_map(|event| match event {
            StdinEvent::Paste(text) => Some(text),
            StdinEvent::Data(_) => None,
        })
        .collect()
}

/// The data strings in a batch, in order.
fn data(events: Vec<StdinEvent>) -> Vec<String> {
    events
        .into_iter()
        .filter_map(|event| match event {
            StdinEvent::Data(seq) => Some(seq),
            StdinEvent::Paste(_) => None,
        })
        .collect()
}

// Verifies: gh #638 - **the headline**: a paste whose terminator never arrived
// does not swallow a later keystroke. The buffer reports the window (so the
// reader loop arms its clock at all), the flush delivers what arrived, and the
// byte after it is ordinary input again.
#[test]
fn an_unterminated_paste_does_not_swallow_later_input() {
    let mut buffer = StdinBuffer::new();
    assert!(
        buffer.process("\x1b[200~abc").is_empty(),
        "a paste in progress delivers nothing yet"
    );
    assert!(buffer.in_paste(), "the parser is inside the paste");
    assert_eq!(
        buffer.pending_timeout_ms(),
        Some(PASTE_IDLE_TIMEOUT_MS),
        "an open paste pends - this is the call the shipped code answered `None` to"
    );

    // The reader loop's timeout path: half a second of quiet, then a flush.
    assert_eq!(pastes(buffer.flush()), vec!["abc".to_string()]);
    assert!(!buffer.in_paste(), "the window closed the paste");
    assert_eq!(buffer.pending_timeout_ms(), None, "nothing pends now");

    // **The byte after the window is input**, which is the property the freeze
    // destroyed.
    assert_eq!(data(buffer.process("x")), vec!["x".to_string()]);
}

// Verifies: gh #638 - the window's other half: the text is **kept**, not
// discarded. A paste that never closed is still a paste the user made, so the
// flush delivers `Paste("abc")` exactly - an empty or dropped event would be a
// paste silently eaten.
#[test]
fn a_paste_that_never_closes_still_expires() {
    let mut buffer = StdinBuffer::new();
    buffer.process("\x1b[200~abc");
    let events = buffer.flush();
    assert_eq!(
        events,
        vec![StdinEvent::Paste("abc".to_string())],
        "the text that arrived is delivered as the paste it was"
    );
    // And the parser is back to ordinary input: a terminator that arrives late
    // is a stray sequence, not a second paste.
    let late = buffer.process("\x1b[201~");
    assert!(
        pastes(late).is_empty(),
        "a late terminator does not open a paste"
    );
    assert_eq!(buffer.pending_timeout_ms(), None);
}

// Verifies: gh #638 - **`Ctrl+C` is an interrupt, never paste content.** The text
// before it is the paste; the `\x03` and everything after it are ordinary input,
// so the key layer sees the interrupt the user pressed.
#[test]
fn ctrl_c_interrupts_an_open_paste() {
    let mut buffer = StdinBuffer::new();
    let events = buffer.process("\x1b[200~ab\x03cd");
    assert_eq!(
        pastes(events.clone()),
        vec!["ab".to_string()],
        "the paste is what preceded the interrupt"
    );
    let inputs = data(events);
    assert_eq!(
        inputs.first().map(String::as_str),
        Some("\x03"),
        "the interrupt itself is delivered as input: {inputs:?}"
    );
    assert_eq!(inputs[1..].concat(), "cd", "and typing resumes after it");
    assert!(!buffer.in_paste(), "the interrupt closed the paste");
    assert_eq!(buffer.pending_timeout_ms(), None, "and nothing pends");

    // The rule looked at the other way round, because it is the surprising one:
    // the interrupt wins **even when the terminator follows it**. A `\x03`
    // between the markers is never paste content - a paste that contains one was
    // ended by it, and the stray terminator after it is an ordinary (unknown)
    // sequence the key layer ignores.
    let mut buffer = StdinBuffer::new();
    let events = buffer.process("\x1b[200~ab\x03\x1b[201~");
    assert_eq!(
        pastes(events.clone()),
        vec!["ab".to_string()],
        "the text stops at the interrupt, never at a later terminator"
    );
    assert!(
        data(events).contains(&"\x03".to_string()),
        "and the interrupt itself travels on as input"
    );
}

// Verifies: gh #638 - **`clear()` restores the initial parser state.** It used to
// forget `partial_utf8` and `reply_tail`, so a half-decoded codepoint or a
// terminal reply's tail survived the clear and landed in the next input.
#[test]
fn clearing_the_buffer_resets_every_fragment() {
    let mut buffer = StdinBuffer::new();
    // A codepoint whose continuation bytes never arrived: the decoder holds it.
    buffer.process_bytes(&[0xE3]);
    // A paste that is still open.
    buffer.process("\x1b[200~pasted");
    // And a reply tail: a reply head flushed away opens the window that keeps
    // the rest of the reply out of the composer.
    let mut tail_buffer = StdinBuffer::new();
    tail_buffer.process("\x1b[?");
    assert!(tail_buffer.pending_timeout_ms().is_some());
    assert!(tail_buffer.flush().is_empty(), "the head is dropped");
    assert!(tail_buffer.discarding_reply_tail());
    // A tail that is still **open** at the clear: digits are reply-shaped and
    // none of them is the final byte, so the window stays armed until a `u`/`c`/`n`
    // arrives (or the window's character budget runs out).
    let tail = tail_buffer.process("1234");
    assert!(data(tail).is_empty());
    assert!(
        tail_buffer.discarding_reply_tail(),
        "the row needs an open tail for the clear to have something to reset"
    );
    buffer.clear();
    tail_buffer.clear();

    // The initial state, exactly: nothing pending, nothing open, nothing held.
    for cleared in [&mut buffer, &mut tail_buffer] {
        assert!(!cleared.in_paste(), "no paste survives a clear");
        assert_eq!(
            cleared.pending_timeout_ms(),
            None,
            "a cleared buffer pends nothing, like a fresh one"
        );
        assert!(
            cleared.flush().is_empty(),
            "flushing a cleared buffer is a no-op, not a resurrection"
        );
        assert!(
            !cleared.discarding_reply_tail(),
            "the reply-tail window is closed by a clear"
        );
        assert_eq!(cleared.buffered(), "");
    }

    // And the next bytes are the user's: the held codepoint is not glued to them
    // (fed as **bytes**, the path that consults `partial_utf8`) and the reply
    // window does not eat them.
    assert_eq!(data(buffer.process_bytes(b"hi")), vec!["h", "i"]);
    assert_eq!(data(tail_buffer.process_bytes(b"hi")), vec!["h", "i"]);
}

// Verifies: gh #638 - **`flush()` works from every state.** The shipped flush
// returned early whenever `buffer` was empty, which is exactly the state a paste
// leaves behind; after a clear it must still be a no-op rather than a panic or a
// stale delivery, and the ordinary timeout path must be live again.
#[test]
fn flush_works_after_a_clear() {
    let mut buffer = StdinBuffer::new();
    buffer.process("\x1b[200~unclosed");
    buffer.clear();
    assert!(
        buffer.flush().is_empty(),
        "no paste, no remainder: nothing to deliver"
    );

    // The timeout path is armed again by the next ordinary byte, and an
    // incomplete sequence still flushes as input.
    assert!(buffer.process("\x1b").is_empty());
    assert_eq!(
        buffer.pending_timeout_ms(),
        Some(buffer.escape_timeout_ms()),
        "a lone ESC re-arms the escape timeout"
    );
    assert_eq!(data(buffer.flush()), vec!["\x1b".to_string()]);
    assert_eq!(buffer.pending_timeout_ms(), None);

    // Clearing an empty buffer is the same no-op.
    buffer.clear();
    assert!(buffer.flush().is_empty());
}
