//! Atomic multi-file `*** Begin Patch` envelopes (gh #223).
//!
//! One tool call carries a whole refactoring: `*** Add File: <path>`,
//! `*** Update File: <path>` (with `@@` section anchors and `-`/`+`/` `
//! hunk lines), and `*** Delete File: <path>` between `*** Begin Patch`
//! and `*** End Patch`. Every operation is parsed, path-checked, read,
//! and verified in memory before anything is written; a single failing
//! hunk or refused path leaves every file on disk untouched.
//!
//! The envelope grammar is strict on purpose: an unknown `***` directive
//! (`*** Move to:` included), an Add over an existing path, a Delete of
//! a missing path, and a hunk whose context/removed lines do not match the
//! file all refuse by name instead of guessing. The one honest limit is
//! the commit itself: the `fs` capability writes one file at a time, so a
//! write that fails partway through the commit is rolled back
//! best-effort, and the error says exactly that.
//!
//! Lines are matched exactly, not by content hash. CRLF files keep
//! their own separator for inserted lines, a UTF-8 BOM is preserved, and an
//! unterminated final line stays unterminated unless the edit adds lines
//! after it.
//!
//! # Unsafe-code exemption
//!
//! The `wasm32` half carries generated `wit-bindgen` export shims; the
//! module holds the allowance.

#![deny(unsafe_code)]

use std::collections::HashMap;

/// The manifest this form ships with (single source for
/// [`manifest_grants`]; a test keeps them in step).
pub const MANIFEST: &str = include_str!("../extension.toml");

/// The grants the manifest declares: read-write on the workspace, which
/// is where the patched files live - nothing else.
#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::expect_used)] // the extension's own literal manifest patterns are valid by construction.
pub fn manifest_grants() -> lca_tools::CapabilityGrants {
    lca_tools::CapabilityGrants {
        fs: vec![
            lca_permissions::ScopeGrant::parse("workspace", lca_permissions::FsMode::ReadWrite)
                .expect("the manifest's own scope parses"),
        ],
        fs_declared: true,
        ..Default::default()
    }
}

/// One hunk line: context is kept, `-` removed, `+` added.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HunkLine {
    /// A line that must match and stays in the result.
    Context(String),
    /// A line that must match and is removed.
    Remove(String),
    /// A line inserted at this position.
    Add(String),
}

/// One contiguous update hunk: an optional `@@` anchor line and its lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    /// The exact line after `@@` to start searching from, when present.
    pub anchor: Option<String>,
    /// The context, removed, and added lines in envelope order.
    pub lines: Vec<HunkLine>,
}

/// One parsed operation from the envelope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatchOp {
    /// Create a file that must not already exist.
    Add {
        /// Workspace-relative path.
        path: String,
        /// File lines without their `+` markers.
        lines: Vec<String>,
    },
    /// Update an existing file with one or more exact-match hunks.
    Update {
        /// Workspace-relative path.
        path: String,
        /// Hunks applied in envelope order.
        hunks: Vec<Hunk>,
    },
    /// Delete an existing file.
    Delete {
        /// Workspace-relative path.
        path: String,
    },
}

impl PatchOp {
    /// The path this operation targets.
    pub fn path(&self) -> &str {
        match self {
            PatchOp::Add { path, .. } | PatchOp::Update { path, .. } | PatchOp::Delete { path } => {
                path
            }
        }
    }
}

/// Why a patch path cannot be used before any file is touched.
///
/// The host's scope resolution refuses these too, but refusing them here
/// keeps a whole envelope from being rejected one operation at a time and
/// names the rule in the extension's own words.
fn validate_path(path: &str) -> Result<(), String> {
    if path.is_empty() {
        return Err("a patch path is required".to_string());
    }
    if path.contains('\0') {
        return Err(format!("path `{path}` contains a NUL byte; refused"));
    }
    let absolute_drive = {
        let bytes = path.as_bytes();
        bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
    };
    if path.starts_with('/') || path.starts_with('\\') || absolute_drive {
        return Err(format!(
            "path `{path}` is absolute; patch paths must be relative to the workspace"
        ));
    }
    if path.split(['/', '\\']).any(|segment| segment == "..") {
        return Err(format!(
            "path `{path}` contains `..`; patch paths must stay inside the workspace"
        ));
    }
    Ok(())
}

