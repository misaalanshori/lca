//! The **interface and tool-domain** imports: `ui-dialogs` (gh #124/gh #172) and
//! the shared `tools` import both tool worlds call (gh #77).

use lca_permissions::DialogPrompt;

use crate::HostState;

// Gh #627: the loop-thread gate moved to `lca-tools` and now covers **both**
// interactive paths - the `ui-dialogs` import below and the permission prompt a
// guest reaches through `process.spawn`/`pty.spawn`/`net.request`. One predicate,
// two paths: two copies would eventually disagree, and the copy that disagrees is
// a deadlock again. The names are re-exported under the ones this module used.
pub use lca_tools::without_dialogs;

/// The gate as this WIT world carries it: refusal text for the guest.
fn gate() -> Result<(), String> {
    lca_tools::dialog_gate().map_err(|err| err.to_string())
}

use lca_ext_abi::host::tool::lca::host::ui_dialogs::{Answer, Pick, Question};
use lca_protocol::CapabilityError;

/// The `ui-dialogs` import (gh #124/gh #172): through the session's
/// live slot, or the denied values with nothing installed (the
/// headless contract). Every world shares the one canonical import
/// name, so the tool world's registration serves all four.
impl lca_ext_abi::host::tool::lca::host::ui_dialogs::Host for HostState {
    fn confirm(&mut self, title: String, message: String) -> Result<bool, String> {
        gate()?;
        Ok(self.dialogs.confirm(&title, &message))
    }
    fn select(&mut self, title: String, options: Vec<String>) -> Result<Option<String>, String> {
        gate()?;
        Ok(self.dialogs.select(&title, &options))
    }
    fn input(
        &mut self,
        label: String,
        placeholder: Option<String>,
    ) -> Result<Option<String>, String> {
        gate()?;
        Ok(self.dialogs.input(&label, placeholder.as_deref()))
    }
    /// The multi-line editor (gh #407 §4.8): the same slot, one more question.
    ///
    /// The answer is a `single string` by ABI - a host keeps its line framing
    /// whatever the payload holds, which is why the wire record that carries it
    /// splits on LF bytes only.
    fn editor(&mut self, title: String, prefill: Option<String>) -> Result<Option<String>, String> {
        gate()?;
        Ok(self.dialogs.editor(&title, prefill.as_deref()))
    }
    fn notify(&mut self, message: String, level: String) {
        if gate().is_err() {
            return;
        }
        self.dialogs.notify(&message, &level);
    }

    /// A tabbed questionnaire (gh #407): map the WIT records both ways.
    ///
    /// The loop-thread refusal is an **error** here, like `select`, and not
    /// a silent dismissal: a guest asking from `render` would otherwise read
    /// "the user declined" as an answer. `Ok(None)` is kept for the honest
    /// dismissal the surface reports (Esc) and for the headless slot, whose
    /// default answers nothing - a difference the guest can act on.
    fn questionnaire(
        &mut self,
        title: String,
        questions: Vec<Question>,
    ) -> Result<Option<Vec<Answer>>, String> {
        gate()?;
        let asked: Vec<lca_permissions::Question> = questions
            .into_iter()
            .map(|question| lca_permissions::Question {
                header: question.header,
                prompt: question.prompt,
                options: question.options,
                multiple: question.multiple,
            })
            .collect();
        Ok(self.dialogs.questionnaire(&title, &asked).map(|answers| {
            answers
                .into_iter()
                .map(|answer| Answer {
                    header: answer.header,
                    picks: answer
                        .picks
                        .into_iter()
                        .map(|pick| Pick {
                            text: pick.text,
                            custom: pick.custom,
                        })
                        .collect(),
                })
                .collect()
        }))
    }
}

/// Shared `tools` import logic (gh #77): one tool calling another
/// through the host. Both the `tool` and `tool-catalog` worlds import
/// the identical interface, so the two impls below share these
/// helpers and map one answer onto each world's generated types.
use lca_ext_abi::host::tool::lca::host::tools::{
    ActiveToolsResult, NestedResult, NestedRichResult, ToolDescription, ToolName, ToolNamespace,
};
use lca_ext_abi::host::tool_catalog::lca::host::tools::{
    ActiveToolsResult as CatalogActiveToolsResult, NestedResult as CatalogNestedResult,
    NestedRichResult as CatalogNestedRichResult, ToolDescription as CatalogToolDescription,
    ToolName as CatalogToolName, ToolNamespace as CatalogToolNamespace,
};

