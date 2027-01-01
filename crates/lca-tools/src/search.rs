//! The search tools: `list`, `glob` and `grep` (gh #759).
//!
//! Moved from `lib.rs` for gate 11's ceiling. Every folder or file these tools
//! would name or open is checked against the turn's read rules: a deny rule
//! hides it, and `grep` skips a credential file that needs approval and names
//! it in the result. The blocking work runs off the turn's task and stops on
//! the turn's cancel flag (gh #740).

use super::*;
use lca_permissions::ReadVerdict;

/// What a search says when the turn is cancelled while it runs.
const CANCELLED: &str = "Search cancelled";

/// The largest file `grep` opens while walking a tree (gh #740). A file named
/// directly as `path` is searched whatever its size.
const GREP_MAX_FILE_BYTES: u64 = 10 * 1024 * 1024;

/// What a search left out, for the line under its result.
#[derive(Default)]
pub(crate) struct Skipped {
    /// Folders that could not be opened. Their contents are missing.
    pub(crate) unreadable: usize,
    /// Files that could not be read.
    pub(crate) unreadable_files: usize,
    /// Files over the grep size limit.
    pub(crate) too_large: usize,
    /// Display paths skipped because a credential file needs approval.
    pub(crate) needs_approval: Vec<String>,
    /// Entries hidden by a deny rule.
    pub(crate) denied: usize,
}

impl Skipped {
    /// The note appended below a result, or empty when nothing was left out.
    pub(crate) fn note(&self) -> String {
        let mut out = String::new();
        if self.unreadable > 0 {
            let text = if self.unreadable == 1 {
                "1 folder could not be read".to_string()
            } else {
                format!("{} folders could not be read", self.unreadable)
            };
            out.push_str(&format!("\n[{text}]\n"));
        }
        if self.unreadable_files > 0 {
            let text = if self.unreadable_files == 1 {
                "1 file could not be read".to_string()
            } else {
                format!("{} files could not be read", self.unreadable_files)
            };
            out.push_str(&format!("\n[{text}]\n"));
        }
        if self.too_large > 0 {
            let text = if self.too_large == 1 {
                "1 file over 10 MB was skipped".to_string()
            } else {
                format!("{} files over 10 MB were skipped", self.too_large)
            };
            out.push_str(&format!("\n[{text}]\n"));
        }
        if !self.needs_approval.is_empty() {
            let count = self.needs_approval.len();
            let names = if count > 10 {
                format!(
                    "{}, and {} more",
                    self.needs_approval[..10].join(", "),
                    count - 10
                )
            } else {
                self.needs_approval.join(", ")
            };
            let sentence = if count == 1 {
                format!(
                    "1 file was skipped because it needs approval: {names}. Open it with the read tool to ask for it."
                )
            } else {
                format!(
                    "{count} files were skipped because they need approval: {names}. Open one with the read tool to ask for it."
                )
            };
            out.push_str(&format!("\n[{sentence}]\n"));
        }
        if self.denied > 0 {
            let sentence = if self.denied == 1 {
                "1 entry is hidden by a permission rule.".to_string()
            } else {
                format!("{} entries are hidden by a permission rule.", self.denied)
            };
            out.push_str(&format!("\n[{sentence}]\n"));
        }
        out
    }
}

/// The result one blocking search returns to the turn's task.
struct Found {
    lines: Vec<String>,
    capped: bool,
    skipped: Skipped,
    hidden: usize,
}

fn keep_going(cancel: &CancelFlag) -> bool {
    crate::rt::checkpoint();
    !cancel.is_cancelled()
}

/// Run `work` on the blocking pool. `None` when the turn was cancelled first; the
/// thread ends by itself at its next `keep_going`. On wasm `rt::blocking` runs
/// the work inline and its `keep_going` lets events in.
async fn off_thread<T: Send + 'static>(
    cancel: &CancelFlag,
    work: impl FnOnce(&CancelFlag) -> T + Send + 'static,
) -> Option<Result<T, crate::rt::WorkPanicked>> {
    let flag = cancel.clone();
    let task = crate::rt::blocking(move || work(&flag));
    tokio::select! {
        biased;
        () = cancel.wait_cancelled() => None,
        done = task => Some(done),
    }
}

