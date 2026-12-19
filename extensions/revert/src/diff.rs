//! In-guest unified diffs (Myers, no dependency).
//!
//! Output follows git's `--no-color -U3` shape for one file: `---` / `+++`
//! headers, `@@ -a,b +c,d @@` hunk headers (a single-line range prints without
//! `,1`, as git does), three lines of context, and `\ No newline at end of
//! file` when a changed final line lacks its terminator.

/// Lines of context a hunk carries on each side.
pub const CONTEXT: usize = 3;

/// Above this `old * new` product the middle block is replaced wholesale
/// (still an accurate unified diff, just not minimal) so a huge rewritten file
/// cannot make the diff quadratic.
const MYERS_CELL_LIMIT: usize = 4_000_000;

/// One edit operation over borrowed lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op<'a> {
    Equal(&'a str),
    Delete(&'a str),
    Insert(&'a str),
}

/// A binary check: invalid UTF-8 or a NUL byte is not line text.
#[must_use]
pub fn is_binary(bytes: &[u8]) -> bool {
    bytes.contains(&0) || std::str::from_utf8(bytes).is_err()
}

/// Split text into lines **keeping** each line's `\n` (the last line carries
/// none when the file is unterminated). Comparing the stored line keeps a
/// trailing-newline change an actual change, which a newline-less split lost.
fn split_lines(text: &str) -> Vec<&str> {
    text.split_inclusive('\n').collect()
}

/// The line without its terminating `\n`, and whether that `\n` was there.
fn body_of(line: &str) -> (&str, bool) {
    match line.strip_suffix('\n') {
        Some(body) => (body, true),
        None => (line, false),
    }
}

/// Emit one hunk line with its prefix, newline, and the unterminated marker.
fn push_line(out: &mut String, prefix: char, line: &str) {
    let (body, terminated) = body_of(line);
    out.push(prefix);
    out.push_str(body);
    out.push('\n');
    if !terminated {
        out.push_str("\\ No newline at end of file\n");
    }
}

/// The single-file unified diff of `old` -> `new`, or `None` when they compare
/// equal line for line. `path` is the workspace-relative name; `old_exists` /
/// `new_exists` pick `/dev/null` for the added/deleted header.
#[must_use]
pub fn unified_file(
    path: &str,
    old: &str,
    new: &str,
    old_exists: bool,
    new_exists: bool,
) -> Option<String> {
    let old_lines = split_lines(old);
    let new_lines = split_lines(new);
    let ops = diff_ops(&old_lines, &new_lines);
    if ops.iter().all(|op| matches!(op, Op::Equal(_))) {
        return None;
    }
    let mut out = String::new();
    let old_header = if old_exists {
        format!("a/{path}")
    } else {
        "/dev/null".to_string()
    };
    let new_header = if new_exists {
        format!("b/{path}")
    } else {
        "/dev/null".to_string()
    };
    out.push_str(&format!("--- {old_header}\n+++ {new_header}\n"));
    for (hunk_start, hunk_end) in hunks(&ops) {
        let (old_start, old_count, new_start, new_count) =
            hunk_ranges(&ops[..hunk_start], &ops[hunk_start..hunk_end]);
        out.push_str(&format!(
            "@@ -{} +{} @@\n",
            range(old_start, old_count),
            range(new_start, new_count)
        ));
        for op in &ops[hunk_start..hunk_end] {
            match op {
                Op::Equal(line) => push_line(&mut out, ' ', line),
                Op::Delete(line) => push_line(&mut out, '-', line),
                Op::Insert(line) => push_line(&mut out, '+', line),
            }
        }
    }
    Some(out)
}

/// Format one range: git omits `,1` and keeps `,0`.
fn range(start: usize, count: usize) -> String {
    if count == 1 {
        format!("{start}")
    } else {
        format!("{start},{count}")
    }
}

/// The old/new start (1-based, or the preceding line when the count is 0) and
/// counts for a hunk slice, given the operations before it.
fn hunk_ranges(before: &[Op<'_>], hunk: &[Op<'_>]) -> (usize, usize, usize, usize) {
    let mut old_before = 0usize;
    let mut new_before = 0usize;
    for op in before {
        match op {
            Op::Equal(_) => {
                old_before += 1;
                new_before += 1;
            }
            Op::Delete(_) => old_before += 1,
            Op::Insert(_) => new_before += 1,
        }
    }
    let mut old_count = 0usize;
    let mut new_count = 0usize;
    for op in hunk {
        match op {
            Op::Equal(_) => {
                old_count += 1;
                new_count += 1;
            }
            Op::Delete(_) => old_count += 1,
            Op::Insert(_) => new_count += 1,
        }
    }
    let old_start = if old_count == 0 {
        old_before
    } else {
        old_before + 1
    };
    let new_start = if new_count == 0 {
        new_before
    } else {
        new_before + 1
    };
    (old_start, old_count, new_start, new_count)
}

/// Group the operation list into hunks with [`CONTEXT`] lines each side; a gap
/// of at most `2 * CONTEXT` equal lines joins the neighbouring changes.
fn hunks(ops: &[Op<'_>]) -> Vec<(usize, usize)> {
    let changes: Vec<usize> = ops
        .iter()
        .enumerate()
        .filter(|(_, op)| !matches!(op, Op::Equal(_)))
        .map(|(index, _)| index)
        .collect();
    let mut out = Vec::new();
    let mut ci = 0usize;
    while ci < changes.len() {
        let first = changes[ci];
        let mut start = first;
        let mut back = 0usize;
        while start > 0 && back < CONTEXT && matches!(ops[start - 1], Op::Equal(_)) {
            start -= 1;
            back += 1;
        }
        let mut last = first;
        ci += 1;
        while ci < changes.len() {
            let next = changes[ci];
            let equals_between = (last + 1..next)
                .filter(|&index| matches!(ops[index], Op::Equal(_)))
                .count();
            if equals_between <= 2 * CONTEXT {
                last = next;
                ci += 1;
            } else {
                break;
            }
        }
        let mut end = last + 1;
        let mut forward = 0usize;
        while end < ops.len() && forward < CONTEXT && matches!(ops[end], Op::Equal(_)) {
            end += 1;
            forward += 1;
        }
        out.push((start, end));
    }
    out
}

/// Myers' O(ND) shortest edit script over lines, with common prefix/suffix
/// trimmed and a product cap that falls back to a block replace.
fn diff_ops<'a>(old: &[&'a str], new: &[&'a str]) -> Vec<Op<'a>> {
    let mut prefix = 0usize;
    while prefix < old.len() && prefix < new.len() && old[prefix] == new[prefix] {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix < old.len() - prefix
        && suffix < new.len() - prefix
        && old[old.len() - 1 - suffix] == new[new.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let a = &old[prefix..old.len() - suffix];
    let b = &new[prefix..new.len() - suffix];
    let mut ops: Vec<Op<'a>> = Vec::with_capacity(old.len() + new.len());
    for line in &old[..prefix] {
        ops.push(Op::Equal(line));
    }
    if a.len().saturating_mul(b.len()) > MYERS_CELL_LIMIT {
        for line in a {
            ops.push(Op::Delete(line));
        }
        for line in b {
            ops.push(Op::Insert(line));
        }
    } else {
        ops.extend(myers(a, b));
    }
    for line in &old[old.len() - suffix..] {
        ops.push(Op::Equal(line));
    }
    ops
}

fn myers<'a>(a: &[&'a str], b: &[&'a str]) -> Vec<Op<'a>> {
    if a.is_empty() {
        return b.iter().map(|line| Op::Insert(line)).collect();
    }
    if b.is_empty() {
        return a.iter().map(|line| Op::Delete(line)).collect();
    }
    let n = a.len() as isize;
    let m = b.len() as isize;
    let max = (a.len() + b.len()) as isize;
    let offset = max;
    let mut v = vec![0isize; (2 * max + 1) as usize];
    let mut trace: Vec<Vec<isize>> = Vec::new();
    let mut found = max;
    'search: for d in 0..=max {
        let mut k = -d;
        while k <= d {
            let index = (k + offset) as usize;
            let mut x = if k == -d
                || (k != d && v[(k - 1 + offset) as usize] < v[(k + 1 + offset) as usize])
            {
                v[(k + 1 + offset) as usize]
            } else {
                v[(k - 1 + offset) as usize] + 1
            };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[index] = x;
            if x >= n && y >= m {
                trace.push(v.clone());
                found = d;
                break 'search;
            }
            k += 2;
        }
        trace.push(v.clone());
    }
    let mut reversed: Vec<Op<'a>> = Vec::with_capacity(a.len() + b.len());
    let mut x = n;
    let mut y = m;
    let mut d = found;
    while d > 0 {
        let previous = &trace[(d - 1) as usize];
        let k = x - y;
        let previous_k = if k == -d
            || (k != d && previous[(k - 1 + offset) as usize] < previous[(k + 1 + offset) as usize])
        {
            k + 1
        } else {
            k - 1
        };
        let previous_x = previous[(previous_k + offset) as usize];
        let previous_y = previous_x - previous_k;
        while x > previous_x && y > previous_y {
            x -= 1;
            y -= 1;
            reversed.push(Op::Equal(a[x as usize]));
        }
        if x == previous_x {
            y -= 1;
            reversed.push(Op::Insert(b[y as usize]));
        } else {
            x -= 1;
            reversed.push(Op::Delete(a[x as usize]));
        }
        d -= 1;
    }
    while x > 0 && y > 0 {
        x -= 1;
        y -= 1;
        reversed.push(Op::Equal(a[x as usize]));
    }
    while x > 0 {
        x -= 1;
        reversed.push(Op::Delete(a[x as usize]));
    }
    while y > 0 {
        y -= 1;
        reversed.push(Op::Insert(b[y as usize]));
    }
    reversed.reverse();
    reversed
}