fn trimmed(line: &str) -> &str {
    line.strip_suffix('\r').unwrap_or(line)
}

/// Parse one patch envelope into ordered operations.
///
/// Refuses with a message naming the missing marker, unknown directive,
/// path, or malformed line. No filesystem access happens here; every path
/// is validated before the caller reads anything.
pub fn parse_envelope(text: &str) -> Result<Vec<PatchOp>, String> {
    let raw: Vec<&str> = text.split('\n').map(trimmed).collect();
    let Some(first) = raw.iter().position(|line| !line.is_empty()) else {
        return Err(
            "the patch envelope is empty; it must start with `*** Begin Patch`".to_string(),
        );
    };
    if raw[first] != "*** Begin Patch" {
        return Err(format!(
            "the patch envelope must start with `*** Begin Patch` (found `{}`)",
            raw[first]
        ));
    }
    let Some(last) = raw.iter().rposition(|line| !line.is_empty()) else {
        return Err("the patch envelope is empty; it must end with `*** End Patch`".to_string());
    };
    if raw[last] != "*** End Patch" {
        return Err(format!(
            "the patch envelope must end with `*** End Patch` (found `{}`)",
            raw[last]
        ));
    }
    if last <= first {
        return Err("the patch envelope has no content between its markers".to_string());
    }
    let body = &raw[first + 1..last];
    let mut ops: Vec<PatchOp> = Vec::new();
    let mut i = 0;
    while i < body.len() {
        let line = body[i];
        let line_no = first + 1 + i + 1;
        if line.is_empty() {
            i += 1;
            continue;
        }
        if line.starts_with("*** Move to:") {
            return Err(format!(
                "line {line_no}: `*** Move to:` (rename/move) is not supported; patch applies Add, Update and Delete only - add the new path and delete the old one"
            ));
        }
        if let Some(rest) = line.strip_prefix("*** Add File:") {
            let path = rest.trim().to_string();
            if let Err(reason) = validate_path(&path) {
                return Err(format!("line {line_no}: Add File: {reason}"));
            }
            i += 1;
            let mut lines_out = Vec::new();
            while i < body.len() {
                let entry = body[i];
                if entry.is_empty() {
                    i += 1;
                    continue;
                }
                if entry.starts_with("*** ") {
                    break;
                }
                let Some(content) = entry.strip_prefix('+') else {
                    return Err(format!(
                        "Add File {path}: line {} must start with `+`, found `{entry}`",
                        first + 1 + i + 1
                    ));
                };
                lines_out.push(content.to_string());
                i += 1;
            }
            ops.push(PatchOp::Add {
                path,
                lines: lines_out,
            });
            continue;
        }
        if let Some(rest) = line.strip_prefix("*** Update File:") {
            let path = rest.trim().to_string();
            if let Err(reason) = validate_path(&path) {
                return Err(format!("line {line_no}: Update File: {reason}"));
            }
            i += 1;
            let mut hunks: Vec<Hunk> = Vec::new();
            let mut current: Option<Hunk> = None;
            while i < body.len() {
                let entry = body[i];
                let entry_no = first + 1 + i + 1;
                if entry.is_empty() {
                    i += 1;
                    continue;
                }
                if entry.starts_with("*** Move to:") {
                    return Err(format!(
                        "line {entry_no}: `*** Move to:` (rename/move) is not supported; patch applies Add, Update and Delete only - add the new path and delete the old one"
                    ));
                }
                if entry.starts_with("*** ") {
                    break;
                }
                if entry == "@@" || entry.starts_with("@@ ") {
                    if let Some(hunk) = current.take() {
                        if hunk.lines.is_empty() {
                            return Err(format!(
                                "Update File {path}: hunk {} has no hunk lines",
                                hunks.len() + 1
                            ));
                        }
                        hunks.push(hunk);
                    }
                    let anchor_text = entry
                        .strip_prefix("@@ ")
                        .map(|rest| rest.trim_end())
                        .unwrap_or("");
                    let anchor = (!anchor_text.is_empty()).then(|| anchor_text.to_string());
                    current = Some(Hunk {
                        anchor,
                        lines: Vec::new(),
                    });
                    i += 1;
                    continue;
                }
                let Some(prefix) = entry.chars().next() else {
                    return Err(format!(
                        "Update File {path}: line {entry_no} is not a hunk line"
                    ));
                };
                let text = &entry[prefix.len_utf8()..];
                let hunk_line = match prefix {
                    ' ' => HunkLine::Context(text.to_string()),
                    '-' => HunkLine::Remove(text.to_string()),
                    '+' => HunkLine::Add(text.to_string()),
                    _ => {
                        return Err(format!(
                            "Update File {path}: line {entry_no} is not a hunk line (must start with ' ', '-', or '+')"
                        ));
                    }
                };
                let hunk = current.get_or_insert_with(|| Hunk {
                    anchor: None,
                    lines: Vec::new(),
                });
                hunk.lines.push(hunk_line);
                i += 1;
            }
            if let Some(hunk) = current {
                if hunk.lines.is_empty() {
                    return Err(format!(
                        "Update File {path}: hunk {} has no hunk lines",
                        hunks.len() + 1
                    ));
                }
                hunks.push(hunk);
            }
            if hunks.is_empty() {
                return Err(format!(
                    "Update File {path}: an Update operation needs at least one hunk"
                ));
            }
            ops.push(PatchOp::Update { path, hunks });
            continue;
        }
        if let Some(rest) = line.strip_prefix("*** Delete File:") {
            let path = rest.trim().to_string();
            if let Err(reason) = validate_path(&path) {
                return Err(format!("line {line_no}: Delete File: {reason}"));
            }
            i += 1;
            while i < body.len() {
                let entry = body[i];
                if entry.is_empty() {
                    i += 1;
                    continue;
                }
                if entry.starts_with("*** ") {
                    break;
                }
                return Err(format!(
                    "Delete File {path}: line {} carries content; a Delete operation takes no body lines",
                    first + 1 + i + 1
                ));
            }
            ops.push(PatchOp::Delete { path });
            continue;
        }
        if line.starts_with("*** ") {
            return Err(format!(
                "unknown patch directive at line {line_no}: `{line}`; the supported directives are `*** Add File:`, `*** Update File:` and `*** Delete File:`"
            ));
        }
        return Err(format!(
            "line {line_no}: expected a patch directive, found `{line}`"
        ));
    }
    if ops.is_empty() {
        return Err("the patch envelope contains no operations".to_string());
    }
    Ok(ops)
}