/// One text for each way a search can end without a result.
fn finished<T>(
    done: Option<Result<Result<T, String>, crate::rt::WorkPanicked>>,
) -> Result<T, String> {
    match done {
        None => Err(CANCELLED.to_string()),
        Some(Ok(result)) => result,
        Some(Err(_)) => Err("The search stopped because of an internal error.".to_string()),
    }
}

fn walk_failed(err: std::io::Error) -> String {
    if err.kind() == std::io::ErrorKind::Interrupted {
        CANCELLED.to_string()
    } else {
        format!("walk failed: {err}")
    }
}

impl ToolExecutor {
    /// List a directory (gh #759: entries a deny rule hides are left out).
    pub(crate) async fn list(
        &mut self,
        call: &ToolCall,
        args: &serde_json::Value,
        cancel: &CancelFlag,
    ) -> ToolResult {
        let path = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
        let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(500) as usize;
        let target = match resolve_target(&self.cwd, Path::new(path)) {
            Ok(target) => target,
            Err(err) => return ToolResult::error(call.call_id.clone(), err.to_string()),
        };
        let ops = Arc::clone(&self.ops);
        let filter = self.read_filter.clone();
        let path_text = path.to_string();
        let done = off_thread(cancel, move |_| -> Result<Found, String> {
            let entries = match ops.list(&target) {
                Ok(entries) => entries,
                Err(err) => return Err(format!("cannot list {path_text}: {err}")),
            };
            // pi's `ls` order (gh #120): alphabetical, case-insensitive,
            // files and directories interleaved, dotfiles in place.
            let mut entries = entries;
            entries.sort_by_key(|a| a.rel_path.to_lowercase());
            let mut skipped = Skipped::default();
            let mut visible: Vec<&Entry> = Vec::new();
            for entry in &entries {
                let full = target.join(&entry.rel_path);
                if filter.verdict(&full) == ReadVerdict::Denied {
                    skipped.denied += 1;
                } else {
                    visible.push(entry);
                }
            }
            let lines = visible
                .iter()
                .take(limit)
                .map(|entry| {
                    if entry.is_dir {
                        format!("{}/", entry.rel_path)
                    } else {
                        entry.rel_path.clone()
                    }
                })
                .collect();
            Ok(Found {
                lines,
                capped: visible.len() > limit,
                skipped,
                hidden: 0,
            })
        })
        .await;
        let found = match finished(done) {
            Ok(found) => found,
            Err(text) => return ToolResult::error(call.call_id.clone(), text),
        };
        let mut out = String::new();
        for line in &found.lines {
            out.push_str(line);
            out.push('\n');
        }
        if out.is_empty() {
            out.push_str("(empty directory)\n");
        }
        if found.capped {
            out.push_str(&format!(
                "\n[{limit} entries limit reached. Use limit={} for more]\n",
                limit * 2
            ));
        }
        out.push_str(&found.skipped.note());
        let (out, hidden) = lca_debug::secret::redact_tool_text(&out);
        // Gh #216: balanced head + tail (the spill note below still cites
        // the attachment; the marker carries counts, the ref when known).
        let (content, truncated) = crate::truncate::truncate_head_tail(
            &out,
            self.result_limit_bytes,
            READ_MAX_LINES,
            None,
        );
        self.spilled(
            &call.call_id,
            &out,
            content,
            hidden,
            truncated,
            ToolResultStatus::Ok,
            None,
        )
    }

