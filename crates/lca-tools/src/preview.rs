//! Pre-execution change previews (gh #392): compute what an `edit` or `write`
//! call would change without writing anything, from the same matching the
//! tool itself uses. The caller emits this before permission so the user
//! decides with the diff in front of them.

use std::path::Path;

use lca_permissions::ReadVerdict;
use lca_protocol::ToolCall;

use crate::{ToolExecutor, resolve_target};

/// The most bytes of one file a preview will read or diff.
pub const PREVIEW_MAX_BYTES: usize = 256 * 1024;

/// What a call would do, or why it cannot run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Preview {
    /// The unified diff the call would produce (empty when it changes nothing).
    Diff(String),
    /// The text matching or file failure that stops the call.
    Error(String),
}

impl ToolExecutor {
    /// Compute the change an `edit` or `write` call would make without writing
    /// anything (gh #392). `None` when the call is not previewable, exceeds the
    /// preview cap, or the model may not read the target file.
    #[must_use]
    pub fn preview(&self, call: &ToolCall) -> Option<Preview> {
        let args: serde_json::Value = serde_json::from_str(&call.arguments).ok()?;
        match call.name.as_str() {
            "edit" => self.preview_edit(&args),
            "write" => self.preview_write(&args),
            _ => None,
        }
    }

    fn previewable_target(&self, path: &str) -> Option<std::path::PathBuf> {
        let target = resolve_target(&self.cwd, Path::new(path)).ok()?;
        // A file the model may not read must not leak its contents through a
        // preview before the read rule has been answered.
        (self.read_filter.verdict(&target) == ReadVerdict::Allowed).then_some(target)
    }

