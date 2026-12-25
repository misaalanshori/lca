//! Content-hash line-anchored editing (gh #191): lines resolve by
//! short content hash, never by number, so insertions elsewhere in
//! the turn cannot shift an anchor, and repeated blocks cannot
//! silently mis-resolve the way `str_replace` does.
//!
//! Hashing: FNV-1a over the whitespace-trimmed line, rendered as 3
//! lowercase hex chars (12 bits). Twelve bits collide — the birthday
//! math says so past a few dozen lines — so collisions refuse rather
//! than guess: a hash matching two candidate lines is [`EditError::Ambiguous`],
//! never a silent first-match. The model widens the range with a
//! unique neighbor and retries.
//!
//! Writes preserve the file's bytes outside the edited ranges: a
//! UTF-8 BOM is stripped for matching and restored on write, each
//! line keeps its own ending, and inserted lines take the replaced
//! range's first ending (platform notes: never wholesale-convert).
//!
//! # Unsafe-code exemption
//!
//! The `wasm32` half carries generated `wit-bindgen` export shims; the
//! module holds the allowance.

#![deny(unsafe_code)]

/// The manifest this form ships with (single source for
/// [`manifest_grants`]; a test keeps them in step).
pub const MANIFEST: &str = include_str!("../extension.toml");

/// The grants the manifest declares: read-write on the workspace,
/// which is where the edited files live - nothing else.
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

/// One anchored edit: replace the closed line range
/// [`start_hash` ..= `end_hash`] with `new_text`. An empty `end_hash`
/// inserts after the start line; empty `new_text` deletes the range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    /// Hash of the first line to replace (or to insert after).
    pub start_hash: String,
    /// Hash of the last line to replace; empty means insert.
    pub end_hash: String,
    /// Replacement lines (`\n`-separated); empty means delete.
    pub new_text: String,
}

/// Why a batch refused before touching the disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditError {
    /// No line carries the anchor.
    Mismatch {
        /// Which anchor (`start_hash` / `end_hash`).
        which: &'static str,
        /// The anchor no line carried.
        hash: String,
    },
    /// Several lines carry the anchor: widen the range instead.
    Ambiguous {
        /// Which anchor collided.
        which: &'static str,
        /// The colliding anchor.
        hash: String,
        /// How many lines carry it.
        count: usize,
    },
    /// Two edits share a line.
    Overlap,
    /// The end anchor resolves before the start anchor.
    RangeOrder,
    /// The file is not UTF-8.
    NonUtf8,
    /// The filesystem refused.
    Io(String),
}

impl std::fmt::Display for EditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EditError::Mismatch { which, hash } => write!(
                f,
                "Content hash mismatch at {which} '{hash}': no line carries it; the file changed on disk or the anchor was hallucinated"
            ),
            EditError::Ambiguous { which, hash, count } => write!(
                f,
                "Content hash '{hash}' at {which} matches {count} lines: widen the range with a uniquely-hashed neighbor line"
            ),
            EditError::Overlap => {
                write!(f, "Two edits share a line: split them into disjoint ranges")
            }
            EditError::RangeOrder => write!(
                f,
                "The end anchor resolves before the start anchor: swap them or pick a later end"
            ),
            EditError::NonUtf8 => write!(f, "The file is not UTF-8: hash-edit refuses binary"),
            EditError::Io(detail) => write!(f, "Filesystem refused: {detail}"),
        }
    }
}

impl std::error::Error for EditError {}

/// FNV-1a (32-bit) over the trimmed line, rendered as 3 lowercase hex
/// chars. Trimmed, not whitespace-stripped throughout: indentation
/// hallucinations still anchor, interior changes still refuse.
pub fn line_hash(line: &str) -> String {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in line.trim().as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!("{:03x}", hash & 0xfff)
}

/// Present a file with every line hash-annotated: the shape the model
/// copies anchors from.
pub fn annotate(text: &str) -> String {
    let mut out = String::new();
    for line in text.split_inclusive('\n') {
        let (body, ending) = split_ending(line);
        out.push_str(&line_hash(body));
        out.push_str(": ");
        out.push_str(body);
        out.push_str(ending);
    }
    out
}

