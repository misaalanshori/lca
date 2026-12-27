//! Gh #739: following the offsets `read` prints shows every line of a file once.
//!
//! Verifies: gh #739 - a page keeps the beginning of the window, whole lines
//! within both the line and byte budgets, and the note names the lines that
//! were actually shown; a line over the budget is named with a working
//! `head -c` command and the next offset continues after it; `limit: 0` is an
//! error.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use lca_protocol::{ToolCall, ToolResult, ToolResultStatus};
use lca_tools::{CancelFlag, NativeOps, ToolExecutor};

fn scratch(name: &str) -> PathBuf {
    lca_testkit::scratch_path(&format!("reg739-{name}"))
}

fn executor(workspace: &Path, limit: usize) -> ToolExecutor {
    ToolExecutor::new(
        Arc::new(NativeOps::default()),
        workspace.to_path_buf(),
        workspace.to_path_buf(),
        limit,
        Some(Duration::from_secs(30)),
    )
}

fn call(name: &str, arguments: serde_json::Value) -> ToolCall {
    ToolCall {
        call_id: "call-1".to_string(),
        name: name.to_string(),
        arguments: arguments.to_string(),
        parent_call_id: None,
    }
}

fn run(exec: &mut ToolExecutor, call: &ToolCall) -> ToolResult {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    run_on(&runtime, exec, call)
}

fn run_on(
    runtime: &tokio::runtime::Runtime,
    exec: &mut ToolExecutor,
    call: &ToolCall,
) -> ToolResult {
    runtime.block_on(async {
        let mut sink = |_: &[u8]| {};
        exec.execute(call, &mut sink, &CancelFlag::new()).await
    })
}

struct Page {
    lines: Vec<(usize, String)>,
}

fn parse_page(content: &str) -> Page {
    let mut lines = Vec::new();
    for raw in content.split('\n') {
        if raw.starts_with('[') || raw.is_empty() {
            continue;
        }
        let Some((left, text)) = raw.split_once('\t') else {
            continue;
        };
        if left.is_empty() || !left.chars().all(|c| c == ' ' || c.is_ascii_digit()) {
            continue;
        }
        if let Ok(number) = left.trim().parse::<usize>() {
            lines.push((number, text.to_string()));
        }
    }
    Page { lines }
}