    /// Find files by glob (gh #759: matching entries a deny rule hides are left out).
    pub(crate) async fn glob(
        &mut self,
        call: &ToolCall,
        args: &serde_json::Value,
        cancel: &CancelFlag,
    ) -> ToolResult {
        let Some(pattern) = args.get("pattern").and_then(|v| v.as_str()) else {
            return ToolResult::error(call.call_id.clone(), "pattern is required");
        };
        let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(1000) as usize;
        let path_arg = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
        let root = match resolve_target(&self.cwd, Path::new(path_arg)) {
            Ok(root) => root,
            Err(err) => return ToolResult::error(call.call_id.clone(), err.to_string()),
        };
        let matcher = match glob_matcher(pattern) {
            Ok(matcher) => matcher,
            Err(err) => {
                return ToolResult::error(call.call_id.clone(), format!("invalid pattern: {err}"));
            }
        };
        let prefix = crate::paths::shown_prefix(&root, &self.workspace);
        let ops = Arc::clone(&self.ops);
        let filter = self.read_filter.clone();
        let done = off_thread(cancel, move |flag| -> Result<Found, String> {
            let mut keep = || keep_going(flag);
            let walk = match ops.walk(&root, &mut keep) {
                Ok(walk) => walk,
                Err(err) => return Err(walk_failed(err)),
            };
            let mut skipped = Skipped {
                unreadable: walk.unreadable,
                ..Skipped::default()
            };
            let mut matches: Vec<String> = Vec::new();
            for entry in walk.entries.iter().filter(|e| !e.is_dir) {
                if !matcher.is_match(&entry.rel_path) {
                    continue;
                }
                let full = root.join(&entry.rel_path);
                if filter.verdict(&full) == ReadVerdict::Denied {
                    skipped.denied += 1;
                    continue;
                }
                matches.push(format!("{prefix}{}", entry.rel_path));
            }
            matches.sort();
            let capped = matches.len() > limit;
            Ok(Found {
                lines: matches.into_iter().take(limit).collect(),
                capped,
                skipped,
                hidden: 0,
            })
        })
        .await;
        let found = match finished(done) {
            Ok(found) => found,
            Err(text) => return ToolResult::error(call.call_id.clone(), text),
        };
        let note = found.skipped.note();
        if found.lines.is_empty() {
            return ToolResult::ok(
                call.call_id.clone(),
                format!("No matches for {pattern}{note}"),
            );
        }
        let mut out = found.lines.join("\n");
        out.push('\n');
        if found.capped {
            out.push_str(&format!(
                "\n[{limit} results limit reached. Use limit={} for more, or refine pattern]\n",
                limit * 2
            ));
        }
        out.push_str(&note);
        let (out, hidden) = lca_debug::secret::redact_tool_text(&out);
        // Gh #216: balanced head + tail (the spill note below still cites
        // the attachment; the marker carries counts, the ref when known).
        let (content, truncated) = crate::truncate::truncate_head_tail(
            &out,
            self.result_limit_bytes,
            READ_MAX_LINES,
            None,
        );
        self.spilled(
            &call.call_id,
            &out,
            content,
            hidden,
            truncated,
            ToolResultStatus::Ok,
            None,
        )
    }