/// Split a line (with its terminator, if any) into body and ending.
fn split_ending(line: &str) -> (&str, &str) {
    if let Some(body) = line.strip_suffix("\r\n") {
        (body, "\r\n")
    } else if let Some(body) = line.strip_suffix('\n') {
        (body, "\n")
    } else {
        (line, "")
    }
}

// ---------------------------------------------------------------------------
// The read hook: where the model's anchors come from (gh #285)
// ---------------------------------------------------------------------------

/// The width the built-in `read` pads its line number to
/// (`crates/lca-tools/src/lib.rs`: `format!("{:6}\t{line}")`).
const READ_NUMBER_WIDTH: usize = 6;

/// Annotate a **`read`** result with the hashes `hash_edit` requires
/// (gh #285), or `None` when this result is not something to annotate.
///
/// This is the missing link the issue describes: `annotate` existed and the
/// tool demanded its output, but nothing in production ever called it, so the
/// tool was uncallable. The `hooks-tool-result` world supplies the seam.
///
/// **Shape: a hashed gutter.** The built-in `read` already prefixes every line
/// with a right-aligned line number and a tab; the hook inserts the 3-char hash
/// in front of that number, so a line becomes
///
/// ```text
/// <nnn>\t<6-wide number>\t<original text>
/// ```
///
/// The original text after the second tab is byte-identical to what `read`
/// produced, so the model reads the code it asked for and copies the anchor
/// beside it. (The brief offered a per-line suffix or a hashed gutter; the
/// gutter wins because it cannot be confused with the file's own content, and a
/// trailing suffix would mutate the last character region the model may quote.)
///
/// **Refusal is the default.** Anything the hook cannot parse passes through
/// untouched: a non-`read` tool, a line without the `{:6}\t` gutter, a
/// continuation notice, an empty body. An annotation hook that mangles a result
/// is worse than one that does nothing.
pub fn annotate_read_result(tool: &str, content: &str) -> Option<String> {
    // Only the built-in read: `grep`, `list`, `shell`, and an extension's own
    // output are not file listings with stable line identity.
    if tool != "read" {
        return None;
    }
    if content.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(content.len() + content.len() / 4);
    let mut annotated_any = false;
    for line in content.split_inclusive('\n') {
        let (body, ending) = split_ending(line);
        match split_read_gutter(body) {
            Some((number, text)) => {
                out.push_str(&line_hash(text));
                out.push('\t');
                out.push_str(number);
                out.push('\t');
                out.push_str(text);
                out.push_str(ending);
                annotated_any = true;
            }
            // Not a numbered line: a continuation notice, a blank, or a
            // shape this hook does not own. Verbatim.
            None => {
                out.push_str(body);
                out.push_str(ending);
            }
        }
    }
    // A `read` whose every line was unparseable is not a read this hook
    // understands; passing it through untouched is the honest answer.
    annotated_any.then_some(out)
}

/// Split one `read` line into its `{:6}\t` prefix and the file text after it.
///
/// Strict on purpose: exactly `READ_NUMBER_WIDTH` characters that are all ASCII
/// digits or the padding space, then a tab. A `read` result always looks like
/// that; anything else did not come from the built-in `read` and is left alone.
fn split_read_gutter(body: &str) -> Option<(&str, &str)> {
    // Gh #634: the field is parsed **by its delimiter**, not by a fixed offset.
    // `split_at(READ_NUMBER_WIDTH)` assumed the number always fits the six-wide
    // padding `read` writes; a seven-digit line number (a file past 1,000,000
    // lines) overflows it, so the tab was not where the offset expected and every
    // such line was passed through *without a hash* - unanchorable, and silently
    // mixed in with the hashed ones.
    let (number, text) = body.split_once('\t')?;
    // The field is `format!("{:6}")`: exactly the padding width for a small
    // number, or all digits when the number itself is wider. Anything else did
    // not come from `read`, so it passes through untouched.
    if number.len() < READ_NUMBER_WIDTH
        || !number
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b' ')
    {
        return None;
    }
    // A fully blank number field is padding for a blank line? `read` never
    // emits that (it always writes the number), so refuse it.
    if !number.bytes().any(|byte| byte.is_ascii_digit()) {
        return None;
    }
    // Wider than the padding means the number outgrew it: digits only, no
    // padding (gh #634 - a seven-digit line number).
    if number.len() > READ_NUMBER_WIDTH && !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some((number, text))
}

