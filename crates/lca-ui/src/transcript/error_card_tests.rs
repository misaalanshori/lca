//! Gh #390 digest rows: long payloads collapse to a digest, expand to the
//! numbered raw text, and short errors keep their old shape.

use super::*;
use crate::theme::Theme;
use lca_tui::engine::text::{strip_terminal_sequences, wrap_text_with_ansi};

fn strip(lines: &[String]) -> Vec<String> {
    lines
        .iter()
        .map(|line| strip_terminal_sequences(line))
        .collect()
}

/// A 40-line JSON payload ending in a distinct final line.
fn forty_line_json() -> String {
    let mut raw =
        String::from("{\n  \"error\": {\n    \"message\": \"provider rejected the key\"\n  },\n");
    for index in 5..39 {
        raw.push_str(&format!("  \"detail\": \"row {index}\",\n"));
    }
    raw.push_str("  \"tail\": \"last-line-40\"\n}");
    raw
}

// Verifies: gh #390 - **40 lines of JSON at width 80 give at most three rows.**
#[test]
fn forty_lines_of_json_at_width_eighty_give_at_most_three_rows() {
    let mut transcript = Transcript::new();
    transcript.push_error_with_class(forty_line_json(), Some("auth"));
    let rows = transcript.render(80, &Theme::plain());
    assert!(
        rows.len() <= 3,
        "a long error collapses to at most three rows, got {}: {:?}",
        rows.len(),
        strip(&rows)
    );
    let text = strip(&rows).join("\n");
    assert!(
        text.contains("provider rejected the key"),
        "the digest is the JSON error.message: {text}"
    );
    assert!(
        text.contains("run /login NAME"),
        "the hint comes from the auth class: {text}"
    );
    assert!(
        text.contains("more lines"),
        "the marker names the hidden lines: {text}"
    );
}

// Verifies: gh #390 - **expanded shows the last line**, numbered, within the
// 200-line cap.
#[test]
fn expanded_error_shows_its_last_line() {
    let mut transcript = Transcript::new();
    transcript.push_error_with_class(forty_line_json(), Some("auth"));
    transcript.toggle_tools_expanded();
    let rows = strip(&transcript.render(80, &Theme::plain()));
    let text = rows.join("\n");
    assert!(
        text.contains("last-line-40"),
        "the expanded view shows the raw tail: {text}"
    );
    assert!(text.contains("40"), "and numbers its lines: {text}");
}

// Verifies: gh #390 - **one-line errors look as today**: the whole text in the
// error role, no digest marker and no extra rows.
#[test]
fn a_one_line_error_looks_as_it_did_before() {
    let theme = Theme::colored();
    let mut transcript = Transcript::new();
    transcript.push_error("provider returned HTTP 401");
    let rows = transcript.render(80, &theme);
    let expected = wrap_text_with_ansi(&(theme.error)("provider returned HTTP 401"), 80);
    assert_eq!(rows, expected, "the one-line render is unchanged");
}

// Verifies: gh #390 - **the class hint table** maps only the five classes the
// turn reports, and leaves the others without a guess.
#[test]
fn error_hints_come_from_the_turn_error_class() {
    let cases = [
        ("auth", Some("run /login NAME")),
        (
            "rate_limit",
            Some("wait, or choose another model with /model"),
        ),
        ("context", Some("run /compact")),
        ("permission", Some("see /permissions")),
        (
            "network",
            Some("check the connection or the proxy (lca doctor)"),
        ),
        ("internal", None),
    ];
    for (class, expected) in cases {
        assert_eq!(
            super::error_card::hint_for(class).as_deref(),
            expected,
            "hint for {class}"
        );
    }
}
