//! Gh #718: the strict rules mask credentials and leave code, paths and documents alone.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use lca_debug::secret::{hidden_in, redact_tool_text};
use proptest::prelude::*;

const KEY: &str = "sk-proj-1234567890abcdef";

fn check(rows: &[(&str, &str)]) {
    for (input, expected) in rows {
        let (out, _) = redact_tool_text(input);
        assert_eq!(&out, expected, "input: {input:?}");
        let (again, count) = redact_tool_text(&out);
        assert_eq!(
            (again.as_str(), count),
            (out.as_str(), 0),
            "a second pass changes nothing: {input:?}"
        );
    }
}

// Verifies: gh #718 - every row of the issue table, both credential shapes
// and the source/path/document shapes, gives its stated output and a second
// pass changes nothing.
#[test]
fn the_strict_scanner_masks_the_issue_table_and_leaves_code_and_paths_alone() {
    check(&[
        // .env, JSON, YAML, TOML, grep, git diff, PEM, certificate.
        (
            "OPENAI_API_KEY=sk-proj-1234567890abcdef",
            "OPENAI_API_KEY=<redacted>",
        ),
        (
            "export DB_PASSWORD=correct-horse-battery-staple",
            "export DB_PASSWORD=<redacted>",
        ),
        ("API_KEY=\"${OPENAI_API_KEY}\"", "API_KEY=\"${OPENAI_API_KEY}\""),
        ("DB_PASSWORD=hunter2", "DB_PASSWORD=hunter2"),
        (
            "{\"api_key\":\"sk-proj-1234567890abcdef\",\"model\":\"m\"}",
            "{\"api_key\":\"<redacted>\",\"model\":\"m\"}",
        ),
        (
            "\"password\": \"Enter at least 8 characters\"",
            "\"password\": \"Enter at least 8 characters\"",
        ),
        (
            "\"key\": \"settings.page2.title.long\"",
            "\"key\": \"settings.page2.title.long\"",
        ),
        ("password: hunter2-super-secret", "password: <redacted>"),
        (
            "token = \"0123456789abcdef0123456789abcdef\"",
            "token = \"<redacted>\"",
        ),
        // Case 2 source lines.
        (
            "from './task-scheduler-service'",
            "from './task-scheduler-service'",
        ),
        (
            "let password = prompt_for_password();",
            "let password = prompt_for_password();",
        ),
        (
            "status_code = response.status_code",
            "status_code = response.status_code",
        ),
        (
            "const errorCode = 'ERR_MODULE_NOT_FOUND';",
            "const errorCode = 'ERR_MODULE_NOT_FOUND';",
        ),
        (
            "let token = session2.refresh_token_value;",
            "let token = session2.refresh_token_value;",
        ),
        (
            "if s.contains(\"-----BEGIN PRIVATE KEY-----\") {",
            "if s.contains(\"-----BEGIN PRIVATE KEY-----\") {",
        ),
        // HTML, output, URL, gutters.
        (
            "<div class=\"sk-folding-cube-wrapper-large\">",
            "<div class=\"sk-folding-cube-wrapper-large\">",
        ),
        (
            "Authorization: Bearer ya29.a0AfH6SM12345",
            "Authorization: Bearer <redacted>",
        ),
        (
            "Authorization: Bearer YOUR_ACCESS_TOKEN_HERE",
            "Authorization: Bearer YOUR_ACCESS_TOKEN_HERE",
        ),
        (
            "https://x.test/cb?code=4/0AfH6SM12345&state=xyz",
            "https://x.test/cb?code=<redacted>&state=xyz",
        ),
        (
            ".env:2: OPENAI_API_KEY=sk-proj-1234567890abcdef",
            ".env:2: OPENAI_API_KEY=<redacted>",
        ),
        (
            "-DB_PASSWORD=correct-horse-battery-staple",
            "-DB_PASSWORD=<redacted>",
        ),
        (
            "     1\t-----BEGIN PRIVATE KEY-----\n     2\tMIIEowIBAAKCAQEA\n     3\t-----END PRIVATE KEY-----\n     4\tnext\n",
            "     1\t<redacted>\n     4\tnext\n",
        ),
        (
            "-----BEGIN CERTIFICATE-----\nMIIEowIB\n-----END CERTIFICATE-----\n",
            "-----BEGIN CERTIFICATE-----\nMIIEowIB\n-----END CERTIFICATE-----\n",
        ),
        (
            "\"private_key\": \"-----BEGIN PRIVATE KEY-----\\nMIIEv\\n-----END PRIVATE KEY-----\\n\",",
            "\"private_key\": \"<redacted>\\n\",",
        ),
    ]);
}