/// One file line with its own ending preserved.
struct Line {
    body: String,
    ending: String,
}

fn split_ending(line: &str) -> (&str, &str) {
    if let Some(body) = line.strip_suffix("\r\n") {
        (body, "\r\n")
    } else if let Some(body) = line.strip_suffix('\n') {
        (body, "\n")
    } else {
        (line, "")
    }
}

fn split_lines(text: &str) -> Vec<Line> {
    text.split_inclusive('\n')
        .map(|line| {
            let (body, ending) = split_ending(line);
            Line {
                body: body.to_string(),
                ending: ending.to_string(),
            }
        })
        .collect()
}

fn separator_of(lines: &[Line]) -> String {
    for line in lines {
        if line.ending == "\r\n" {
            return "\r\n".to_string();
        }
        if line.ending == "\n" {
            return "\n".to_string();
        }
    }
    "\n".to_string()
}

fn find_block(lines: &[Line], old_lines: &[&str], start: usize) -> Option<usize> {
    if old_lines.is_empty() || start >= lines.len() {
        return None;
    }
    let last_start = lines.len().saturating_sub(old_lines.len());
    (start..=last_start).find(|&index| {
        old_lines
            .iter()
            .enumerate()
            .all(|(offset, expected)| lines[index + offset].body == *expected)
    })
}

