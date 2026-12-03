//! The README's current-state facts drifted while the docs gate stayed green
//! (2026-12-03, found while priming; no issue number to name).
//!
//! Two claims a new reader meets first were stale:
//!
//! 1. the extension interface was **ABI 0.6** in three places while
//!    `crates/lca-ext-abi`'s `ABI_VERSION` and `wit/` are `0.7` (the 0.7 line
//!    opened on 2026-11-23), and
//! 2. the documentation table said **42 decision records, 0001–0043** while
//!    `docs/adr/` holds 55 records up to 0056.
//!
//! # Why these rows exist beside `scripts/docs-consistency.sh`
//!
//! The script is the gate; these rows are the same facts read a second,
//! independent way, so a failure names the fact instead of a grep's exit code.
//! The ABI rows compare against **the constant the host loads with**
//! (`lca_ext_abi::ABI_VERSION`), not against a literal, which is the property
//! the stale text violated: the document restated a number nothing derived.
//! The script reads that same constant out of `crates/lca-ext-abi/src/lib.rs`
//! with a grep, which is the only way a shell script can ask it.
//!
//! The ADR inventory is derived from the directory (`count`, highest number,
//! and the gaps between them), so adding a record moves the expected value
//! instead of breaking these rows.
//!
//! Verifies: the 2026-12-03 doc-drift finding.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failure.

use std::path::PathBuf;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(path: &str) -> String {
    std::fs::read_to_string(root().join(path)).unwrap_or_else(|err| panic!("read {path}: {err}"))
}

/// The ADR directory's own inventory: how many records, the highest number, and
/// the numbers missing between 1 and it (ADR-0020 is unused by design).
fn adr_inventory() -> (usize, u16, String) {
    let mut numbers: Vec<u16> = std::fs::read_dir(root().join("docs/adr"))
        .expect("docs/adr is in the tree")
        .flatten()
        .filter_map(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .get(..4)
                .and_then(|prefix| prefix.parse::<u16>().ok())
        })
        .collect();
    numbers.sort_unstable();
    let highest = *numbers.last().expect("at least one numbered ADR");
    let gaps: Vec<String> = (1..=highest)
        .filter(|number| !numbers.contains(number))
        .map(|number| format!("{number:04}"))
        .collect();
    (numbers.len(), highest, gaps.join(", "))
}

/// The spelled form of a count 0..99. The SRDD spells the count out ("Fifty-five
/// decisions"); the README states it in digits. Kept beside the row rather than
/// shared with the script: the two are independent readings of one fact.
fn spelled(count: usize) -> String {
    const UNITS: [&str; 20] = [
        "zero",
        "one",
        "two",
        "three",
        "four",
        "five",
        "six",
        "seven",
        "eight",
        "nine",
        "ten",
        "eleven",
        "twelve",
        "thirteen",
        "fourteen",
        "fifteen",
        "sixteen",
        "seventeen",
        "eighteen",
        "nineteen",
    ];
    const TENS: [&str; 10] = [
        "", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
    ];
    if count < 20 {
        UNITS[count].to_string()
    } else if count.is_multiple_of(10) {
        TENS[count / 10].to_string()
    } else {
        format!("{}-{}", TENS[count / 10], UNITS[count % 10])
    }
}

/// The README's documentation-table row, as `(count, highest, gaps)`.
fn readme_adr_row() -> (usize, u16, String) {
    let readme = read("README.md");
    let line = readme
        .lines()
        .find(|line| line.starts_with("| [`docs/adr/`](docs/adr/README.md) |"))
        .expect("README's documentation table still has the docs/adr row");
    let cell = line
        .split('|')
        .nth(2)
        .expect("the row has a description cell")
        .trim();
    let (count, rest) = cell
        .split_once(" decision records, ")
        .expect("the row states \"N decision records, 0001–NNNN (NNNN unused)\"");
    let (range, rest) = rest
        .split_once(' ')
        .expect("the range is followed by the unused-numbers note");
    let (_, highest) = range
        .split_once(['–', '-'])
        .expect("the range is written 0001–NNNN");
    let gaps = rest
        .trim_start()
        .strip_prefix('(')
        .and_then(|note| note.split_once(" unused)"))
        .map(|(gaps, _)| gaps.to_string())
        .expect("the note is written \"(NNNN unused)\"");
    (
        count.trim().parse().expect("the count is a number"),
        highest.trim().parse().expect("the range end is a number"),
        gaps,
    )
}

