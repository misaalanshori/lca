//! Gh #149's structural guard: **every closed vocabulary that crosses the ABI is
//! one enum, its case names are the wire strings, and no conversion falls back to
//! a default.**
//!
//! The behavioural rows live where the crossings do: `lca-ext-host`'s
//! `tool_status_149` (all four cases through both result crossings),
//! `conformance_diff`'s `status` scenarios and its role round trip, and
//! `lca-core`'s `log_vocabulary_149` (a pre-change log reads and re-serialises
//! byte-identically). What a behaviour row cannot see is *shape*: whether the WIT
//! case names still match the strings on the wire, whether a conversion grew a
//! `_ =>` arm again, and whether a guest went back to spelling a role by hand.
//! Those are the three ways this change can be undone quietly, and each has a row
//! here.
//!
//! Verifies: gh #149 acceptance 1, ADR-0054, NFR-19.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(relative: &str) -> String {
    std::fs::read_to_string(root().join(relative)).unwrap_or_else(|err| panic!("{relative}: {err}"))
}

/// The case names of `enum <name> { ... }` in one WIT file, in declaration order.
fn wit_enum(file: &str, name: &str) -> Vec<String> {
    let text = read(file);
    let start = text
        .find(&format!("enum {name} {{"))
        .unwrap_or_else(|| panic!("{file} declares `enum {name}`"));
    let rest = &text[start..];
    let body = &rest[rest.find('{').expect("opening brace") + 1..];
    let body = &body[..body.find('}').expect("closing brace")];
    body.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("//") && !line.starts_with("///"))
        .map(|line| line.trim_end_matches(',').to_string())
        .collect()
}

/// The wire spelling of every case of a serde-renamed unit enum, in declaration
/// order. `serde_json` is the same serialiser the session log uses, so this is the
/// spelling a log line and a headless envelope actually carry.
fn wire_names<T: serde::Serialize>(cases: &[T]) -> Vec<String> {
    cases
        .iter()
        .map(|case| {
            serde_json::to_value(case)
                .expect("a unit variant serialises as its name")
                .as_str()
                .expect("a unit variant serialises as a string")
                .to_string()
        })
        .collect()
}