fn apply_hunks(text: &str, hunks: &[Hunk]) -> Result<String, String> {
    // A UTF-8 BOM is preserved outside the matched text, like hash-edit: the
    // model should not have to quote it, and a rewrite must not drop it.
    let (bom, body_text) = text
        .strip_prefix('\u{feff}')
        .map_or(("", text), |rest| ("\u{feff}", rest));
    let mut lines = split_lines(body_text);
    let terminated = body_text.ends_with('\n');
    let separator = separator_of(&lines);
    let mut cursor = 0usize;
    for (index, hunk) in hunks.iter().enumerate() {
        let number = index + 1;
        let mut old_lines: Vec<&str> = Vec::new();
        let mut new_lines: Vec<&str> = Vec::new();
        for line in &hunk.lines {
            match line {
                HunkLine::Context(value) => {
                    old_lines.push(value);
                    new_lines.push(value);
                }
                HunkLine::Remove(value) => old_lines.push(value),
                HunkLine::Add(value) => new_lines.push(value),
            }
        }
        let (search_start, insert_position) = match &hunk.anchor {
            Some(anchor) => {
                let Some(found) = (cursor..lines.len()).find(|&i| lines[i].body == *anchor) else {
                    return Err(format!(
                        "hunk {number}: the `@@ {anchor}` anchor line was not found at or after line {}",
                        cursor + 1
                    ));
                };
                if old_lines.is_empty() {
                    (found, Some(found + 1))
                } else {
                    (found, None)
                }
            }
            None => (cursor, None),
        };
        let (start, end) = if old_lines.is_empty() {
            let Some(position) = insert_position else {
                return Err(format!(
                    "hunk {number}: a pure insertion needs a `@@ <anchor>` line to say where it goes"
                ));
            };
            (position, position)
        } else {
            let Some(found) = find_block(&lines, &old_lines, search_start) else {
                return Err(format!(
                    "hunk {number}: the hunk's context/removed lines do not match the file (expected `{}` starting at or after line {})",
                    old_lines.first().copied().unwrap_or(""),
                    search_start + 1
                ));
            };
            (found, found + old_lines.len())
        };
        if start == lines.len()
            && !new_lines.is_empty()
            && let Some(previous) = lines.last_mut()
            && previous.ending.is_empty()
        {
            previous.ending = separator.clone();
        }
        let has_after = end < lines.len();
        let replacement: Vec<Line> = new_lines
            .iter()
            .enumerate()
            .map(|(position, body)| {
                let is_last = position + 1 == new_lines.len();
                let ending = if !is_last || has_after || terminated {
                    separator.clone()
                } else {
                    String::new()
                };
                Line {
                    body: (*body).to_string(),
                    ending,
                }
            })
            .collect();
        lines.splice(start..end, replacement);
        cursor = start + new_lines.len();
    }
    let mut out = String::with_capacity(text.len());
    out.push_str(bom);
    for line in lines {
        out.push_str(&line.body);
        out.push_str(&line.ending);
    }
    Ok(out)
}

/// The filesystem view the tool needs: read, write, and delete through
/// the `fs` capability, so neither delivery mode reaches around it.
pub trait PatchFs: Send + Sync {
    /// One file's bytes; `None` when it does not exist.
    fn read(&self, path: &str) -> Result<Option<Vec<u8>>, String>;
    /// Replace or create one file's bytes.
    fn write(&self, path: &str, bytes: &[u8]) -> Result<(), String>;
    /// Remove one existing file.
    fn delete(&self, path: &str) -> Result<(), String>;
}

struct Virtual {
    original: HashMap<String, Option<Vec<u8>>>,
    current: HashMap<String, Option<Vec<u8>>>,
    order: Vec<String>,
}

impl Virtual {
    fn new() -> Virtual {
        Virtual {
            original: HashMap::new(),
            current: HashMap::new(),
            order: Vec::new(),
        }
    }

    fn load(&mut self, fs: &dyn PatchFs, path: &str) -> Result<(), String> {
        if self.current.contains_key(path) {
            return Ok(());
        }
        let bytes = fs.read(path)?;
        self.original.insert(path.to_string(), bytes.clone());
        self.current.insert(path.to_string(), bytes);
        self.order.push(path.to_string());
        Ok(())
    }
}

fn rollback(fs: &dyn PatchFs, applied: &[(String, Option<Vec<u8>>)]) -> Vec<String> {
    let mut failures = Vec::new();
    for (path, original) in applied.iter().rev() {
        let result = match original {
            Some(bytes) => fs.write(path, bytes),
            None => fs.delete(path),
        };
        if let Err(err) = result {
            failures.push(format!("{path} ({err})"));
        }
    }
    failures
}