// Verifies: gh #718 - every credential shape is masked and what surrounds it stays.
#[test]
fn credentials_are_masked_and_their_surroundings_stay() {
    check(&[
        (
            "before OPENAI_API_KEY=sk-proj-1234567890abcdef after",
            "before OPENAI_API_KEY=<redacted> after",
        ),
        (
            "     2\tOPENAI_API_KEY=sk-proj-1234567890abcdef\n",
            "     2\tOPENAI_API_KEY=<redacted>\n",
        ),
        (
            ".env:2: OPENAI_API_KEY=sk-proj-1234567890abcdef\n",
            ".env:2: OPENAI_API_KEY=<redacted>\n",
        ),
        (
            "export DB_PASSWORD=correct-horse-battery-staple",
            "export DB_PASSWORD=<redacted>",
        ),
        (
            "DB_PASSWORD=\"correct horse battery staple\"",
            "DB_PASSWORD=\"<redacted>\"",
        ),
        (
            "{\"api_key\":\"sk-proj-1234567890abcdef\",\"model\":\"m\"}",
            "{\"api_key\":\"<redacted>\",\"model\":\"m\"}",
        ),
        (
            "token = \"0123456789abcdef0123456789abcdef\"",
            "token = \"<redacted>\"",
        ),
        ("password: hunter2-super-secret", "password: <redacted>"),
        ("token: a1b2c3d4e5f6a7b8c9d0", "token: <redacted>"),
        (
            "Authorization: Bearer sk-live-abcdefghijklmnopqrstuvwxyz\n",
            "Authorization: Bearer <redacted>\n",
        ),
        (
            "curl -H 'Authorization: Bearer ya29.a0AfH6SM12345' x",
            "curl -H 'Authorization: Bearer <redacted>' x",
        ),
        (
            "https://x.test/cb?code=4/0AfH6SM12345&state=xyz",
            "https://x.test/cb?code=<redacted>&state=xyz",
        ),
        (
            "https://x.test/?key=AIzaSyDx9876543210abcdefghi&q=1",
            "https://x.test/?key=<redacted>&q=1",
        ),
        (
            "aws_access_key_id = AKIAIOSFODNN7EXAMPLE",
            "aws_access_key_id = <redacted>",
        ),
        (
            "aws_secret_access_key = wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
            "aws_secret_access_key = <redacted>",
        ),
        (
            "key is ghp_DONOTUSE0000000000000000000000000000 ok",
            "key is <redacted> ok",
        ),
        (
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJET05PVFVTRSJ9.DONOTUSEsignature",
            "<redacted>",
        ),
        (
            "Cookie: sid=abc123456789xyz; theme=dark",
            "Cookie: <redacted>; theme=dark",
        ),
        (
            "-DB_PASSWORD=correct-horse-battery-staple\n",
            "-DB_PASSWORD=<redacted>\n",
        ),
        (
            "\rtoken: a1b2c3d4e5f6a7b8c9d0\rnext",
            "\rtoken: <redacted>\rnext",
        ),
        (
            "log: \\nsk-proj-1234567890abcdef\\n",
            "log: \\n<redacted>\\n",
        ),
        (
            "\u{1b}[32msk-proj-1234567890abcdef\u{1b}[0m",
            "\u{1b}[32m<redacted>\u{1b}[0m",
        ),
    ]);
}

