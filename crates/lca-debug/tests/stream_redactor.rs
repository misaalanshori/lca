//! Gh #715: live output is masked like the finished text, wherever it is split.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use lca_debug::secret::{hidden_in, redact_tool_text, StreamRedactor};
use proptest::prelude::*;

const PARTS: &[&str] = &[
    "sk-",
    "proj-",
    "1234567890abcdef",
    "ghp_",
    "xoxb-",
    "Bearer ",
    "Authorization: ",
    "api_key",
    "password",
    "=",
    ": ",
    "\"",
    "'",
    " ",
    "\n",
    "\r",
    "\r\n",
    "\t",
    "_",
    "-",
    ".",
    "/",
    "(",
    "<",
    "DB_PASSWORD=",
    "?code=",
    "&token=",
    "eyJhbGciOiJIUzI1NiJ9.",
    "AKIAIOSFODNN7EXAMPLE",
    "abcdefghijklmnop",
    "A1B2C3D4E5F6G7H8",
    "-----BEGIN RSA PRIVATE KEY-----",
    "-----END RSA PRIVATE KEY-----",
    "MIIEowIBAAKCAQEA",
    "\\n",
    "é",
    "Loading...",
];

fn text() -> impl Strategy<Value = String> {
    proptest::collection::vec(proptest::sample::select(PARTS), 1..14)
        .prop_map(|parts| parts.concat())
}

/// Feed `text` in pieces of the given sizes; pause after a piece whose flag is set.
fn live(text: &str, pieces: &[(usize, bool)]) -> String {
    let mut stream = StreamRedactor::default();
    let mut out = String::new();
    let chars: Vec<char> = text.chars().collect();
    let mut at = 0;
    for (size, pause) in pieces.iter().cycle() {
        if at >= chars.len() {
            break;
        }
        let end = (at + size).min(chars.len());
        out.push_str(&stream.push(&chars[at..end].iter().collect::<String>()));
        if *pause {
            out.push_str(&stream.pause());
        }
        at = end;
    }
    out.push_str(&stream.finish());
    out
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4000))]

    #[test]
    fn live_text_equals_the_finished_text_wherever_it_is_split(
        text in text(), sizes in proptest::collection::vec(1usize..12, 1..8)
    ) {
        let pieces: Vec<_> = sizes.into_iter().map(|size| (size, false)).collect();
        prop_assert_eq!(live(&text, &pieces), redact_tool_text(&text).0);
    }

    #[test]
    fn a_pause_never_shows_part_of_a_secret(
        text in text(), pieces in proptest::collection::vec((1usize..12, any::<bool>()), 1..8)
    ) {
        let shown = live(&text, &pieces);
        let finished = redact_tool_text(&text).0;
        for value in hidden_in(&text) {
            for part in value.as_bytes().windows(12) {
                let Ok(part) = std::str::from_utf8(part) else { continue };
                prop_assert!(!shown.contains(part) || finished.contains(part), "{part:?} in {shown:?}");
            }
        }
    }
}

// Verifies: gh #715 - every credential row is masked when split across two
// chunks at any byte boundary, and the joined output equals the finished text.
#[test]
fn a_secret_split_across_chunks_is_masked() {
    const KEY: &str = "sk-proj-1234567890abcdef";
    let rows = [
        (
            format!("before OPENAI_API_KEY={KEY} after"),
            "before OPENAI_API_KEY=<redacted> after".to_string(),
        ),
        (
            "Authorization: Bearer ya29.a0AfH6SM12345\n".to_string(),
            "Authorization: Bearer <redacted>\n".to_string(),
        ),
        (
            "https://x.test/cb?code=4/0AfH6SM12345&state=xyz".to_string(),
            "https://x.test/cb?code=<redacted>&state=xyz".to_string(),
        ),
        (
            "-----BEGIN PRIVATE KEY-----\nMIIEowIBAAKCAQEA\n-----END PRIVATE KEY-----\nnext\n"
                .to_string(),
            "<redacted>\nnext\n".to_string(),
        ),
    ];
    for (input, expected) in rows {
        assert_eq!(redact_tool_text(&input).0, expected);
        for split in 0..=input.len() {
            if !input.is_char_boundary(split) {
                continue;
            }
            let mut stream = StreamRedactor::default();
            let mut out = stream.push(&input[..split]);
            out.push_str(&stream.push(&input[split..]));
            out.push_str(&stream.finish());
            assert_eq!(out, expected, "split at {split}: {input:?}");
        }
    }
}