fn commit_failure(
    action: &str,
    path: &str,
    err: &str,
    applied: usize,
    rollback_failures: &[String],
) -> String {
    let restored = if applied == 0 {
        "no earlier files had been changed".to_string()
    } else if rollback_failures.is_empty() {
        format!("rollback restored the {applied} earlier changed file(s) (best effort)")
    } else {
        format!(
            "best-effort rollback failed to restore: {}",
            rollback_failures.join(", ")
        )
    };
    format!(
        "Failed to {action} {path}: {err}. The all-or-nothing guarantee covers validation; a mid-commit failure is rolled back best-effort and is not atomic across files: {restored}."
    )
}

/// Apply one envelope atomically: parse, validate, read, verify, then
/// write. Returns one summary line per operation (`A <path>`, `M <path>`,
/// `D <path>`) on success, and a named error on failure.
pub fn run_patch(fs: &dyn PatchFs, envelope: &str) -> Result<String, String> {
    let ops = parse_envelope(envelope)?;
    let mut state = Virtual::new();
    let mut summary: Vec<String> = Vec::with_capacity(ops.len());
    for op in &ops {
        match op {
            PatchOp::Add { path, lines } => {
                state
                    .load(fs, path)
                    .map_err(|err| format!("Add File {path}: {err}"))?;
                if state.current.get(path).is_some_and(Option::is_some) {
                    return Err(format!(
                        "Add File {path}: the file already exists; use Update File or delete it first"
                    ));
                }
                let mut bytes = Vec::new();
                if !lines.is_empty() {
                    bytes.extend_from_slice(lines.join("\n").as_bytes());
                    bytes.push(b'\n');
                }
                state.current.insert(path.clone(), Some(bytes));
                summary.push(format!("A {path}"));
            }
            PatchOp::Update { path, hunks } => {
                state
                    .load(fs, path)
                    .map_err(|err| format!("Update File {path}: {err}"))?;
                let Some(Some(original)) = state.current.get(path) else {
                    return Err(format!("Update File {path}: the file does not exist"));
                };
                let text = std::str::from_utf8(original).map_err(|_| {
                    format!("Update File {path}: the file is not UTF-8; patch does not edit binary files")
                })?;
                let updated =
                    apply_hunks(text, hunks).map_err(|err| format!("Update File {path}: {err}"))?;
                state
                    .current
                    .insert(path.clone(), Some(updated.into_bytes()));
                summary.push(format!("M {path}"));
            }
            PatchOp::Delete { path } => {
                state
                    .load(fs, path)
                    .map_err(|err| format!("Delete File {path}: {err}"))?;
                if !state.current.get(path).is_some_and(Option::is_some) {
                    return Err(format!("Delete File {path}: the file does not exist"));
                }
                state.current.insert(path.clone(), None);
                summary.push(format!("D {path}"));
            }
        }
    }
    let mut applied: Vec<(String, Option<Vec<u8>>)> = Vec::new();
    for path in &state.order {
        let final_bytes = state.current.get(path).cloned().flatten();
        let original = state.original.get(path).cloned().flatten();
        match (original.as_ref(), final_bytes.as_ref()) {
            (Some(a), Some(b)) if a == b => continue,
            (None, None) => continue,
            (_, Some(bytes)) => {
                if let Err(err) = fs.write(path, bytes) {
                    let failures = rollback(fs, &applied);
                    return Err(commit_failure(
                        "write",
                        path,
                        &err,
                        applied.len(),
                        &failures,
                    ));
                }
                applied.push((path.clone(), original));
            }
            (Some(_), None) => {
                if let Err(err) = fs.delete(path) {
                    let failures = rollback(fs, &applied);
                    return Err(commit_failure(
                        "delete",
                        path,
                        &err,
                        applied.len(),
                        &failures,
                    ));
                }
                applied.push((path.clone(), original));
            }
        }
    }
    Ok(summary.join("\n"))
}

