//! The search tools: `list`, `glob` and `grep` (gh #759).
//!
//! Moved from `lib.rs` for gate 11's ceiling. Every folder or file these tools
//! would name or open is checked against the turn's read rules: a deny rule
//! hides it, and `grep` skips a credential file that needs approval and names
//! it in the result.

use super::*;
use lca_permissions::ReadVerdict;

/// What a search left out, for the line under its result.
#[derive(Default)]
pub(crate) struct Skipped {
    /// Display paths skipped because a credential file needs approval.
    pub(crate) needs_approval: Vec<String>,
    /// Entries hidden by a deny rule.
    pub(crate) denied: usize,
}

impl Skipped {
    /// The note appended below a result, or empty when nothing was left out.
    pub(crate) fn note(&self) -> String {
        let mut out = String::new();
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

impl ToolExecutor {
    /// List a directory (gh #759: entries a deny rule hides are left out).
    pub(crate) async fn list(&mut self, call: &ToolCall, args: &serde_json::Value) -> ToolResult {
        let path = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
        let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(500) as usize;
        let target = resolve_target(&self.cwd, Path::new(path));
        let entries = match self.ops.list(&target) {
            Ok(entries) => entries,
            Err(err) => {
                return ToolResult::error(
                    call.call_id.clone(),
                    format!("cannot list {path}: {err}"),
                );
            }
        };
        // pi's `ls` order (gh #120): alphabetical, case-insensitive,
        // files and directories interleaved, dotfiles in place.
        let mut entries = entries;
        entries.sort_by_key(|a| a.rel_path.to_lowercase());
        let mut skipped = Skipped::default();
        let mut visible: Vec<&Entry> = Vec::new();
        for entry in &entries {
            let full = target.join(&entry.rel_path);
            if self.read_filter.verdict(&full) == ReadVerdict::Denied {
                skipped.denied += 1;
            } else {
                visible.push(entry);
            }
        }
        let mut out = String::new();
        for entry in visible.iter().take(limit) {
            if entry.is_dir {
                out.push_str(&format!("{}/\n", entry.rel_path));
            } else {
                out.push_str(&format!("{}\n", entry.rel_path));
            }
        }
        let capped = visible.len() > limit;
        if out.is_empty() {
            out.push_str("(empty directory)\n");
        }
        if capped {
            out.push_str(&format!(
                "\n[{limit} entries limit reached. Use limit={} for more]\n",
                limit * 2
            ));
        }
        out.push_str(&skipped.note());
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
            truncated,
            ToolResultStatus::Ok,
            None,
        )
    }

    /// Find files by glob (gh #759: matching entries a deny rule hides are left out).
    pub(crate) async fn glob(&mut self, call: &ToolCall, args: &serde_json::Value) -> ToolResult {
        let Some(pattern) = args.get("pattern").and_then(|v| v.as_str()) else {
            return ToolResult::error(call.call_id.clone(), "pattern is required");
        };
        let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(1000) as usize;
        let path_arg = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
        let root = resolve_target(&self.cwd, Path::new(path_arg));
        let matcher = match glob_matcher(pattern) {
            Ok(matcher) => matcher,
            Err(err) => {
                return ToolResult::error(call.call_id.clone(), format!("invalid pattern: {err}"));
            }
        };
        let entries = match self.ops.walk(&root) {
            Ok(entries) => entries,
            Err(err) => {
                return ToolResult::error(call.call_id.clone(), format!("walk failed: {err}"));
            }
        };
        let canonical_workspace =
            std::fs::canonicalize(&self.workspace).unwrap_or_else(|_| self.workspace.clone());
        let prefix = root.strip_prefix(&canonical_workspace).unwrap_or(&root);
        let mut skipped = Skipped::default();
        let mut matches: Vec<String> = Vec::new();
        for entry in entries.iter().filter(|e| !e.is_dir) {
            if !matcher.is_match(&entry.rel_path) {
                continue;
            }
            let full = root.join(&entry.rel_path);
            if self.read_filter.verdict(&full) == ReadVerdict::Denied {
                skipped.denied += 1;
                continue;
            }
            matches.push(if prefix.as_os_str().is_empty() {
                entry.rel_path.clone()
            } else {
                format!(
                    "{}/{}",
                    prefix.to_string_lossy().replace('\\', "/"),
                    entry.rel_path
                )
            });
        }
        matches.sort();
        let note = skipped.note();
        if matches.is_empty() {
            return ToolResult::ok(
                call.call_id.clone(),
                format!("No matches for {pattern}{note}"),
            );
        }
        let capped = matches.len() > limit;
        let mut out = matches
            .into_iter()
            .take(limit)
            .collect::<Vec<_>>()
            .join("\n");
        out.push('\n');
        if capped {
            out.push_str(&format!(
                "\n[{limit} results limit reached. Use limit={} for more, or refine pattern]\n",
                limit * 2
            ));
        }
        out.push_str(&note);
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
            truncated,
            ToolResultStatus::Ok,
            None,
        )
    }