#[test]
fn an_unfinished_line_is_shown_except_what_may_become_a_secret() {
    for (line, shown) in [
        ("Downloading 45%", "Downloading 45%"),
        ("Continue? [y/N] ", "Continue? [y/N] "),
        ("Loading...", "Loading..."),
        ("Password: ", "Password: "),
        ("token: a1b2", "token: "),
        ("DB_PASSWORD=\"correct horse", "DB_PASSWORD=\""),
        ("OPENAI_API_KEY=", "OPENAI_API_KEY="),
        ("ghp_ab", ""),
    ] {
        let mut stream = StreamRedactor::default();
        let out = stream.push(line) + &stream.pause();
        assert_eq!(out, shown, "line: {line:?}");
    }
}

// Verifies: gh #715 - a private key block never shows any body line before its
// end marker, even across pauses between lines.
#[test]
fn a_private_key_block_is_never_partly_shown() {
    let mut stream = StreamRedactor::default();
    let mut out = String::new();
    out.push_str(&stream.push("a\n-----BEGIN RSA PRIVATE KEY-----\n"));
    out.push_str(&stream.pause());
    out.push_str(&stream.push("MIIEowIBAAKCAQEA\n"));
    out.push_str(&stream.pause());
    out.push_str(&stream.push("abc=\n"));
    out.push_str(&stream.pause());
    assert!(!out.contains("MIIE"), "key body shown early: {out:?}");
    assert!(!out.contains("abc="), "key body shown early: {out:?}");
    assert!(!out.contains("BEGIN"), "key header shown: {out:?}");
    out.push_str(&stream.push("-----END RSA PRIVATE KEY-----\ntail\n"));
    out.push_str(&stream.finish());
    assert_eq!(out, "a\n<redacted>\ntail\n");
}

// Verifies: gh #715 - an unfinished line without a possible secret is released
// in pieces rather than held until GIVE_UP_AT.
#[test]
fn a_line_without_an_end_is_released_in_pieces() {
    let text = "a ".repeat(512 * 1024);
    let mut stream = StreamRedactor::default();
    let mut out = stream.push(&text);
    out.push_str(&stream.pause());
    out.push_str(&stream.finish());
    assert_eq!(out.len(), text.len());
    assert_eq!(out, text);
}

#[test]
fn an_endless_value_is_dropped_after_one_mask() {
    let text = format!("token={} x", "a1b2".repeat(250_000));
    let mut stream = StreamRedactor::default();
    let mut out = String::new();
    for piece in text.as_bytes().chunks(8192) {
        out.push_str(&stream.push(std::str::from_utf8(piece).unwrap()));
    }
    out.push_str(&stream.finish());
    assert_eq!(out, "token=<redacted> x");
}

#[test]
#[ignore = "a measurement, run by hand in release"]
fn ten_mebibytes_of_ordinary_lines() {
    let line = "2026-12-24T10:00:00Z  INFO server: handled request path=/api/v1/items status=200 in 12ms\n";
    let text = line.repeat(10 * 1024 * 1024 / line.len());
    let started = std::time::Instant::now();
    let mut stream = StreamRedactor::default();
    let mut total = 0;
    for piece in text.as_bytes().chunks(8192) {
        total += stream.push(std::str::from_utf8(piece).unwrap()).len();
    }
    total += stream.finish().len();
    println!("{total} bytes in {:?}", started.elapsed());
}