/// Parse the tool's arguments: one `patch_text` string (the envelope).
pub fn parse_patch_args(json: &str) -> Result<String, String> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|err| format!("arguments are not JSON: {err}"))?;
    let text = value
        .get("patch_text")
        .or_else(|| value.get("patchText"))
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| {
            "the patch tool needs a `patch_text` string containing a `*** Begin Patch` envelope"
                .to_string()
        })?;
    Ok(text.to_string())
}

/// The `patch` tool spec the model sees (shared by both delivery modes).
pub fn patch_tool_spec() -> lca_protocol::ToolSpec {
    lca_protocol::ToolSpec {
        name: "patch".to_string(),
        description: "Apply an atomic multi-file patch envelope (*** Begin Patch ... *** End Patch) with *** Add File:, *** Update File: (@@ anchors, ' '/-/+ hunk lines) and *** Delete File:. Validates every hunk before writing; refuses on mismatch instead of guessing."
            .to_string(),
        parameters: serde_json::json!({
            "type": "object",
            "properties": {
                "patch_text": {
                    "type": "string",
                    "description": "The complete patch envelope, beginning with `*** Begin Patch` and ending with `*** End Patch`."
                }
            },
            "required": ["patch_text"]
        }),
        output_schema: None,
        exposure: lca_protocol::ToolExposure::Direct,
        namespace: None,
        annotations: None,
        extras: Default::default(),
    }
}