// Verifies: gh #718 - code, paths, references and prose pass through byte for byte.
#[test]
fn code_paths_references_and_prose_are_left_alone() {
    let rows = [
        "from './task-scheduler-service'",
        "let password = prompt_for_password();",
        "status_code = response.status_code",
        "const errorCode = 'ERR_MODULE_NOT_FOUND';",
        "let token = session2.refresh_token_value;",
        "let token = next_token_value(2);",
        "API_KEY=\"${OPENAI_API_KEY}\"",
        "API_KEY=$(op read op://x/y/z)",
        "GITHUB_TOKEN: ${{ secrets.GITHUB_TOKEN }}",
        "\"password\": \"Enter at least 8 characters\"",
        "\"key\": \"settings.page2.title.long\"",
        "Authorization: Bearer YOUR_ACCESS_TOKEN_HERE",
        "<div class=\"sk-folding-cube-wrapper-large\">",
        "ASIA_PACIFIC_REGION_CODES",
        "if s.contains(\"-----BEGIN PRIVATE KEY-----\") {",
        "-----BEGIN CERTIFICATE-----\nMIIEowIB\n-----END CERTIFICATE-----\n",
        "{\"max_tokens\":4096,\"token_type\":\"Bearer\",\"sha256\":\"0123456789abcdef0123456789abcdef\"}",
        "monkey = 0123456789abcdef0123456789abcdef",
        "DB_PASSWORD=hunter2",
    ];
    check(&rows.map(|row| (row, row)));
}

// Verifies: gh #718 - a private key is one mask, with a line-number gutter, cut short, or on one line.
#[test]
fn a_private_key_is_one_mask_in_every_layout() {
    check(&[
        (
            "a\n-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA\nabc=\n-----END RSA PRIVATE KEY-----\nb\n",
            "a\n<redacted>\nb\n",
        ),
        (
            "     1\t-----BEGIN PRIVATE KEY-----\n     2\tMIIEowIBAAKCAQEA\n     3\t-----END PRIVATE KEY-----\n     4\tnext\n",
            "     1\t<redacted>\n     4\tnext\n",
        ),
        (
            "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXkt\ntotal 12 files\n",
            "<redacted>\ntotal 12 files\n",
        ),
        (
            "\"private_key\": \"-----BEGIN PRIVATE KEY-----\\nMIIEv\\n-----END PRIVATE KEY-----\\n\",",
            "\"private_key\": \"<redacted>\\n\",",
        ),
    ]);
    let (_, count) =
        redact_tool_text("-----BEGIN PRIVATE KEY-----\nMIIE\nMIIF\n-----END PRIVATE KEY-----\n");
    assert_eq!(count, 1);
}

// Verifies: gh #718 - a private key behind a grep or path-with-space gutter is masked.
#[test]
fn a_private_key_behind_a_grep_prefix_is_masked() {
    for (first, next) in [
        ("1:", "2-"),
        ("1:", "2:"),
        ("d.txt:1:", "d.txt-2-"),
        ("my notes/d.txt:1: ", "my notes/d.txt-2- "),
    ] {
        let text = format!(
            "{first}-----BEGIN RSA PRIVATE KEY-----\n{next}MIIEowIBAAKCAQEA\n{next}-----END RSA PRIVATE KEY-----\n"
        );
        let (out, hidden) = redact_tool_text(&text);
        assert!(!out.contains("MIIEowIBAAKCAQEA"), "{next:?}: {out}");
        assert_eq!(hidden, 1);
    }
}

// Verifies: gh #718 - the raw values behind the masks, which the write guard compares.
#[test]
fn hidden_values_are_reported_raw_and_in_order() {
    let text = format!(
        "A_KEY={KEY}\n-----BEGIN PRIVATE KEY-----\nMIIE\nMIIF\n-----END PRIVATE KEY-----\n"
    );
    assert_eq!(hidden_in(&text), [KEY, "MIIE", "MIIF"]);
}