// Verifies: the 2026-12-03 finding - **the README's ADR inventory is the
// directory's.** The row said 42 records up to 0043 for thirteen records after
// that, because nothing read the sentence.
#[test]
fn the_readme_states_the_adr_inventory_the_directory_holds() {
    let (count, highest, gaps) = adr_inventory();
    let (claimed_count, claimed_highest, claimed_gaps) = readme_adr_row();
    assert_eq!(
        claimed_count, count,
        "README claims {claimed_count} decision records, docs/adr holds {count}"
    );
    assert_eq!(
        claimed_highest, highest,
        "README's range ends at {claimed_highest:04}, the highest record is {highest:04}"
    );
    assert_eq!(
        claimed_gaps, gaps,
        "README names the unused records as ({claimed_gaps}), the directory's gaps are ({gaps})"
    );
}

// Verifies: the 2026-12-03 finding - **the SRDD's opening sentence is the
// directory's too.** It was correct when the README was not, which is the
// reason to pin both: one document being right is not a rule.
#[test]
fn the_srdd_states_the_adr_inventory_the_directory_holds() {
    let (count, highest, gaps) = adr_inventory();
    let srdd = read("docs/lca-srdd.md");
    let lowered = srdd.to_lowercase();
    assert!(
        lowered.contains(&format!("{} decisions", spelled(count))),
        "the SRDD does not name the ADR count as \"{} decisions\"",
        spelled(count)
    );
    assert!(
        srdd.contains(&format!("0001 through {highest:04}")),
        "the SRDD does not name the ADR range as \"0001 through {highest:04}\""
    );
    assert!(
        srdd.contains(&format!("({gaps} is unused)")),
        "the SRDD does not name the unused records as \"({gaps} is unused)\""
    );
}

/// Every `abi 0.N` / `abi-0.N` / `abi = "0.N"` / `@0.N.x` claim on one line,
/// flattened past markdown emphasis and code ticks so the token shape is the
/// only thing that matters.
fn abi_line_claims(line: &str) -> Vec<String> {
    let flat: String = line.chars().filter(|c| *c != '*' && *c != '`').collect();
    let lowered = flat.to_lowercase();
    let mut claims = Vec::new();
    for marker in ["abi 0.", "abi-0.", "abi = \"0.", "@0."] {
        let mut from = 0;
        while let Some(offset) = lowered[from..].find(marker) {
            let start = from + offset + marker.len();
            let minor: String = lowered[start..]
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            if !minor.is_empty() {
                claims.push(format!("0.{minor}"));
            }
            from = start + minor.len().max(1);
        }
    }
    claims
}

/// A line that is a historical record by construction: it names a *product*
/// release (`lca 0.6.x` is the product line, not the ABI line) or it is a dated
/// annotation. The same two exemptions the script's net applies, for the same
/// reason: without them the sentence that correctly says "`lca 0.6.x` ships
/// `abi 0.7`" reads as a contradiction.
fn historical(line: &str) -> bool {
    line.contains("lca 0.")
        || ["Annotated ", "Amended ", "Frozen ", "Recorded "]
            .iter()
            .any(|marker| line.contains(marker))
}

/// The three documents that state the *current* line. `docs/abi-versioning.md`
/// is deliberately absent: it is the dated record, and its annotations name old
/// lines on purpose. Its one current-state paragraph is asserted below.
const CURRENT_STATE_DOCS: [&str; 3] = ["README.md", "docs/lca-srdd.md", "docs/release-policy.md"];