fn next_offset(content: &str) -> Option<usize> {
    let marker = "Use offset=";
    let pos = content.find(marker)?;
    let digits: String = content[pos + marker.len()..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

fn read_args(path: &str, offset: usize, limit: Option<usize>) -> serde_json::Value {
    match (offset, limit) {
        (1, None) => serde_json::json!({"path": path}),
        (1, Some(limit)) => serde_json::json!({"path": path, "limit": limit}),
        (_, None) => serde_json::json!({"path": path, "offset": offset}),
        (_, Some(limit)) => serde_json::json!({"path": path, "offset": offset, "limit": limit}),
    }
}

// Verifies: gh #739 - a 5,000-line file is read in nine pages of 612 lines and
// following the offsets visits every line exactly once.
#[test]
fn following_the_continue_offset_reads_every_line_of_a_large_file() {
    let workspace = scratch("large");
    let lines: Vec<String> = (1..=5000)
        .map(|n| {
            let prefix = format!("line {n:05} ");
            format!("{prefix}{}", "x".repeat(99 - prefix.len()))
        })
        .collect();
    std::fs::write(workspace.join("large.txt"), lines.join("\n") + "\n").expect("write");
    let mut exec = executor(&workspace, 65536);

    let first = run(&mut exec, &call("read", read_args("large.txt", 1, None)));
    assert_eq!(first.status, ToolResultStatus::Ok, "{}", first.content);
    assert_eq!(
        first.content.lines().last().unwrap_or(""),
        "[Showing lines 1-612 of 5000 (64.0KB limit). Use offset=613 to continue.]"
    );

    let mut offset = 1usize;
    let mut pages = 0usize;
    let mut seen = 0usize;
    loop {
        pages += 1;
        assert!(pages <= 20, "the offsets converge instead of looping");
        let result = run(
            &mut exec,
            &call("read", read_args("large.txt", offset, None)),
        );
        assert_eq!(result.status, ToolResultStatus::Ok, "{}", result.content);
        let page = parse_page(&result.content);
        for (number, text) in page.lines {
            seen += 1;
            assert_eq!(number, seen, "lines arrive once, in order");
            assert_eq!(text, lines[number - 1], "line {number} text");
        }
        match next_offset(&result.content) {
            Some(next) => {
                assert_eq!(next, seen + 1, "next offset continues after the last line");
                offset = next;
            }
            None => break,
        }
    }
    assert_eq!(seen, 5000, "every line was shown");
    assert_eq!(pages, 9, "nine calls cover 5,000 lines");
}

fn lcg_next(state: &mut u64) -> u64 {
    *state = state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    *state
}

fn lcg_below(state: &mut u64, bound: u64) -> u64 {
    (lcg_next(state) >> 11) % bound
}

// Verifies: gh #739 - for any mix of line lengths, newline styles and limits,
// every line is shown once in order, each page fits the byte budget before its
// note, and the note names the shown lines.
#[test]
fn every_line_is_shown_once_for_any_mix_of_lengths() {
    let workspace = scratch("random");
    let mut exec = executor(&workspace, 1024);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let mut state = 0x5eed_7390_u64;
    for case in 0..200 {
        let count = 1 + lcg_below(&mut state, 300) as usize;
        let mut lines = Vec::with_capacity(count);
        for _ in 0..count {
            // 0..=400 bytes, weighted smaller so 200 random files stay quick
            // under the full suite's load while the long cases are still hit.
            let target = (lcg_below(&mut state, 21) * lcg_below(&mut state, 21)) as usize;
            let mut text = String::new();
            while text.len() < target {
                let piece = match lcg_below(&mut state, 5) {
                    0 => "a",
                    1 => "b",
                    2 => "é",
                    3 => "漢",
                    _ => "😀",
                };
                if text.len() + piece.len() > target {
                    break;
                }
                text.push_str(piece);
            }
            lines.push(text);
        }
        let sep = if lcg_below(&mut state, 2) == 0 {
            "\n"
        } else {
            "\r\n"
        };
        let final_newline = lcg_below(&mut state, 2) == 0;
        let mut content = lines.join(sep);
        if final_newline {
            content.push_str(sep);
        }
        let mut expected: Vec<String> = content.split('\n').map(str::to_string).collect();
        if content.ends_with('\n') {
            expected.pop();
        }
        std::fs::write(workspace.join("f.txt"), &content).expect("write");
        let limit = if lcg_below(&mut state, 2) == 0 {
            None
        } else {
            Some(1 + lcg_below(&mut state, 50) as usize)
        };

        let mut offset = 1usize;
        let mut pages = 0usize;
        let mut next_line = 1usize;
        loop {
            pages += 1;
            assert!(
                pages <= expected.len() + 2,
                "case {case}: offsets converge (pages {pages})"
            );
            let result = run_on(
                &runtime,
                &mut exec,
                &call("read", read_args("f.txt", offset, limit)),
            );
            assert_eq!(
                result.status,
                ToolResultStatus::Ok,
                "case {case}: {}",
                result.content
            );
            let page = parse_page(&result.content);
            assert!(
                !page.lines.is_empty(),
                "case {case}: a page has at least one line: {}",
                result.content
            );
            let page_bytes: usize = page
                .lines
                .iter()
                .map(|(number, text)| format!("{number:>6}\t{text}\n").len())
                .sum();
            assert!(
                page_bytes <= 1024,
                "case {case}: page is {page_bytes} bytes before its note"
            );
            for (number, text) in &page.lines {
                assert_eq!(
                    *number, next_line,
                    "case {case}: lines arrive once, in order"
                );
                assert_eq!(
                    text,
                    &expected[*number - 1],
                    "case {case}: line {number} text"
                );
                next_line += 1;
            }
            if let Some(note) = result
                .content
                .split('\n')
                .find(|line| line.starts_with("[Showing lines "))
            {
                let start = page.lines.first().expect("shown").0;
                let end = page.lines.last().expect("shown").0;
                assert!(
                    note.contains(&format!(
                        "Showing lines {start}-{end} of {}",
                        expected.len()
                    )),
                    "case {case}: note names the shown range: {note}"
                );
            }
            match next_offset(&result.content) {
                Some(next) => {
                    assert_eq!(
                        next, next_line,
                        "case {case}: next offset is the line after the page"
                    );
                    offset = next;
                }
                None => break,
            }
        }
        assert_eq!(
            next_line - 1,
            expected.len(),
            "case {case}: every line was shown"
        );
    }
}

// Verifies: gh #739 - a line over the byte budget is named, the next offset
// continues after it, and the exact cost boundary is 65,528 characters.
#[test]
fn a_line_over_the_limit_is_named_and_the_next_one_follows() {
    let workspace = scratch("longline");
    let long = "z".repeat(70_000);
    std::fs::write(
        workspace.join("a.json"),
        format!("one\ntwo\n{long}\nfour\n"),
    )
    .expect("write");
    let mut exec = executor(&workspace, 65536);

    let first = run(&mut exec, &call("read", read_args("a.json", 1, None)));
    assert_eq!(first.status, ToolResultStatus::Ok, "{}", first.content);
    let page = parse_page(&first.content);
    assert_eq!(
        page.lines.iter().map(|(n, _)| *n).collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert!(!first.content.contains(&long), "the huge line is not shown");
    assert_eq!(next_offset(&first.content), Some(3));

    let second = run(&mut exec, &call("read", read_args("a.json", 3, None)));
    assert_eq!(second.status, ToolResultStatus::Ok, "{}", second.content);
    let line_note =
        "[Line 3 is 68.4KB, exceeds 64.0KB limit. Use shell: sed -n '3p' a.json | head -c 65536]";
    assert!(
        second.content.contains(line_note),
        "the long line is named with a numeric head -c: {}",
        second.content
    );
    assert!(
        second
            .content
            .contains("[Use offset=4 to continue after it.]"),
        "{}",
        second.content
    );

    let third = run(&mut exec, &call("read", read_args("a.json", 4, None)));
    assert_eq!(third.status, ToolResultStatus::Ok, "{}", third.content);
    assert_eq!(
        parse_page(&third.content)
            .lines
            .iter()
            .map(|(n, t)| (*n, t.as_str()))
            .collect::<Vec<_>>(),
        vec![(4, "four")]
    );

    // A line costing exactly 65,536 bytes is shown alone; one byte more is named.
    let exact = "x".repeat(65_528);
    std::fs::write(workspace.join("exact.txt"), &exact).expect("write exact");
    let shown = run(&mut exec, &call("read", read_args("exact.txt", 1, None)));
    assert_eq!(shown.status, ToolResultStatus::Ok, "{}", shown.content);
    assert_eq!(shown.content.len(), 65_536);
    assert_eq!(
        shown.content,
        format!("     1\t{exact}\n"),
        "a line costing exactly the budget is shown"
    );

    let over = "x".repeat(65_529);
    std::fs::write(workspace.join("over.txt"), &over).expect("write over");
    let named = run(&mut exec, &call("read", read_args("over.txt", 1, None)));
    assert_eq!(named.status, ToolResultStatus::Ok, "{}", named.content);
    assert_eq!(
        named.content,
        "[Line 1 is 64.0KB, exceeds 64.0KB limit. Use shell: sed -n '1p' over.txt | head -c 65536]"
    );
}

// Verifies: gh #739 - `limit: 0` is refused instead of showing nothing and
// advising the same offset forever.
#[test]
fn a_limit_of_zero_is_an_error() {
    let workspace = scratch("limit-zero");
    std::fs::write(workspace.join("a.txt"), "a\nb\n").expect("write");
    let mut exec = executor(&workspace, 65536);
    let result = run(&mut exec, &call("read", read_args("a.txt", 1, Some(0))));
    assert_eq!(result.status, ToolResultStatus::Error);
    assert!(
        result.content.contains("limit must be at least 1"),
        "{}",
        result.content
    );
}