impl HostState {
    /// The grant gate every `tools` function passes first: without
    /// the manifest grant the import refuses and records (FR-PERM-3),
    /// and without a loaded registry there is nothing to call through.
    fn tools_gate(&self) -> Result<std::sync::Arc<dyn lca_ext_abi::ToolsRegistryView>, String> {
        if let Err(err) = self.cap.check_tools() {
            return Err(err.to_string());
        }
        // Gh #622: the turn's own surface wins. The handle slot is the fallback
        // for a caller that did not hand one in (a test, an embedder), and it is
        // per handle - shared across sessions - which is why it is not the first
        // answer.
        if let Some(view) = &self.call_tools_view {
            return Ok(view.clone());
        }
        self.tools_view
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
            .ok_or_else(|| "no turn is running to serve tools".to_string())
    }

    fn tools_call(
        &mut self,
        name: &str,
        arguments: &str,
    ) -> Result<lca_protocol::ToolResult, String> {
        let view = self.tools_gate()?;
        let Some(parent) = self.executing_call.clone() else {
            return Err("no tool call is executing on this store".to_string());
        };
        let Some(slot) = view.nested_slot() else {
            return Err("no turn is running to serve the nested call".to_string());
        };
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        let request = lca_ext_abi::NestedCall {
            parent_call_id: parent,
            name: name.to_string(),
            arguments: arguments.to_string(),
            reply: reply_tx,
        };
        // The turn serves on its own task while this thread waits; a
        // dead turn drops the reply, which reads as a failure, never
        // a hang of the host itself (the guest still burns fuel).
        if slot.send(request).is_err() {
            return Err("the turn is gone; the nested call was dropped".to_string());
        }
        match reply_rx.recv() {
            Ok(result) => Ok(result),
            Err(_) => Err("the turn dropped the nested call".to_string()),
        }
    }

    fn tools_execute_answer(&mut self, name: &str, arguments: &str) -> (String, bool, String) {
        match self.tools_call(name, arguments) {
            Ok(result) => (
                result.call_id,
                result.status != lca_protocol::ToolResultStatus::Ok,
                result.content,
            ),
            Err(content) => (String::new(), true, content),
        }
    }

    fn tools_execute_rich_answer(&mut self, name: &str, arguments: &str) -> ToolsOutcome {
        match self.tools_call(name, arguments) {
            Ok(result) => {
                // Structured content crosses only when the tool declares an
                // output schema and returned a payload (gh #192 P2).
                let structured_content = match self
                    .tools_gate()
                    .ok()
                    .and_then(|view| view.describe_tool(name))
                {
                    Some(spec) if spec.output_schema.is_some() => result
                        .extras
                        .get(lca_protocol::ToolSpec::STRUCTURED_CONTENT_KEY)
                        .cloned(),
                    _ => None,
                };
                ToolsOutcome {
                    call_id: result.call_id,
                    is_error: result.status != lca_protocol::ToolResultStatus::Ok,
                    content: result.content,
                    structured_content,
                    images: result.images,
                }
            }
            Err(content) => ToolsOutcome {
                call_id: String::new(),
                is_error: true,
                content,
                structured_content: None,
                images: Vec::new(),
            },
        }
    }

    fn tools_describe_answer(&mut self, name: &str) -> Option<lca_protocol::ToolSpec> {
        let view = self.tools_gate().ok()?;
        view.describe_tool(name)
    }
}

/// One `tools` call's rich answer (gh #192 P2), before mapping to whichever
/// world's generated `nested-rich-result` the caller imports.
struct ToolsOutcome {
    call_id: String,
    is_error: bool,
    content: String,
    structured_content: Option<String>,
    images: Vec<lca_protocol::ImageContent>,
}