    /// Search file contents with a regular expression (gh #759: skips credential
    /// files and deny-rule paths and says so).
    pub(crate) async fn grep(&mut self, call: &ToolCall, args: &serde_json::Value) -> ToolResult {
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
        let target = resolve_target(&self.cwd, Path::new(path_arg));
        // A file path greps that one file; walking it as a directory failed
        // with "Not a directory".
        let named_file = target.is_file();
        let (root, entries) = if named_file {
            let parent = target
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| self.workspace.clone());
            let name = target
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            let len = target.metadata().map(|meta| meta.len()).unwrap_or(0);
            (
                parent,
                vec![Entry {
                    rel_path: name,
                    is_dir: false,
                    len,
                }],
            )
        } else {
            match self.ops.walk(&target) {
                Ok(entries) => (target, entries),
                Err(err) => {
                    return ToolResult::error(call.call_id.clone(), format!("walk failed: {err}"));
                }
            }
        };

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

        let canonical_workspace =
            std::fs::canonicalize(&self.workspace).unwrap_or_else(|_| self.workspace.clone());
        let prefix = root.strip_prefix(&canonical_workspace).unwrap_or(&root);
        let mut matches: Vec<String> = Vec::new();
        let mut match_count = 0usize;
        let mut truncated = false;
        let mut skipped = Skipped::default();
        'files: for entry in entries.iter().filter(|e| !e.is_dir) {
            if let Some(filter) = &glob_filter
                && !filter.is_match(&entry.rel_path)
            {
                continue;
            }
            let full = root.join(&entry.rel_path);
            let display_path = if prefix.as_os_str().is_empty() {
                entry.rel_path.clone()
            } else {
                format!(
                    "{}/{}",
                    prefix.to_string_lossy().replace('\\', "/"),
                    entry.rel_path
                )
            };
            if !named_file {
                match self.read_filter.verdict(&full) {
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
            }
            let bytes = match self.ops.read(&full) {
                Ok(bytes) => bytes,
                Err(_) => continue,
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
                    truncated = true;
                    break 'files;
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
                    let rendered = truncate_line(line, 500);
                    if lineno == *hit {
                        matches.push(format!("{display_path}:{}: {rendered}", lineno + 1));
                    } else {
                        matches.push(format!("{display_path}-{}- {rendered}", lineno + 1));
                    }
                }
            }
        }
        let note = skipped.note();
        if matches.is_empty() {
            return ToolResult::ok(
                call.call_id.clone(),
                format!("No matches for pattern `{pattern}`{note}"),
            );
        }
        let mut out = matches.join("\n");
        out.push('\n');
        if truncated {
            out.push_str(&format!(
                "\n[Match limit of {limit} reached. Narrow the pattern or the path.]\n"
            ));
        }
        out.push_str(&note);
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
            truncated || bytes_truncated,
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
        };
        assert_eq!(
            three.note(),
            "\n[3 files were skipped because they need approval: .env, a/.netrc, b/x.pem. Open one with the read tool to ask for it.]\n"
        );
        let fourteen = Skipped {
            needs_approval: (0..14).map(|i| format!("f{i}")).collect(),
            denied: 0,
        };
        assert_eq!(
            fourteen.note(),
            "\n[14 files were skipped because they need approval: f0, f1, f2, f3, f4, f5, f6, f7, f8, f9, and 4 more. Open one with the read tool to ask for it.]\n"
        );
        let hidden = Skipped {
            needs_approval: vec![".env".to_string()],
            denied: 2,
        };
        assert_eq!(
            hidden.note(),
            "\n[1 file was skipped because it needs approval: .env. Open it with the read tool to ask for it.]\n\n[2 entries are hidden by a permission rule.]\n"
        );
        assert_eq!(Skipped::default().note(), "");
    }
}