    fn preview_edit(&self, args: &serde_json::Value) -> Option<Preview> {
        let path = args.get("path").and_then(|v| v.as_str())?;
        let target = self.previewable_target(path)?;
        let pairs = match crate::edit::parse_edit_pairs(args) {
            Ok(pairs) => pairs,
            Err(text) => return Some(Preview::Error(text)),
        };
        let bytes = match self.ops.read(&target) {
            Ok(bytes) => bytes,
            Err(err) => {
                return Some(Preview::Error(format!(
                    "Could not edit file: {path}. {err}."
                )));
            }
        };
        if bytes.len() > PREVIEW_MAX_BYTES {
            return None;
        }
        let original = match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(_) => {
                return Some(Preview::Error(format!(
                    "cannot edit {path}: the file is not valid UTF-8; editing it would corrupt the undecodable bytes, so the file was left unchanged"
                )));
            }
        };
        let (bom, content) = crate::edit::strip_bom(&original);
        let ending = crate::edit::detect_line_ending(content);
        let normalized = crate::edit::normalize_to_lf(content);
        let replaced = match crate::edit::apply_edits(&normalized, &pairs, path) {
            Ok(text) => text,
            Err(err) => return Some(Preview::Error(err.to_string())),
        };
        let mut out = crate::edit::restore_line_endings(&replaced, ending);
        if bom {
            out.insert(0, '\u{FEFF}');
        }
        if out.len() > PREVIEW_MAX_BYTES {
            return None;
        }
        Some(Preview::Diff(crate::diff::unified_diff(
            &normalized,
            &replaced,
            path,
        )))
    }

    fn preview_write(&self, args: &serde_json::Value) -> Option<Preview> {
        let path = args.get("path").and_then(|v| v.as_str())?;
        let content = args.get("content").and_then(|v| v.as_str())?;
        if content.len() > PREVIEW_MAX_BYTES {
            return None;
        }
        let target = self.previewable_target(path)?;
        let old = match self.ops.read(&target) {
            Ok(bytes) => {
                if bytes.len() > PREVIEW_MAX_BYTES {
                    return None;
                }
                match String::from_utf8(bytes) {
                    Ok(text) => text,
                    Err(_) => return None,
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(_) => return None,
        };
        let diff = crate::diff::unified_diff(&old, content, path);
        Some(Preview::Diff(diff))
    }
}

#[cfg(test)]
mod tests {
    //! Pre-execution preview rows (gh #392): the change is computed without
    //! writing, matching failures become errors, and read rules/caps suppress it.

    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code.

    use super::*;
    use lca_permissions::rule_entry::compile;
    use lca_permissions::{GrantStore, RuleDecision, RuleScope};
    use lca_protocol::ToolCall;

    fn executor(name: &str) -> (ToolExecutor, std::path::PathBuf) {
        let root = lca_testkit::scratch_path(&format!("lca-preview-{name}"));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("mkdir");
        let executor = ToolExecutor::new(
            std::sync::Arc::new(crate::NativeOps::default()),
            root.clone(),
            root.clone(),
            65536,
            None,
        );
        (executor, root)
    }

    fn call(name: &str, arguments: serde_json::Value) -> ToolCall {
        ToolCall {
            call_id: "call-1".to_string(),
            name: name.to_string(),
            arguments: arguments.to_string(),
            parent_call_id: None,
        }
    }

    // Verifies: gh #392 - an edit preview computes the change without writing.
    #[test]
    fn an_edit_preview_computes_the_change_without_writing() {
        let (executor, root) = executor("edit");
        let path = root.join("a.txt");
        std::fs::write(&path, "alpha\nbeta\ngamma\n").expect("write");
        let preview = executor
            .preview(&call(
                "edit",
                serde_json::json!({"path": "a.txt", "oldText": "beta", "newText": "BETA"}),
            ))
            .expect("a preview");
        let Preview::Diff(diff) = preview else {
            panic!("expected a diff preview: {preview:?}");
        };
        assert!(diff.contains("-beta"), "{diff}");
        assert!(diff.contains("+BETA"), "{diff}");
        assert_eq!(
            std::fs::read_to_string(&path).expect("read"),
            "alpha\nbeta\ngamma\n",
            "preview did not write"
        );
    }

    // Verifies: gh #392 - a text that does not match is a Preview::Error.
    #[test]
    fn a_preview_reports_a_missing_old_text_as_an_error() {
        let (executor, root) = executor("notfound");
        std::fs::write(root.join("a.txt"), "alpha\n").expect("write");
        let preview = executor.preview(&call(
            "edit",
            serde_json::json!({"path": "a.txt", "oldText": "missing", "newText": "x"}),
        ));
        assert!(
            matches!(preview, Some(Preview::Error(ref error)) if error.contains("not found")),
            "{preview:?}"
        );
    }

    // Verifies: gh #392 - a file the model may not read has no preview.
    #[test]
    fn a_read_denied_file_produces_no_preview() {
        let (mut executor, root) = executor("denied");
        std::fs::write(root.join("secret.txt"), "alpha\n").expect("write");
        let store_path = root.join("grants.json");
        let mut store = GrantStore::open(&store_path).expect("open");
        let rule = compile("read secret.txt", &root).expect("rule");
        store
            .add_rule(&root, RuleScope::Project, RuleDecision::Deny, rule)
            .expect("deny");
        executor.set_read_filter(store.read_filter(&root));
        let preview = executor.preview(&call(
            "edit",
            serde_json::json!({"path": "secret.txt", "oldText": "alpha", "newText": "beta"}),
        ));
        assert!(
            preview.is_none(),
            "a denied read leaks no preview: {preview:?}"
        );
    }

    // Verifies: gh #392 - a file over 256 KiB produces no preview.
    #[test]
    fn a_file_over_the_preview_cap_produces_no_preview() {
        let (executor, root) = executor("cap");
        let big = "x".repeat(PREVIEW_MAX_BYTES + 1);
        std::fs::write(root.join("big.txt"), &big).expect("write");
        let preview = executor.preview(&call(
            "edit",
            serde_json::json!({"path": "big.txt", "oldText": "xxx", "newText": "yyy"}),
        ));
        assert!(
            preview.is_none(),
            "oversized file has no preview: {preview:?}"
        );
    }

    // Verifies: gh #392 - a write preview shows the change without writing.
    #[test]
    fn a_write_preview_computes_the_change_without_writing() {
        let (executor, root) = executor("write");
        let path = root.join("new.txt");
        let preview = executor
            .preview(&call(
                "write",
                serde_json::json!({"path": "new.txt", "content": "one\ntwo\n"}),
            ))
            .expect("a preview");
        let Preview::Diff(diff) = preview else {
            panic!("expected a diff preview: {preview:?}");
        };
        assert!(diff.contains("+one") && diff.contains("+two"), "{diff}");
        assert!(!path.exists(), "preview did not create the file");
    }
}