impl lca_ext_abi::host::tool::lca::host::tools::Host for HostState {
    fn execute_tool(&mut self, name: String, arguments: String) -> NestedResult {
        let (call_id, is_error, content) = self.tools_execute_answer(&name, &arguments);
        NestedResult {
            call_id,
            is_error,
            content,
        }
    }
    fn execute_tool_rich(&mut self, name: String, arguments: String) -> NestedRichResult {
        let outcome = self.tools_execute_rich_answer(&name, &arguments);
        NestedRichResult {
            call_id: outcome.call_id,
            is_error: outcome.is_error,
            content: outcome.content,
            structured_content: outcome.structured_content,
            images: outcome
                .images
                .into_iter()
                .map(
                    |image| lca_ext_abi::host::tool::lca::host::tools::ImageContent {
                        media_type: image.media_type,
                        bytes: image.bytes,
                    },
                )
                .collect(),
        }
    }
    fn describe_tool(&mut self, name: String) -> Option<ToolDescription> {
        let spec = self.tools_describe_answer(&name)?;
        Some(ToolDescription {
            name: spec.name,
            description: spec.description,
            parameters: spec.parameters.to_string(),
            output_schema: spec.output_schema.map(|schema| schema.to_string()),
            namespace: spec.namespace.map(|namespace| ToolNamespace {
                name: namespace.name,
                description: namespace.description,
                instructions: namespace.instructions,
            }),
        })
    }
    fn list_tools(&mut self) -> Vec<ToolName> {
        self.tools_gate()
            .map(|view| view.callable_names())
            .unwrap_or_default()
            .into_iter()
            .map(|(name, description)| ToolName { name, description })
            .collect()
    }
    fn set_active_tools(&mut self, names: Vec<String>) -> ActiveToolsResult {
        let (applied, ignored) = self
            .tools_gate()
            .map(|view| view.set_active_tools(&names))
            .unwrap_or_default();
        ActiveToolsResult { applied, ignored }
    }
    fn get_active_tools(&mut self) -> Vec<String> {
        self.tools_gate()
            .map(|view| view.active_tools())
            .unwrap_or_default()
    }
}

impl lca_ext_abi::host::tool_catalog::lca::host::tools::Host for HostState {
    fn execute_tool(&mut self, name: String, arguments: String) -> CatalogNestedResult {
        let (call_id, is_error, content) = self.tools_execute_answer(&name, &arguments);
        CatalogNestedResult {
            call_id,
            is_error,
            content,
        }
    }
    fn execute_tool_rich(&mut self, name: String, arguments: String) -> CatalogNestedRichResult {
        let outcome = self.tools_execute_rich_answer(&name, &arguments);
        CatalogNestedRichResult {
            call_id: outcome.call_id,
            is_error: outcome.is_error,
            content: outcome.content,
            structured_content: outcome.structured_content,
            images: outcome
                .images
                .into_iter()
                .map(
                    |image| lca_ext_abi::host::tool_catalog::lca::host::tools::ImageContent {
                        media_type: image.media_type,
                        bytes: image.bytes,
                    },
                )
                .collect(),
        }
    }
    fn describe_tool(&mut self, name: String) -> Option<CatalogToolDescription> {
        let spec = self.tools_describe_answer(&name)?;
        Some(CatalogToolDescription {
            name: spec.name,
            description: spec.description,
            parameters: spec.parameters.to_string(),
            output_schema: spec.output_schema.map(|schema| schema.to_string()),
            namespace: spec.namespace.map(|namespace| CatalogToolNamespace {
                name: namespace.name,
                description: namespace.description,
                instructions: namespace.instructions,
            }),
        })
    }
    fn list_tools(&mut self) -> Vec<CatalogToolName> {
        self.tools_gate()
            .map(|view| view.callable_names())
            .unwrap_or_default()
            .into_iter()
            .map(|(name, description)| CatalogToolName { name, description })
            .collect()
    }
    fn set_active_tools(&mut self, names: Vec<String>) -> CatalogActiveToolsResult {
        let (applied, ignored) = self
            .tools_gate()
            .map(|view| view.set_active_tools(&names))
            .unwrap_or_default();
        CatalogActiveToolsResult { applied, ignored }
    }
    fn get_active_tools(&mut self) -> Vec<String> {
        self.tools_gate()
            .map(|view| view.active_tools())
            .unwrap_or_default()
    }
}