// Verifies: gh #718 - a pathological single line is scanned within a linear
// bound, not quadratic, so a minified file cannot stall the tool loop.
#[test]
fn a_long_single_line_is_scanned_in_linear_time() {
    let line = "token=\"".repeat(1024 * 1024 / 7);
    let started = std::time::Instant::now();
    let (out, _) = redact_tool_text(&line);
    let elapsed = started.elapsed();
    assert_eq!(out.len(), line.len());
    assert!(
        elapsed < std::time::Duration::from_secs(20),
        "1 MB line took {elapsed:?}"
    );
}

// Verifies: gh #718 - a second strict pass changes nothing on arbitrary
// joined fragments of the rules' inputs, including split keys and quotes.
#[test]
fn a_second_pass_changes_nothing() {
    const PARTS: &[&str] = &[
        "sk-",
        "proj-",
        "1234567890abcdef",
        "ghp_",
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
        "DB_PASSWORD=",
        "?code=",
        "&token=",
        "eyJhbGciOiJIUzI1NiJ9.",
        "AKIAIOSFODNN7EXAMPLE",
        "-----BEGIN RSA PRIVATE KEY-----",
        "-----END RSA PRIVATE KEY-----",
        "MIIEowIBAAKCAQEA",
        "\\n",
        "from './task-scheduler-service'",
    ];
    let strategy = proptest::collection::vec(proptest::sample::select(PARTS), 1..14)
        .prop_map(|parts| parts.concat());
    proptest!(ProptestConfig::with_cases(256), |(text in strategy)| {
        let (once, _) = redact_tool_text(&text);
        let (twice, count) = redact_tool_text(&once);
        prop_assert_eq!(twice, once);
        prop_assert_eq!(count, 0);
    });
}

// Verifies: gh #718 acceptance - over this repository, only files that hold fake keys on purpose change.
#[test]
fn strict_rules_leave_this_repository_alone() {
    // Test fixtures hold fake keys. Outside them, these files do, for the reason given.
    const EXPECTED: &[(&str, &str)] = &[
        (
            "crates/lca-cli/src/bug.rs",
            "a planted key in the inline tests",
        ),
        (
            "crates/lca-debug/src/secret.rs",
            "sample keys in the inline tests",
        ),
        ("docs/session-log-format.md", "the documented example"),
    ];
    fn walk(dir: &std::path::Path, root: &std::path::Path, changed: &mut Vec<(String, usize)>) {
        for entry in std::fs::read_dir(dir).expect("read dir").flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if path.is_dir() {
                if !matches!(
                    name.as_str(),
                    "target" | ".git" | "node_modules" | "tests" | "fixtures"
                ) {
                    walk(&path, root, changed);
                }
                continue;
            }
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
            if !matches!(
                ext,
                "rs" | "md" | "toml" | "sh" | "ps1" | "yml" | "json" | "wit"
            ) || name.ends_with("_tests.rs")
            {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let (out, count) = redact_tool_text(&text);
            if count > 0 {
                let line = text
                    .lines()
                    .zip(out.lines())
                    .position(|(a, b)| a != b)
                    .unwrap_or(0)
                    + 1;
                let rel = path
                    .strip_prefix(root)
                    .expect("under root")
                    .to_string_lossy()
                    .replace('\\', "/");
                changed.push((rel, line));
            }
        }
    }
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("root");
    let mut changed = Vec::new();
    walk(&root, &root, &mut changed);
    let unexpected: Vec<_> = changed
        .iter()
        .filter(|(p, _)| !EXPECTED.iter().any(|(e, _)| e == p))
        .collect();
    assert!(
        unexpected.is_empty(),
        "false matches (file, first line): {unexpected:?}"
    );
}