/// Resolve one anchor: the unique line index carrying it within
/// `lines[start_from..]`, or the refusal. A hash two suffix lines
/// share refuses rather than guessing.
fn resolve(
    lines: &[&str],
    hash: &str,
    which: &'static str,
    start_from: usize,
) -> Result<usize, EditError> {
    let mut index = None;
    let mut count = 0;
    for (offset, line) in lines.iter().enumerate().skip(start_from) {
        if line_hash(line) == hash {
            count += 1;
            if index.is_none() {
                index = Some(offset);
            }
        }
    }
    if count == 0 {
        return Err(EditError::Mismatch {
            which,
            hash: hash.to_string(),
        });
    }
    if let Some(i) = index
        && count == 1
    {
        return Ok(i);
    }
    // Past here the count exceeds 1 (a set index with count 1
    // returned above), so the anchor collides and refuses.
    Err(EditError::Ambiguous {
        which,
        hash: hash.to_string(),
        count,
    })
}

/// Apply every edit to the file's bytes, atomically: all ranges
/// resolve against the original, then later file positions apply
/// first so nothing shifts mid-apply. Any refusal vetoes the batch.
pub fn apply_edits(original: &[u8], edits: &[Edit]) -> Result<Vec<u8>, EditError> {
    let text = std::str::from_utf8(original).map_err(|_| EditError::NonUtf8)?;
    let (bom, text) = text
        .strip_prefix("\u{feff}")
        .map_or(("", text), |rest| ("\u{feff}", rest));
    // Bodies plus their own endings; the last line may be unterminated.
    let mut lines: Vec<(&str, &str)> = Vec::new();
    if !text.is_empty() {
        for line in text.split_inclusive('\n') {
            lines.push(split_ending(line));
        }
    }
    let bodies: Vec<&str> = lines.iter().map(|(body, _)| *body).collect();
    // Gh #634: the two facts the shipped inference conflated. The separator is
    // the file's own; `terminated` is whether the file ends with one at all.
    let separator = dominant_ending(&lines);
    let terminated = text.ends_with('\n');

    // Resolve every range against the original first. Each
    // footprint is a half-open line span: replace [s..=e] touches
    // (s, e+1); insert-after-s touches the empty (s+1, s+1). The
    // standard overlap test covers both, including an insert
    // landing inside a replaced span.
    let mut footprints: Vec<(usize, usize, &Edit)> = Vec::new();
    for edit in edits {
        let start = resolve(&bodies, &edit.start_hash, "start_hash", 0)?;
        let end = if edit.end_hash.is_empty() {
            start
        } else if edit.end_hash == edit.start_hash {
            resolve(&bodies, &edit.end_hash, "end_hash", start)?
        } else {
            match resolve(&bodies, &edit.end_hash, "end_hash", start + 1) {
                Ok(end) => end,
                Err(EditError::Mismatch { .. }) => {
                    let before = bodies[..start.min(bodies.len())]
                        .iter()
                        .any(|line| line_hash(line) == edit.end_hash);
                    if before {
                        return Err(EditError::RangeOrder);
                    }
                    return Err(EditError::Mismatch {
                        which: "end_hash",
                        hash: edit.end_hash.clone(),
                    });
                }
                Err(other) => return Err(other),
            }
        };
        footprints.push((start, end, edit));
    }
    // Disjoint check on sorted footprints: adjacent spans share at
    // most an edge, which the half-open test accepts.
    let mut spans: Vec<(usize, usize)> = footprints
        .iter()
        .map(|(start, end, edit)| {
            if edit.end_hash.is_empty() {
                (*start + 1, *start + 1)
            } else {
                (*start, *end + 1)
            }
        })
        .collect();
    spans.sort();
    for pair in spans.windows(2) {
        let (a_lo, a_hi) = pair[0];
        let (b_lo, b_hi) = pair[1];
        if a_lo < b_hi && b_lo < a_hi {
            return Err(EditError::Overlap);
        }
    }

    // Rebuild: walk the original lines in file order, splicing
    // replacements (resolution fixed every position against the
    // original, so one forward pass cannot shift another edit).
    let mut out = String::new();
    out.push_str(bom);
    let mut cursor = 0;
    let mut ordered = footprints;
    ordered.sort_by_key(|(start, _, _)| *start);
    for (start, end, edit) in ordered {
        while cursor < start.min(lines.len()) {
            let (body, ending) = lines[cursor];
            out.push_str(body);
            out.push_str(ending);
            cursor += 1;
        }
        if edit.end_hash.is_empty() {
            // Insert after the anchor line: emit it, then the new lines. The
            // anchor is terminated with its own ending when it has one, and with
            // the separator when it was the file's unterminated last line - the
            // inserted lines now follow it, so it must end.
            if start < lines.len() {
                let (body, ending) = lines[start];
                out.push_str(body);
                out.push_str(if ending.is_empty() { separator } else { ending });
                cursor = start + 1;
            }
            let terminate_last = start + 1 < lines.len() || terminated;
            emit_new(&mut out, &edit.new_text, separator, terminate_last);
        } else {
            let terminate_last = end + 1 < lines.len() || terminated;
            emit_new(&mut out, &edit.new_text, separator, terminate_last);
            cursor = end + 1;
        }
    }
    while cursor < lines.len() {
        let (body, ending) = lines[cursor];
        out.push_str(body);
        out.push_str(ending);
        cursor += 1;
    }
    Ok(out.into_bytes())
}