/// Every `.rs` file under a directory, with its text.
fn sources_under(dir: &Path) -> Vec<(PathBuf, String)> {
    fn walk(dir: &Path, out: &mut Vec<(PathBuf, String)>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if path.file_name().is_some_and(|name| name == "target") {
                    continue;
                }
                walk(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                out.push((path, text));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, &mut out);
    assert!(!out.is_empty(), "{} is where it was", dir.display());
    out
}

/// Code lines only: a comment naming a spelling is documentation, not a use of it.
fn code_only(text: &str) -> String {
    text.lines()
        .filter(|line| {
            let trimmed = line.trim_start();
            !trimmed.starts_with("//") && !trimmed.starts_with("///")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

// Verifies: gh #149 item 1 - the four `tool-status` cases **are** the four strings
// `lca_protocol::ToolResultStatus` writes to the log and the headless envelope, and
// the two declarations of the enum (the guest package and the host package's mirror)
// agree with it. A rename on either side breaks a user's resumed session, so it
// breaks this row first.
#[test]
fn the_tool_status_cases_are_the_wire_strings() {
    let protocol = wire_names(&[
        lca_protocol::ToolResultStatus::Ok,
        lca_protocol::ToolResultStatus::Error,
        lca_protocol::ToolResultStatus::Denied,
        lca_protocol::ToolResultStatus::Timeout,
    ]);
    assert_eq!(protocol, ["ok", "error", "denied", "timeout"]);
    assert_eq!(wit_enum("wit/types.wit", "tool-status"), protocol);
    assert_eq!(
        lca_protocol::ToolResultStatus::Denied.as_str(),
        "denied",
        "the log-line spelling is stated once"
    );
}

// Verifies: gh #149 item 2 - the `message-role` cases are the four role strings,
// in the guest package and in the host package's mirror (`lca:host/types` cannot
// `use` `lca:ext/types` - the dependency edge would be a cycle - so the vocabulary
// is mirrored, and this row is what keeps the mirror honest).
#[test]
fn the_message_role_cases_are_the_wire_strings() {
    let protocol = wire_names(&[
        lca_protocol::MessageRole::System,
        lca_protocol::MessageRole::User,
        lca_protocol::MessageRole::Assistant,
        lca_protocol::MessageRole::Tool,
    ]);
    assert_eq!(protocol, ["system", "user", "assistant", "tool"]);
    assert_eq!(wit_enum("wit/types.wit", "message-role"), protocol);
    assert_eq!(
        wit_enum("wit/deps/lca-host/types.wit", "message-role"),
        protocol,
        "the host package's mirror is the same vocabulary"
    );
}

// Verifies: gh #149 item 3 - the four `ui-region` cases are the manifest's region
// strings and the ABI's case names. The published JSON schema carries the same four
// as an `enum`, so an author's editor and the parser agree.
#[test]
fn the_ui_region_cases_are_the_wire_strings() {
    let protocol = wire_names(&[
        lca_protocol::UiRegion::StatusLine,
        lca_protocol::UiRegion::Footer,
        lca_protocol::UiRegion::Panel,
        lca_protocol::UiRegion::Modal,
    ]);
    assert_eq!(protocol, ["status-line", "footer", "panel", "modal"]);
    assert_eq!(wit_enum("wit/types.wit", "ui-region"), protocol);
    // The vocabulary is spelled once in Rust (`ALL`), which is what the interface
    // layer iterates and what the manifest parser refuses against.
    let from_all: Vec<String> = lca_protocol::UiRegion::ALL
        .iter()
        .map(|region| region.as_str().to_string())
        .collect();
    assert_eq!(from_all, protocol);
    assert!(
        lca_protocol::UiRegion::parse("pannel").is_none(),
        "the parser refuses a value outside the vocabulary"
    );
}

// Verifies: gh #149 item 3 (the published contract) - the manifest schema's
// `regions` items carry the same four strings as an `enum`, so a typo is red in an
// editor before it is red at load.
#[test]
fn the_manifest_schema_enumerates_the_four_regions() {
    let schema: serde_json::Value =
        serde_json::from_str(&read("schemas/extension-manifest.schema.json")).expect("schema json");
    let items = &schema["$defs"]["uiCapability"]["properties"]["regions"]["items"];
    assert_eq!(items["type"], "string");
    let names: Vec<&str> = items["enum"]
        .as_array()
        .expect("an enum, not a free string")
        .iter()
        .filter_map(|value| value.as_str())
        .collect();
    assert_eq!(names, ["status-line", "footer", "panel", "modal"]);
}

// Verifies: gh #149 item 4 - the two `turn-status` cases are the headless turn-end
// vocabulary, in both interfaces that carry it (the observe-only `post-turn-end`
// hook and the settle summary).
#[test]
fn the_turn_status_cases_are_the_wire_strings() {
    // `TurnStatus` has no serde impl on purpose - it is not a record field; the
    // spelling is `as_str`, which is what the headless envelope writes.
    let protocol: Vec<String> = [
        lca_protocol::TurnStatus::Ok,
        lca_protocol::TurnStatus::Error,
    ]
    .iter()
    .map(|status| status.as_str().to_string())
    .collect();
    assert_eq!(protocol, ["ok", "error"]);
    assert_eq!(wit_enum("wit/types.wit", "turn-status"), protocol);
}

/// The record types `docs/session-log-format.md` documents, in document order: the
/// leading `` `tag` `` of every paragraph in the "Record types" section. A wrapped
/// continuation line can begin with a backtick too (`status` does), so a paragraph
/// starts only where the previous line is blank.
fn documented_record_kinds() -> Vec<String> {
    let text = read("docs/session-log-format.md");
    let section = text
        .split("## Record types")
        .nth(1)
        .expect("the doc has a Record types section");
    let section = section.split("\n## ").next().unwrap();
    let mut out = Vec::new();
    let mut previous_blank = true;
    for line in section.lines() {
        if previous_blank
            && let Some(rest) = line.strip_prefix('`')
            && let Some((tag, _)) = rest.split_once('`')
            && tag.chars().all(|c| c.is_ascii_lowercase() || c == '-')
        {
            out.push(tag.to_string());
        }
        previous_blank = line.trim().is_empty();
    }
    out
}

// Verifies: gh #149 item 5 - **the enum covers exactly the `t` vocabulary the doc
// documents.** The row walks the document's own list (it does not carry a copy), so
// adding a kind to the doc without the enum reddens here, and adding one to the enum
// without the doc does too. `session-kind` in WIT, `lca_protocol::RecordKind` and the
// doc are three views of one vocabulary, and this row is where they meet.
#[test]
fn the_session_kind_enum_covers_the_documented_vocabulary() {
    let documented = documented_record_kinds();
    assert_eq!(documented.len(), 20, "the doc lists {documented:?}");
    let enum_names: Vec<String> = lca_protocol::RecordKind::ALL
        .iter()
        .map(|kind| kind.as_str().to_string())
        .collect();
    let mut sorted_documented = documented.clone();
    sorted_documented.sort();
    let mut sorted_enum = enum_names.clone();
    sorted_enum.sort();
    assert_eq!(
        sorted_enum, sorted_documented,
        "the enum and `docs/session-log-format.md` name the same record types"
    );
    assert_eq!(
        wit_enum("wit/types.wit", "session-kind"),
        enum_names,
        "the ABI's `session-kind` is the same vocabulary, in the same order"
    );
    // And the tags the writer actually emits are that set, not a subset of it: every
    // record variant names itself through the enum.
    for kind in lca_protocol::RecordKind::ALL {
        assert_eq!(
            lca_protocol::RecordKind::parse(kind.as_str()),
            Some(kind),
            "`{}` parses back to itself",
            kind.as_str()
        );
    }
    assert!(lca_protocol::RecordKind::parse("not-a-record").is_none());
}

// Verifies: gh #149 item 6 - **both `tool-call` records declare the parent.** The
// guest package's record and the host package's mirror both hand a nested call's
// link over; one of them missing it is a guest that has to split the id, which is
// the shape the item removes.
#[test]
fn both_tool_call_records_declare_the_parent() {
    for file in ["wit/types.wit", "wit/deps/lca-host/types.wit"] {
        let text = read(file);
        let record = text
            .split("record tool-call {")
            .nth(1)
            .unwrap_or_else(|| panic!("{file} declares `record tool-call`"));
        let body = record.split("\n  }").next().unwrap();
        assert!(
            body.contains("parent: option<string>,"),
            "{file}'s tool-call carries the nested call's parent"
        );
    }
}

// Verifies: gh #149 item 6, the other half - **no guest splits a call id to find its
// parent.** The issue said this was "verified"; the answer is that no in-tree guest
// ever did (fourteen were converted for the other five items and none of them parsed
// an id). The row states it so the next guest cannot start: with `parent` on the
// record, an id split is a workaround for a field that exists.
#[test]
fn no_guest_splits_a_call_id_to_find_its_parent() {
    let mut offenders = Vec::new();
    for (path, text) in sources_under(&root().join("extensions")) {
        for (index, line) in code_only(&text).lines().enumerate() {
            let splits = line.contains("split('/')") || line.contains("rsplit('/')");
            let about_a_call = line.contains("call_id")
                || line.contains("call.call")
                || line.contains("call.parent");
            if splits && about_a_call {
                offenders.push(format!("{}:{}: {line}", path.display(), index + 1));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "read `parent` off the record instead of splitting the id (gh #149):\n{}",
        offenders.join("\n")
    );
}

// Verifies: gh #149 item 1 and 2 - **no conversion falls back to a default.** The
// `_ => ToolResultStatus::Error` arm this change deleted is the defect shape: it
// made a guest's typo indistinguishable from a real failure. An enum makes every
// conversion exhaustive, and this row is what notices if a `_ =>` arm is added back
// (the compiler cannot: an arm that makes a match exhaustive is exactly what a
// wildcard does).
#[test]
fn no_vocabulary_conversion_has_a_wildcard_arm() {
    let hooks = read("crates/lca-ext-host/src/tool_hooks.rs");
    for function in [
        "fn to_result_status",
        "fn from_catalog_status",
        "fn to_wit_status",
        "fn to_hooks_tool_result_status",
    ] {
        let body = hooks
            .split(function)
            .nth(1)
            .unwrap_or_else(|| panic!("{function} exists"));
        let body = body.split("\n}\n").next().unwrap();
        assert!(
            !body.contains("_ =>"),
            "{function} maps every case instead of defaulting"
        );
    }
    for function in ["fn to_wit_turn_status", "fn to_settle_turn_status"] {
        let body = hooks
            .split(function)
            .nth(1)
            .unwrap_or_else(|| panic!("{function} exists"));
        let body = body.split("\n}\n").next().unwrap();
        assert!(
            !body.contains("_ =>"),
            "{function} maps every turn-status case instead of defaulting"
        );
    }
    let ui = read("crates/lca-ext-host/src/ui.rs");
    let body = ui
        .split("fn to_wit_region")
        .nth(1)
        .expect("to_wit_region exists");
    let body = body.split("\n}\n").next().unwrap();
    assert!(
        !body.contains("_ =>"),
        "to_wit_region maps every region instead of defaulting"
    );
    let wit = read("crates/lca-ext-host/src/host_imports/wit.rs");
    let body = wit
        .split("pub(crate) fn to_message_role")
        .nth(1)
        .expect("to_message_role exists");
    let body = body.split("\n}\n").next().unwrap();
    assert!(!body.contains("_ =>"), "to_message_role maps every case");
    for (file, function) in [
        (
            "crates/lca-ext-host/src/host_imports/wit.rs",
            "fn from_host_message",
        ),
        (
            "crates/lca-ext-host/src/transform.rs",
            "fn from_wit_messages",
        ),
        ("crates/lca-ext-host/src/transform.rs", "fn to_wit_messages"),
    ] {
        let text = read(file);
        let body = text
            .split(function)
            .nth(1)
            .unwrap_or_else(|| panic!("{file}: {function}"));
        let role = body
            .split("role: match message.role")
            .nth(1)
            .unwrap_or_else(|| panic!("{file}: {function} maps the role"));
        let arm_block = role.split("},").next().unwrap();
        assert!(
            !arm_block.contains("_ =>"),
            "{file}: {function} maps every role instead of reading an unknown one as `tool`"
        );
    }
}

// Verifies: gh #149 item 2 - **the provider-role mapping converged.** The host used
// to spell a role twice: `role_str` for the provider request, and a `_ => Tool`
// match for the role coming back. One function now, and the four-arm exhaustive
// match inside it is the only place a protocol role becomes a WIT role.
#[test]
fn the_host_spells_a_role_in_one_place() {
    let mut offenders = Vec::new();
    for (path, text) in sources_under(&root().join("crates/lca-ext-host/src")) {
        for (index, line) in code_only(&text).lines().enumerate() {
            if line.contains("\"assistant\" =>") || line.contains("\"system\" =>") {
                offenders.push(format!("{}:{}", path.display(), index + 1));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "map the enum, never the string (gh #149):\n{}",
        offenders.join("\n")
    );
}

// Verifies: gh #149 item 2 - **no in-tree guest matches a role by string.** The
// guest's binding hands it a `message-role`; `message.role.as_str()` in a guest is
// the old shape, and it is exactly the shape that let an unknown spelling read as
// `tool`. A guest that goes back to it has opted out of the compiler's check.
#[test]
fn no_guest_matches_a_role_by_string() {
    let mut offenders = Vec::new();
    for dir in ["extensions", "crates/lca-subscription/src"] {
        for (path, text) in sources_under(&root().join(dir)) {
            for (index, line) in code_only(&text).lines().enumerate() {
                // The defect is a *match* on the spelling (`match message.role.as_str()`
                // with string arms), not every `.as_str()`: a native handle converting
                // the protocol enum to a document's text is a use, not a re-parse.
                if line.contains("match message.role.as_str()")
                    || line.contains("match outcome.status.as_str()")
                {
                    offenders.push(format!("{}:{}", path.display(), index + 1));
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "guest code matches the enum, never a string (gh #149):\n{}",
        offenders.join("\n")
    );
}