/// The `ui` world's ambient imports (gh #407 §4.4): the push half of the
/// pull-only region model.
///
/// Both calls are delivery, not state: the interface installed a callback per
/// session, and the slot's emptiness is the headless fence. A guest calls
/// `request_redraw` after its own async work changes what `render(region)`
/// would answer - never per frame, because the interface pulls every frame
/// anyway and a per-frame request is gh #389's bug. Coalescing belongs to the
/// interface's frame scheduler, so ten requests in one tick are one frame.
impl lca_ext_abi::host::ui::lca::host::ui::Host for HostState {
    /// Gh #407 §4.7: stamped with the session generation this **call** began in
    /// (`arm` captured it). A guest's async work that started before the reader
    /// switched sessions, jumped branches or reloaded has its ask dropped here
    /// instead of waking the new session's interface.
    fn request_redraw(&mut self) {
        self.ui_host.request_redraw_from(self.ui_generation);
    }

    /// Stamped like `request_redraw`: a stale `close-modal` must never close the
    /// modal the *new* session has open.
    fn close_modal(&mut self) {
        self.ui_host.close_modal_from(self.ui_generation);
    }

    /// The current session UI generation: the lease an extension checks before
    /// reusing session-keyed state, and before its own long poll keeps going.
    fn session_generation(&mut self) -> u64 {
        self.ui_host.generation()
    }

    /// The active branch's stored value for this extension's `key` (gh #407
    /// §4.7). `none` when there is no record, or when the newest write cleared
    /// it: a widget starts empty, never failed.
    fn read_state(&mut self, key: String) -> Option<String> {
        self.cap.read_ui_state(&key)
    }

    /// Persist this extension's widget state for `key` into the session log on
    /// the active branch; `value: none` clears it.
    fn write_state(
        &mut self,
        key: String,
        value: Option<String>,
    ) -> Result<(), lca_ext_abi::host::ui::lca::host::ui::Error> {
        self.cap
            .write_ui_state(&key, value.as_deref())
            .map_err(ui_state_error)
    }
}

/// One capability refusal as the `ui` import's error: the key/value rule is
/// `invalid`, a missing grant or session is `permission`, and the store's own
/// refusal is `io` - the same three-way shape the `state` bag uses.
fn ui_state_error(err: CapabilityError) -> lca_ext_abi::host::ui::lca::host::ui::Error {
    use lca_ext_abi::host::ui::lca::host::ui::Error as E;
    match err {
        CapabilityError::Invalid(detail) => E::Invalid(detail),
        CapabilityError::Permission(detail) | CapabilityError::NotGranted(detail) => {
            E::Permission(detail)
        }
        CapabilityError::NotFound(detail)
        | CapabilityError::Io(detail)
        | CapabilityError::Timeout(detail) => E::Io(detail),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Verifies: gh #124, extended by gh #407 - every dialog is refused on the
    // loop thread with the message the guest can read, and allowed anywhere
    // else. The row pins the **gate** rather than one arm because the arms are
    // the same three lines five times over; what it cannot prove is that each
    // arm calls it, which is why the gate returns `Result` instead of a `bool`
    // (an arm that forgets it does not compile with `?` dropped for a value).
    #[test]
    fn the_dialog_gate_refuses_on_the_loop_thread_and_allows_off_it() {
        assert!(gate().is_ok(), "a worker thread (a tool, a hook) may ask");
        let refused = without_dialogs(gate);
        assert_eq!(
            refused,
            Err(lca_tools::LOOP_THREAD_DENIAL.to_string()),
            "loop-thread dispatch refuses with the guest-readable reason"
        );
        // Nested and restored: the flag is saved and put back, so a tool
        // dispatched from inside an interaction still sees the refusal lifted
        // outside the nested call.
        without_dialogs(|| {
            assert!(gate().is_err(), "inside dispatch");
            without_dialogs(|| assert!(gate().is_err(), "nested"));
        });
        assert!(gate().is_ok(), "restored after the outer call");
    }
}