/// The file's own line separator (gh #634): the first ending any line actually
/// carries, or `\n` for a file with no newline at all.
///
/// A *separator*, not "the replaced range's first ending": the two agree for an
/// ordinary file, and the separator is what an inserted line needs when the range
/// it lands in is the unterminated last line.
fn dominant_ending(lines: &[(&str, &str)]) -> &'static str {
    for (_, ending) in lines {
        if *ending == "\r\n" {
            return "\r\n";
        }
        if *ending == "\n" {
            return "\n";
        }
    }
    "\n"
}

/// Emit replacement lines with the file's separator, terminating the last one
/// only when the text after it needs it (gh #634).
///
/// `terminate_last` is false exactly when the emitted lines become the file's
/// end and the original file did not end with a newline. The shipped version took
/// the *replaced range's first ending* and appended it to every emitted line,
/// including the last - and for a file without a trailing newline that ending is
/// `""`, so a multi-line replacement was glued onto one line. That is the
/// corruption this signature makes unrepresentable: the separator and the
/// file's termination are two facts, and neither is inferred from a line that
/// happens to be last.
fn emit_new(out: &mut String, new_text: &str, separator: &str, terminate_last: bool) {
    if new_text.is_empty() {
        return;
    }
    // One trailing newline is the model's natural terminator, not a blank line.
    let trimmed = new_text.strip_suffix('\n').unwrap_or(new_text);
    let lines: Vec<&str> = trimmed.split('\n').collect();
    for (index, line) in lines.iter().enumerate() {
        out.push_str(line);
        if index + 1 < lines.len() || terminate_last {
            out.push_str(separator);
        }
    }
}

/// The filesystem view the tool needs: read plus write through the
/// `fs` capability, so neither mode reaches around it.
pub trait FsView: Send + Sync {
    /// One file's bytes; `None` when it does not exist.
    fn read(&self, path: &str) -> Result<Option<Vec<u8>>, lca_protocol::CapabilityError>;
    /// Replace one file's bytes.
    fn write(&self, path: &str, bytes: &[u8]) -> Result<(), lca_protocol::CapabilityError>;
}