// Verifies: the 2026-12-03 finding - **no current-state sentence in the three
// documents names an ABI line other than the constant's.** This is the general
// net; the shapes below are the ones it cannot see because the number stands
// alone.
#[test]
fn no_current_state_document_names_a_stale_abi_line() {
    let current = lca_ext_abi::ABI_VERSION;
    let mut stale = Vec::new();
    for path in CURRENT_STATE_DOCS {
        for (index, line) in read(path).lines().enumerate() {
            if historical(line) {
                continue;
            }
            for claim in abi_line_claims(line) {
                if claim != current {
                    stale.push(format!("{path}:{}: {claim} ({line})", index + 1));
                }
            }
        }
    }
    assert!(
        stale.is_empty(),
        "these sentences name an ABI line other than {current}:\n{}",
        stale.join("\n")
    );
}

// Verifies: the 2026-12-03 finding - **the README's three ABI sentences name
// the constant.** The general net above cannot check "currently `0.7`" (no
// "ABI" token beside the number) or "`WIT ABI `0.7`" (a code tick between the
// token and the digits), and those are two of the three that drifted.
#[test]
fn the_readme_states_the_current_abi_line() {
    let line = lca_ext_abi::ABI_VERSION;
    let readme = read("README.md");
    for sentence in [
        format!("versioned as the ABI line (currently `{line}`)"),
        format!("extension ABI **{line}**"),
        format!("WIT ABI `{line}`"),
        format!("ABI-line tag (`abi-{line}`)"),
    ] {
        assert!(
            readme.contains(&sentence),
            "README.md no longer states \"{sentence}\" (the current line is {line})"
        );
    }
}

// Verifies: the 2026-12-03 finding - **every manifest example in the SRDD and
// the release policy's product-line sentence name the constant.** The SRDD's
// examples are what an extension author copies; the release policy is where the
// product line and the ABI line are stated in one sentence, which is exactly
// the sentence a naive scan reads as a contradiction.
#[test]
fn the_srdd_examples_and_the_release_policy_name_the_current_abi_line() {
    let line = lca_ext_abi::ABI_VERSION;
    let srdd = read("docs/lca-srdd.md");
    let mut declared = 0;
    let mut rest = srdd.as_str();
    while let Some(offset) = rest.find("abi = \"") {
        rest = &rest[offset + "abi = \"".len()..];
        let end = rest.find('"').expect("the abi value closes");
        assert_eq!(
            &rest[..end],
            line,
            "an SRDD manifest example declares abi = \"{}\", the host is {line}",
            &rest[..end]
        );
        declared += 1;
    }
    assert!(
        declared >= 2,
        "the SRDD still carries its provider and local-server manifest examples ({declared} found)"
    );
    let policy = read("docs/release-policy.md");
    assert!(
        policy.contains(&format!("ships `abi {line}`")),
        "docs/release-policy.md no longer states \"ships `abi {line}`\""
    );
}

// Verifies: the 2026-12-03 finding - **the ABI policy's one current-state
// paragraph names the constant.** It is the paragraph an author reads to learn
// which line is live; its annotations are historical and stay as written.
#[test]
fn the_abi_policy_current_state_paragraph_names_the_current_line() {
    let line = lca_ext_abi::ABI_VERSION;
    let policy = read("docs/abi-versioning.md");
    for sentence in [
        format!("the live train (`{line}` at this release)"),
        format!("registry tag for this line is `abi-{line}`"),
    ] {
        assert!(
            policy.contains(&sentence),
            "docs/abi-versioning.md no longer states \"{sentence}\" (the current line is {line})"
        );
    }
}

// Verifies: the 2026-12-03 finding - **the gate derives the line, it does not
// carry one.** A check that hard-coded `0.7` would go stale exactly like the
// README did, and would then agree with a stale document.
#[test]
fn the_drift_net_reads_the_abi_line_from_the_constant() {
    let script = read("scripts/docs-consistency.sh");
    assert!(
        script.contains("crates/lca-ext-abi/src/lib.rs"),
        "the net must read ABI_VERSION from the crate that defines it"
    );
    assert!(
        script.contains("ABI_VERSION"),
        "the net must name the constant it derives the line from"
    );
    assert!(
        !script.contains(&format!("abi_line=\"{}\"", lca_ext_abi::ABI_VERSION)),
        "the net must not hard-code the current line: {}",
        lca_ext_abi::ABI_VERSION
    );
}