    /// Search file contents with a regular expression (gh #759: skips credential
    /// files and deny-rule paths and says so).
    pub(crate) async fn grep(
        &mut self,
        call: &ToolCall,
        args: &serde_json::Value,
        cancel: &CancelFlag,
    ) -> ToolResult {
        let Some(pattern) = args.get("pattern").and_then(|v| v.as_str()) else {
            return ToolResult::error(call.call_id.clone(), "pattern is required");
        };
        let literal = args
            .get("literal")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let ignore_case = args
            .get("ignoreCase")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(100) as usize;
        let glob_filter = match args.get("glob").and_then(|v| v.as_str()) {
            Some(filter) => match glob_matcher(filter) {
                Ok(matcher) => Some(matcher),
                Err(err) => {
                    return ToolResult::error(call.call_id.clone(), format!("invalid glob: {err}"));
                }
            },
            None => None,
        };
        let context = args.get("context").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        let path_arg = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
        let target = match resolve_target(&self.cwd, Path::new(path_arg)) {
            Ok(target) => target,
            Err(err) => return ToolResult::error(call.call_id.clone(), err.to_string()),
        };
        if let Err(err) = crate::ops::refuse_special(&target) {
            return ToolResult::error(
                call.call_id.clone(),
                format!("cannot search {path_arg}: {err}"),
            );
        }
        // A file path greps that one file; walking it as a directory failed
        // with "Not a directory".
        let named_file = target.is_file();
        let root = if named_file {
            target
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| self.workspace.clone())
        } else {
            target.clone()
        };
        let prefix = crate::paths::shown_prefix(&root, &self.workspace);
        let effective = if literal {
            regex::escape(pattern)
        } else {
            pattern.to_string()
        };
        let regex = {
            let mut builder = regex::RegexBuilder::new(&effective);
            builder.case_insensitive(ignore_case);
            match builder.build() {
                Ok(regex) => regex,
                Err(err) => {
                    return ToolResult::error(
                        call.call_id.clone(),
                        format!("invalid pattern: {err}"),
                    );
                }
            }
        };
        let ops = Arc::clone(&self.ops);
        let filter = self.read_filter.clone();
        let done = off_thread(cancel, move |flag| -> Result<Found, String> {
            let walk = if named_file {
                let name = target
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let len = target.metadata().map(|meta| meta.len()).unwrap_or(0);
                Walk {
                    entries: vec![Entry {
                        rel_path: name,
                        is_dir: false,
                        len,
                    }],
                    unreadable: 0,
                }
            } else {
                let mut keep = || keep_going(flag);
                match ops.walk(&target, &mut keep) {
                    Ok(walk) => walk,
                    Err(err) => return Err(walk_failed(err)),
                }
            };
            let mut skipped = Skipped {
                unreadable: walk.unreadable,
                ..Skipped::default()
            };
            let mut matches: Vec<String> = Vec::new();
            let mut match_count = 0usize;
            let mut capped = false;
            let mut hidden = 0usize;
            'files: for entry in walk.entries.iter().filter(|e| !e.is_dir) {
                if !keep_going(flag) {
                    return Err(CANCELLED.to_string());
                }
                if let Some(filter) = &glob_filter
                    && !filter.is_match(&entry.rel_path)
                {
                    continue;
                }
                let full = root.join(&entry.rel_path);
                let display_path = format!("{prefix}{}", entry.rel_path);
                if !named_file {
                    match filter.verdict(&full) {
                        ReadVerdict::Allowed => {}
                        ReadVerdict::NeedsApproval => {
                            skipped.needs_approval.push(display_path);
                            continue;
                        }
                        ReadVerdict::Denied => {
                            skipped.denied += 1;
                            continue;
                        }
                    }
                    if entry.len > GREP_MAX_FILE_BYTES {
                        skipped.too_large += 1;
                        continue;
                    }
                }
                let bytes = match ops.read(&full) {
                    Ok(bytes) => bytes,
                    Err(err) => {
                        if err.kind() != std::io::ErrorKind::NotFound {
                            skipped.unreadable_files += 1;
                        }
                        continue;
                    }
                };
                if bytes.contains(&0) {
                    continue; // binary
                }
                let text = String::from_utf8_lossy(&bytes);
                let lines: Vec<&str> = text.lines().collect();
                let mut hits: Vec<usize> = Vec::new();
                for (index, line) in lines.iter().enumerate() {
                    if !regex.is_match(line) {
                        continue;
                    }
                    if match_count >= limit {
                        capped = true;
                        break;
                    }
                    match_count += 1;
                    hits.push(index);
                }
                // pi's context-block shape: `path:line:` marks the hit,
                // `path-line-` marks context. Adjacent hits repeat their
                // shared context lines, exactly like pi's per-match blocks.
                for hit in &hits {
                    let start = hit.saturating_sub(context);
                    let end = (*hit + context).min(lines.len().saturating_sub(1));
                    for (lineno, line) in lines.iter().enumerate().take(end + 1).skip(start) {
                        let (line, line_hidden) = lca_debug::secret::redact_tool_text(line);
                        hidden += line_hidden;
                        let rendered = truncate_line(&line, 500);
                        if lineno == *hit {
                            matches.push(format!("{display_path}:{}: {rendered}", lineno + 1));
                        } else {
                            matches.push(format!("{display_path}-{}- {rendered}", lineno + 1));
                        }
                    }
                }
                if capped {
                    break 'files;
                }
            }
            Ok(Found {
                lines: matches,
                capped,
                skipped,
                hidden,
            })
        })
        .await;
        let found = match finished(done) {
            Ok(found) => found,
            Err(text) => return ToolResult::error(call.call_id.clone(), text),
        };
        let note = found.skipped.note();
        if found.lines.is_empty() {
            return ToolResult::ok(
                call.call_id.clone(),
                format!("No matches for pattern `{pattern}`{note}"),
            );
        }
        let mut out = found.lines.join("\n");
        out.push('\n');
        if found.capped {
            out.push_str(&format!(
                "\n[Match limit of {limit} reached. Narrow the pattern or the path.]\n"
            ));
        }
        out.push_str(&note);
        let (out, text_hidden) = lca_debug::secret::redact_tool_text(&out);
        let hidden = found.hidden + text_hidden;
        let (content, bytes_truncated) = crate::truncate::truncate_head_tail(
            &out,
            self.result_limit_bytes,
            READ_MAX_LINES,
            None,
        );
        self.spilled(
            &call.call_id,
            &out,
            content,
            hidden,
            found.capped || bytes_truncated,
            ToolResultStatus::Ok,
            None,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::Skipped;

    // Verifies: gh #759 - the skip note counts names, caps at ten, and words
    // the denied count without naming paths.
    #[test]
    fn the_note_counts_names_and_stops_at_ten() {
        let one = Skipped {
            needs_approval: vec![".env".to_string()],
            denied: 0,
            ..Skipped::default()
        };
        assert_eq!(
            one.note(),
            "\n[1 file was skipped because it needs approval: .env. Open it with the read tool to ask for it.]\n"
        );
        let three = Skipped {
            needs_approval: vec![
                ".env".to_string(),
                "a/.netrc".to_string(),
                "b/x.pem".to_string(),
            ],
            denied: 0,
            ..Skipped::default()
        };
        assert_eq!(
            three.note(),
            "\n[3 files were skipped because they need approval: .env, a/.netrc, b/x.pem. Open one with the read tool to ask for it.]\n"
        );
        let fourteen = Skipped {
            needs_approval: (0..14).map(|i| format!("f{i}")).collect(),
            denied: 0,
            ..Skipped::default()
        };
        assert_eq!(
            fourteen.note(),
            "\n[14 files were skipped because they need approval: f0, f1, f2, f3, f4, f5, f6, f7, f8, f9, and 4 more. Open one with the read tool to ask for it.]\n"
        );
        let hidden = Skipped {
            needs_approval: vec![".env".to_string()],
            denied: 2,
            ..Skipped::default()
        };
        assert_eq!(
            hidden.note(),
            "\n[1 file was skipped because it needs approval: .env. Open it with the read tool to ask for it.]\n\n[2 entries are hidden by a permission rule.]\n"
        );
        assert_eq!(Skipped::default().note(), "");
    }

    // Verifies: gh #740 - the note uses one and many wording for each count.
    #[test]
    fn the_note_uses_the_right_number_for_each_kind() {
        for (skipped, expected) in [
            (
                Skipped {
                    unreadable: 1,
                    ..Skipped::default()
                },
                "\n[1 folder could not be read]\n",
            ),
            (
                Skipped {
                    unreadable: 2,
                    ..Skipped::default()
                },
                "\n[2 folders could not be read]\n",
            ),
            (
                Skipped {
                    unreadable_files: 1,
                    ..Skipped::default()
                },
                "\n[1 file could not be read]\n",
            ),
            (
                Skipped {
                    unreadable_files: 2,
                    ..Skipped::default()
                },
                "\n[2 files could not be read]\n",
            ),
            (
                Skipped {
                    too_large: 1,
                    ..Skipped::default()
                },
                "\n[1 file over 10 MB was skipped]\n",
            ),
            (
                Skipped {
                    too_large: 2,
                    ..Skipped::default()
                },
                "\n[2 files over 10 MB were skipped]\n",
            ),
            (
                Skipped {
                    unreadable: 1,
                    unreadable_files: 2,
                    too_large: 1,
                    ..Skipped::default()
                },
                "\n[1 folder could not be read]\n\n[2 files could not be read]\n\n[1 file over 10 MB was skipped]\n",
            ),
        ] {
            assert_eq!(skipped.note(), expected);
        }
    }
}