/// Run one tool call: parse arguments, apply, write back, and report
/// the byte delta. Everything refuses before any write.
pub fn run_hash_edit(fs: &dyn FsView, path: &str, edits: &[Edit]) -> Result<String, String> {
    let original = fs
        .read(path)
        .map_err(|err| err.to_string())?
        .ok_or_else(|| format!("{path} does not exist"))?;
    let updated = apply_edits(&original, edits).map_err(|err| err.to_string())?;
    fs.write(path, &updated).map_err(|err| err.to_string())?;
    Ok(format!(
        "edited {path}: {} bytes -> {} bytes, {} edit(s)",
        original.len(),
        updated.len(),
        edits.len()
    ))
}

/// Parse the tool's arguments: `path` plus the anchored edits.
pub fn parse_hash_edit_args(json: &str) -> Result<(String, Vec<Edit>), String> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|err| format!("arguments are not JSON: {err}"))?;
    let path = value
        .get("path")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "the hash_edit tool needs a `path` string".to_string())?
        .to_string();
    let raw = value
        .get("edits")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "the hash_edit tool needs an `edits` array".to_string())?;
    if raw.is_empty() {
        return Err("the hash_edit tool needs at least one edit".to_string());
    }
    let mut edits = Vec::new();
    for entry in raw {
        edits.push(Edit {
            start_hash: entry
                .get("start_hash")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| "every edit needs a `start_hash` string".to_string())?
                .to_string(),
            end_hash: entry
                .get("end_hash")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| "every edit needs an `end_hash` string (empty inserts)".to_string())?
                .to_string(),
            new_text: entry
                .get("new_text")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| "every edit needs a `new_text` string (empty deletes)".to_string())?
                .to_string(),
        });
    }
    Ok((path, edits))
}

/// The `hash_edit` tool spec the model sees.
pub fn hash_edit_tool_spec() -> lca_protocol::ToolSpec {
    lca_protocol::ToolSpec {
        name: "hash_edit".to_string(),
        description: "Replace line ranges anchored by content hashes (see annotated reads); refuses on mismatch instead of guessing."
            .to_string(),
        parameters: serde_json::json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Workspace-relative file path."
                },
                "edits": {
                    "type": "array",
                    "description": "One or more anchored edits, applied atomically.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "start_hash": {"type": "string"},
                            "end_hash": {"type": "string", "description": "Empty inserts after the start line."},
                            "new_text": {"type": "string", "description": "Empty deletes the range."}
                        },
                        "required": ["start_hash", "end_hash", "new_text"]
                    }
                }
            },
            "required": ["path", "edits"]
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

    impl FsView for lca_tools::Capabilities {
        fn read(&self, path: &str) -> Result<Option<Vec<u8>>, lca_protocol::CapabilityError> {
            match self.fs_read("workspace", path) {
                Ok(bytes) => Ok(Some(bytes)),
                Err(lca_protocol::CapabilityError::NotFound(_)) => Ok(None),
                Err(err) => Err(err),
            }
        }

        fn write(&self, path: &str, bytes: &[u8]) -> Result<(), lca_protocol::CapabilityError> {
            self.fs_write("workspace", path, bytes)
        }
    }

    /// The native handle.
    pub struct HashEdit {
        cap: Arc<lca_tools::Capabilities>,
    }

    impl HashEdit {
        /// Build from the engine whose manifest grants carry
        /// workspace read-write.
        pub fn new(cap: Arc<lca_tools::Capabilities>) -> HashEdit {
            HashEdit { cap }
        }
    }

    impl ExtensionDispatch for HashEdit {
        fn name(&self) -> &str {
            "hash-edit"
        }

        fn delivery(&self) -> DeliveryMode {
            DeliveryMode::Native
        }

        fn worlds(&self) -> Vec<World> {
            // Gh #285: `HooksToolResult` is what supplies the model's anchors.
            // Without it the tool existed but could never be called, because
            // nothing produced the hashes it demands.
            vec![World::Tool, World::HooksToolResult]
        }

        fn tool_specs(&self) -> Result<Vec<lca_protocol::ToolSpec>, DispatchError> {
            Ok(vec![hash_edit_tool_spec()])
        }

        fn execute_tool<'a>(
            &'a self,
            call: &'a lca_protocol::ToolCall,
        ) -> DispatchFuture<'a, Result<lca_protocol::ToolResult, DispatchError>> {
            let cap = self.cap.clone();
            let arguments = call.arguments.clone();
            let call_id = call.call_id.clone();
            Box::pin(async move {
                let outcome = (|| {
                    let (path, edits) = parse_hash_edit_args(&arguments)?;
                    run_hash_edit(cap.as_ref(), &path, &edits)
                })();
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
                extension: "hash-edit".to_string(),
                world: "context-transform",
            })))
        }
        fn on_tool_result<'a>(
            &'a self,
            call: &'a lca_protocol::ToolCall,
            result: &'a lca_protocol::ToolResult,
        ) -> DispatchFuture<'a, Result<lca_protocol::ToolResultPatch, DispatchError>> {
            // Gh #285: annotate a successful built-in `read` so the model sees
            // the hashes `hash_edit` resolves against. Everything else is the
            // identity patch, and an unparseable read is the identity patch -
            // an annotation hook must never make a result worse.
            let patch = if result.status == lca_protocol::ToolResultStatus::Ok {
                annotate_read_result(&call.name, &result.content)
                    .map(|content| lca_protocol::ToolResultPatch {
                        content: Some(content),
                        is_error: None,
                    })
                    .unwrap_or_default()
            } else {
                lca_protocol::ToolResultPatch::default()
            };
            Box::pin(std::future::ready(Ok(patch)))
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::HashEdit;