// ---------------------------------------------------------------------------
// Native delivery mode
// ---------------------------------------------------------------------------

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::*;
    use std::sync::Arc;

    use lca_ext_abi::{DeliveryMode, DispatchFuture, ExtensionDispatch, World};
    use lca_protocol::DispatchError;

    impl PatchFs for lca_tools::Capabilities {
        fn read(&self, path: &str) -> Result<Option<Vec<u8>>, String> {
            match self.fs_read("workspace", path) {
                Ok(bytes) => Ok(Some(bytes)),
                Err(lca_protocol::CapabilityError::NotFound(_)) => Ok(None),
                Err(err) => Err(err.to_string()),
            }
        }

        fn write(&self, path: &str, bytes: &[u8]) -> Result<(), String> {
            self.fs_write("workspace", path, bytes)
                .map_err(|err| err.to_string())
        }

        fn delete(&self, path: &str) -> Result<(), String> {
            self.fs_delete("workspace", path)
                .map_err(|err| err.to_string())
        }
    }

    /// The native handle.
    pub struct Patch {
        cap: Arc<lca_tools::Capabilities>,
    }

    impl Patch {
        /// Build from the engine whose manifest grants carry workspace
        /// read-write.
        pub fn new(cap: Arc<lca_tools::Capabilities>) -> Patch {
            Patch { cap }
        }
    }

    impl ExtensionDispatch for Patch {
        fn name(&self) -> &str {
            "patch"
        }

        fn delivery(&self) -> DeliveryMode {
            DeliveryMode::Native
        }

        fn worlds(&self) -> Vec<World> {
            vec![World::Tool]
        }

        fn tool_specs(&self) -> Result<Vec<lca_protocol::ToolSpec>, DispatchError> {
            Ok(vec![patch_tool_spec()])
        }

        fn execute_tool<'a>(
            &'a self,
            call: &'a lca_protocol::ToolCall,
        ) -> DispatchFuture<'a, Result<lca_protocol::ToolResult, DispatchError>> {
            let cap = self.cap.clone();
            let arguments = call.arguments.clone();
            let call_id = call.call_id.clone();
            Box::pin(async move {
                let outcome = parse_patch_args(&arguments)
                    .and_then(|envelope| run_patch(cap.as_ref(), &envelope));
                let (status, content) = match outcome {
                    Ok(report) => (lca_protocol::ToolResultStatus::Ok, report),
                    Err(reason) => (lca_protocol::ToolResultStatus::Error, reason),
                };
                Ok(lca_protocol::ToolResult {
                    call_id,
                    status,
                    content,
                    truncated: false,
                    exit_code: None,
                    full_output_path: None,
                    nested: Vec::new(),
                    duration_ms: None,
                    images: Vec::new(),
                    extras: Default::default(),
                })
            })
        }

        fn command_specs(&self) -> Result<Vec<lca_protocol::CommandSpec>, DispatchError> {
            Ok(Vec::new())
        }

        fn invoke_command(
            &self,
            _name: &str,
            _argument: &str,
        ) -> Result<Vec<lca_protocol::CommandEffect>, DispatchError> {
            Ok(vec![lca_protocol::CommandEffect::None])
        }

        fn transform_messages(
            &self,
            _messages: Vec<lca_protocol::ChatMessage>,
        ) -> DispatchFuture<
            'static,
            Result<Result<Vec<lca_protocol::ChatMessage>, String>, DispatchError>,
        > {
            Box::pin(std::future::ready(Err(DispatchError::MissingWorld {
                extension: "patch".to_string(),
                world: "context-transform",
            })))
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::Patch;

// ---------------------------------------------------------------------------
// WASM delivery mode: the tool world behind the host's fs imports
// ---------------------------------------------------------------------------

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims
mod wasm_mode {
    wit_bindgen::generate!({
        path: "../../wit",
        world: "tool",
        export_macro_name: "export_patch",
        with: {
            "lca:host/session-turns@0.7.0": generate,
            "lca:host/types@0.7.0": generate,
            "lca:host/log@0.7.0": generate,
            "lca:host/fs@0.7.0": generate,
            "lca:host/process@0.7.0": generate,
            "lca:host/pty@0.7.0": generate,
            "lca:host/ui-dialogs@0.7.0": generate,
            "lca:host/tools@0.7.0": generate,
            "lca:host/resources@0.7.0": generate,
            "lca:host/state@0.7.0": generate,
            "lca:host/net@0.7.0": generate,
            "lca:host/trust@0.7.0": generate,
    },
    });

    use exports::lca::ext::execute::{Guest as ExecuteTrait, ToolResult as WasmResult};
    use exports::lca::ext::tool_schema::{Guest as SchemaGuest, Schema};
    use lca::ext::types::ToolCall;
    use lca::ext::types::ToolStatus;
    use lca::host::fs;

    fn fs_error(err: fs::Error) -> String {
        match err {
            fs::Error::Permission(detail) => format!("permission denied: {detail}"),
            fs::Error::NotGranted(detail) => format!("not granted: {detail}"),
            fs::Error::NotFound(detail) => format!("not found: {detail}"),
            fs::Error::Io(detail) => format!("i/o error: {detail}"),
            fs::Error::Invalid(detail) => format!("invalid argument: {detail}"),
        }
    }

    struct GuestFs;

    impl super::PatchFs for GuestFs {
        fn read(&self, path: &str) -> Result<Option<Vec<u8>>, String> {
            match fs::read("workspace", path) {
                Ok(bytes) => Ok(Some(bytes)),
                Err(fs::Error::NotFound(_)) => Ok(None),
                Err(err) => Err(fs_error(err)),
            }
        }

        fn write(&self, path: &str, bytes: &[u8]) -> Result<(), String> {
            fs::write("workspace", path, bytes).map_err(fs_error)
        }

        fn delete(&self, path: &str) -> Result<(), String> {
            fs::delete("workspace", path).map_err(fs_error)
        }
    }

    pub struct PatchWasm;

    impl SchemaGuest for PatchWasm {
        fn get_schema() -> Schema {
            let spec = super::patch_tool_spec();
            Schema {
                name: spec.name,
                description: spec.description,
                parameters: spec.parameters.to_string(),
                output_schema: None,
                extras: Vec::new(),
            }
        }
    }

    impl ExecuteTrait for PatchWasm {
        fn run(call: ToolCall) -> WasmResult {
            let fail = |content: String| WasmResult {
                call_id: call.call_id.clone(),
                status: ToolStatus::Error,
                content: Some(content),
                truncated: false,
                images: Vec::new(),
                extras: Vec::new(),
            };
            let envelope = match super::parse_patch_args(&call.arguments) {
                Ok(parsed) => parsed,
                Err(reason) => return fail(reason),
            };
            match super::run_patch(&GuestFs, &envelope) {
                Ok(report) => WasmResult {
                    call_id: call.call_id,
                    status: ToolStatus::Ok,
                    content: Some(report),
                    truncated: false,
                    images: Vec::new(),
                    extras: Vec::new(),
                },
                Err(reason) => fail(reason),
            }
        }
    }

    export_patch!(PatchWasm);
}
