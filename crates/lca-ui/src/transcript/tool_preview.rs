//! Streaming tool arguments and pre-execution previews on the transcript
//! (gh #392). Split from `mod.rs` at the file ceiling: these are state
//! methods over the tool card, beside the card renderer.

use super::{Entry, ToolStatus, Transcript};

/// A pre-execution preview waiting on a permission question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PreviewCard {
    /// The call the preview belongs to.
    pub call_id: String,
    /// The diff the call would make.
    pub diff: Option<String>,
    /// Why the call cannot run.
    pub error: Option<String>,
}

impl Transcript {
    /// Append a streamed `write` argument fragment: the card appears while the
    /// tool call is still streaming and grows in place until `ToolStarted`
    /// supplies the complete arguments (gh #392).
    pub fn apply_tool_args_delta(&mut self, call_id: &str, name: &str, delta: &str) {
        self.invalidate_cache();
        if let Some(entry) =
            self.entries.iter_mut().rev().find(
                |entry| matches!(entry, Entry::Tool { call_id: Some(id), .. } if id == call_id),
            )
            && let Entry::Tool {
                args,
                args_complete,
                ..
            } = entry
            && !*args_complete
        {
            args.push_str(delta);
            return;
        }
        if self
            .entries
            .iter()
            .any(|entry| matches!(entry, Entry::Tool { call_id: Some(id), .. } if id == call_id))
        {
            return;
        }
        self.entries.push(Entry::Tool {
            nested_cost: None,
            name: name.to_string(),
            args: delta.to_string(),
            status: ToolStatus::Running,
            result: None,
            diff: None,
            preview_diff: None,
            preview_error: None,
            args_complete: false,
            manual: false,
            expanded: None,
            duration_ms: None,
            started_at: Some(std::time::Instant::now()),
            excluded: false,
            children: Vec::new(),
            parent_link: None,
            call_id: Some(call_id.to_string()),
        });
    }

    /// Attach a pre-execution preview to its card (gh #392).
    pub fn apply_tool_preview(
        &mut self,
        call_id: &str,
        diff: Option<String>,
        error: Option<String>,
    ) {
        self.invalidate_cache();
        for entry in self.entries.iter_mut().rev() {
            if let Entry::Tool {
                call_id: Some(id),
                preview_diff,
                preview_error,
                ..
            } = entry
                && id == call_id
            {
                *preview_diff = diff;
                *preview_error = error;
                return;
            }
        }
    }

    /// The newest running card's pre-execution preview, for the permission
    /// question to show beside the action (gh #392).
    pub(crate) fn latest_tool_preview(&self) -> Option<PreviewCard> {
        for entry in self.entries.iter().rev() {
            if let Entry::Tool {
                call_id,
                status: ToolStatus::Running,
                preview_diff,
                preview_error,
                ..
            } = entry
                && (preview_diff.is_some() || preview_error.is_some())
            {
                return Some(PreviewCard {
                    call_id: call_id.clone().unwrap_or_default(),
                    diff: preview_diff.clone(),
                    error: preview_error.clone(),
                });
            }
        }
        None
    }

    /// A tool card's effective expansion (gh #210): `None` for
    /// anything that is not a showable card.
    pub fn tool_card_expanded(&self, index: usize) -> Option<bool> {
        let Entry::Tool {
            result,
            diff,
            expanded,
            ..
        } = self.entries.get(index)?
        else {
            return None;
        };
        let showable = result.as_ref().is_some_and(|text| !text.is_empty())
            || diff.as_ref().is_some_and(|text| !text.is_empty());
        showable.then(|| expanded.unwrap_or(self.tools_expanded))
    }

    /// Toggle one tool card's expansion by entry index (gh #166's click
    /// path): the card's own override wins over the global Ctrl+O
    /// default. Only a tool entry with output to show toggles; a bare
    /// running card reports `false` and arms nothing.
    pub fn toggle_entry_tool(&mut self, index: usize) -> bool {
        let global = self.tools_expanded;
        let Some(Entry::Tool {
            result,
            diff,
            expanded,
            ..
        }) = self.entries.get_mut(index)
        else {
            return false;
        };
        let showable = result.as_ref().is_some_and(|text| !text.is_empty())
            || diff.as_ref().is_some_and(|text| !text.is_empty());
        if !showable {
            return false;
        }
        let effective = expanded.unwrap_or(global);
        *expanded = Some(!effective);
        self.invalidate_cache();
        true
    }
}