// ---------------------------------------------------------------------------
// WASM delivery mode: the tool world behind the host's fs import
// ---------------------------------------------------------------------------

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims
mod wasm_mode {
    wit_bindgen::generate!({
        path: "../../wit",
        world: "tool",
        export_macro_name: "export_hash_edit",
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

    struct GuestFs;

    impl super::FsView for GuestFs {
        fn read(&self, path: &str) -> Result<Option<Vec<u8>>, lca_protocol::CapabilityError> {
            match fs::read("workspace", path) {
                Ok(bytes) => Ok(Some(bytes)),
                Err(_) => Ok(None),
            }
        }

        fn write(&self, path: &str, bytes: &[u8]) -> Result<(), lca_protocol::CapabilityError> {
            // gh #436: the host now refuses a stale write when
            // `tool.edit_requires_read` is on, and its message is the one the
            // built-in `edit` gives. Keep it rather than flattening every
            // refusal to "fs write refused" - the user needs to know to read
            // the file again.
            fs::write("workspace", path, bytes)
                .map_err(|err| lca_protocol::CapabilityError::Io(format!("{err:?}")))?;
            Ok(())
        }
    }

    pub struct HashEditWasm;

    impl SchemaGuest for HashEditWasm {
        fn get_schema() -> Schema {
            let spec = super::hash_edit_tool_spec();
            Schema {
                name: spec.name,
                description: spec.description,
                parameters: spec.parameters.to_string(),
                output_schema: None,
                extras: Vec::new(),
            }
        }
    }

    impl ExecuteTrait for HashEditWasm {
        fn run(call: ToolCall) -> WasmResult {
            let fail = |content: String| WasmResult {
                call_id: call.call_id.clone(),
                status: ToolStatus::Error,
                content: Some(content),
                truncated: false,
                images: Vec::new(),
                extras: Vec::new(),
            };
            let (path, edits) = match super::parse_hash_edit_args(&call.arguments) {
                Ok(parsed) => parsed,
                Err(reason) => return fail(reason),
            };
            match super::run_hash_edit(&GuestFs, &path, &edits) {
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

    export_hash_edit!(HashEditWasm);
}

// ---------------------------------------------------------------------------
// WASM delivery mode: the result hook that supplies the anchors (gh #285)
//
// The hook world imports the log alone, so the guest annotates from the result
// text it was handed and never touches the filesystem. That is enough: the
// hashes are a pure function of the text `read` already produced.
// ---------------------------------------------------------------------------

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims
mod wasm_hook {
    wit_bindgen::generate!({
        path: "../../wit",
        world: "hooks-tool-result",
        export_macro_name: "export_hash_edit_hook",
        with: {
            "lca:host/log@0.7.0": generate,
            // Gh #634 slice 2: the hooks world imports `state` (a switch the
            // command world writes must be readable from the hook).
            "lca:host/state@0.7.0": generate,
            // Gh #4: the clock and the active session's id (additive).
            "lca:host/clock@0.7.0": generate,
            "lca:host/session-turns@0.7.0": generate,
            "lca:host/types@0.7.0": generate,
        },
    });

    use exports::lca::ext::hook_tool_result::{Guest, ToolCall, ToolResult, ToolResultPatch};
    use lca::ext::types::ToolStatus;

    pub struct HashEditHook;

    impl Guest for HashEditHook {
        fn on_tool_result(call: ToolCall, outcome: ToolResult) -> ToolResultPatch {
            let identity = ToolResultPatch {
                content: None,
                is_error: None,
            };
            // Only a successful read: an error result has no line list, and a
            // failed one must not be rewritten.
            if outcome.status != ToolStatus::Ok {
                return identity;
            }
            let Some(text) = outcome.content.as_deref() else {
                return identity;
            };
            match crate::annotate_read_result(&call.name, text) {
                Some(content) => ToolResultPatch {
                    content: Some(content),
                    is_error: None,
                },
                None => identity,
            }
        }
    }

    export_hash_edit_hook!(HashEditHook);
}

// ---------------------------------------------------------------------------
// The read-before-edit gate (gh #436)
// ---------------------------------------------------------------------------

/// Run one `hash_edit` for `root`'s workspace under the host's
/// `tool.edit_requires_read` rule.
///
/// This is [`run_hash_edit`] plus the FR-TOOL-2 check the built-in `edit`
/// makes, using the **same** freshness record the session's tools hold
/// (`lca_tools::FileFreshnessTracker`, gh #628) and the **same** refusal text
/// (`lca_tools::stale_read_refusal`) — two editors answering differently for one
/// rule is the defect this fixes.
///
/// Anchors alone are not the guarantee (gh #436): a 3-character hash of the
/// trimmed line carries no file identity, so an anchor read from one file
/// resolves in another, and a change-then-revert revives a stale one. An
/// anchor proves "this text was in *some* read"; the flag promises "this file
/// was read recently", which only the tracker can answer.
#[cfg(not(target_arch = "wasm32"))]
pub fn checked_edit(
    root: &std::path::Path,
    path: &str,
    edits: &[Edit],
    freshness: &lca_tools::FileFreshnessTracker,
) -> Result<String, String> {
    let target = if std::path::Path::new(path).is_absolute() {
        std::path::PathBuf::from(path)
    } else {
        root.join(path)
    };
    let existing = std::fs::read(&target).ok();
    freshness
        .check(&target, existing.as_deref())
        .map_err(|_| lca_tools::stale_read_refusal(path))?;
    // Read → check → apply → write, in the same order the built-in `edit`
    // uses, so a refusal never touches the file.
    let original = std::fs::read(&target).map_err(|err| format!("{path}: {err}"))?;
    let updated = apply_edits(&original, edits).map_err(|err| err.to_string())?;
    std::fs::write(&target, &updated).map_err(|err| format!("{path}: {err}"))?;
    Ok(format!(
        "edited {path}: {} bytes -> {} bytes, {} edit(s)",
        original.len(),
        updated.len(),
        edits.len()
    ))
}
