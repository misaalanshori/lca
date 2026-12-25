//! Structured task-transition handoffs (gh #196): `/handoff [instructions]`
//! snapshots the session, summarizes it through the host's `completion`
//! capability, saves the document under `.lca/extensions/handoff/`, and injects
//! it back as a fresh checkpoint.
//!
//! The pipeline core ([`run_handoff`]) is a pure function of its dependencies so
//! the whole shape is testable without a host; [`handoff_plan`] is the thin
//! shell that turns its outcome into the ordered plan a command answers with
//! (gh #123), and each delivery mode supplies the three host calls - the turns
//! (`lca:host/session-turns`), the one-shot summary (`lca:host/completion`) and the
//! artifact write (`lca:host/fs`).
//!
//! Until gh #354 the turns had no channel at all, and the command answered with a
//! static notice naming the seam. The 0.7 line added the feed (ADR-0052) *and*
//! gave this world the `completion` and `fs` imports it had always declared in
//! its manifest and could never call - which is the other half of why the notice
//! existed.
//!
//! # Unsafe-code exemption
//!
//! The `wasm32` half carries generated `wit-bindgen` export shims; the module
//! holds the allowance.

#![deny(unsafe_code)]

/// The manifest this form ships with (single source for
/// [`manifest_grants`]; a test keeps them in step).
pub const MANIFEST: &str = include_str!("../extension.toml");

/// The grants the manifest declares: the `completion` capability for
/// one-shot summarization, plus read-write on the workspace for the
/// artifact directory - nothing else.
#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::expect_used)] // the extension's own literal manifest patterns are valid by construction.
pub fn manifest_grants() -> lca_tools::CapabilityGrants {
    lca_tools::CapabilityGrants {
        fs: vec![
            lca_permissions::ScopeGrant::parse("workspace", lca_permissions::FsMode::ReadWrite)
                .expect("the manifest's own scope parses"),
        ],
        fs_declared: true,
        completion: true,
        ..Default::default()
    }
}

/// One conversation turn the handoff summarizes: the shape the host's turn feed
/// supplies (gh #354), flattened from the ABI's `message` record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turn {
    /// `user`, `assistant`, or `tool`.
    pub role: String,
    /// The turn's text.
    pub text: String,
}

/// One feed message, in the shape the summarization prompt reads.
///
/// `calls` names the tools an assistant message asked for. A message that asked
/// for tools and said nothing would otherwise arrive as an empty line, and a
/// handoff reader needs to know *that work happened* - the call's arguments and
/// its result are already in the following messages when the session has them, so
/// only the names are added, and only when the message has no text of its own.
pub fn turn(role: &str, text: &str, calls: &[String]) -> Turn {
    let mut text = text.to_string();
    if text.trim().is_empty() && !calls.is_empty() {
        text = format!("(called {})", calls.join(", "));
    }
    Turn {
        role: role.to_string(),
        text,
    }
}

/// The handoff artifact directory, workspace-relative.
pub const HANDOFF_DIR: &str = ".lca/extensions/handoff";

/// What an empty session reports instead of summarizing nothing.
pub const EMPTY_SESSION_MESSAGE: &str = "Nothing to hand off (session has not started)";

/// The transcript budget into the summarization prompt: turns are
/// newest-first and cut when the budget runs out, so a long session
/// still fits (the summary covers the tail, which is what the next
/// session continues).
pub const TRANSCRIPT_BUDGET: usize = 12_000;

/// What a cut transcript says, so the model knows it read an excerpt rather than a
/// complete session (gh #634). Counted against the budget.
pub const TRUNCATION_MARKER: &str = "\n… (transcript truncated)\n";

/// Build the one-shot summarization prompt: the transcript plus the
/// four required sections, steered by the inline instructions.
pub fn build_summarization_prompt(turns: &[Turn], instructions: &str) -> String {
    let mut prompt = String::from(
        "Summarize this session as a task handoff document with exactly these sections:\n\
         \n\
         ## Completed Tasks\n\
         What was accomplished and verified.\n\
         \n\
         ## Architectural Decisions\n\
         Key trade-offs or design choices made during the session.\n\
         \n\
         ## Current State\n\
         Modified files, active branch, and passing/failing tests.\n\
         \n\
         ## Remaining Next Steps\n\
         Bulleted tasks for the next phase.\n",
    );
    if !instructions.trim().is_empty() {
        prompt.push_str("\nFocus: ");
        prompt.push_str(instructions.trim());
        prompt.push('\n');
    }
    prompt.push_str("\nSession transcript (newest first):\n");
    let mut budget = TRANSCRIPT_BUDGET;
    let mut emitted = false;
    for turn in turns.iter().rev() {
        let line = format!("[{}] {}\n", turn.role, turn.text);
        if line.len() <= budget {
            budget -= line.len();
            prompt.push_str(&line);
            emitted = true;
            continue;
        }
        // Gh #634: the newest turn can be larger than the whole budget (a pasted
        // log, a long file dump). Breaking on the first iteration left the
        // transcript section **empty**, so the model summarized nothing and the
        // handoff document was hollow - strictly worse than truncating. Cut the
        // newest turn on a character boundary and say it was cut; older turns are
        // still dropped, because the summary covers the tail.
        if !emitted {
            let room = budget.saturating_sub(TRUNCATION_MARKER.len());
            let cut = line.floor_char_boundary(room);
            prompt.push_str(&line[..cut]);
            prompt.push_str(TRUNCATION_MARKER);
        }
        break;
    }
    prompt
}

/// The artifact filename for a timestamp.
pub fn artifact_filename(timestamp: u64) -> String {
    format!("{HANDOFF_DIR}/handoff-{timestamp}.md")
}

/// Wrap the summary with its provenance: instructions that steered
/// it and the timestamp it was taken at.
pub fn format_artifact(summary: &str, instructions: &str, timestamp: u64) -> String {
    let mut text = String::from("# Session Handoff\n");
    text.push_str(&format!("\nTaken at timestamp {timestamp}.\n"));
    if !instructions.trim().is_empty() {
        text.push_str("\nSteered by: ");
        text.push_str(instructions.trim());
        text.push('\n');
    }
    text.push('\n');
    text.push_str(summary);
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text
}

/// A finished handoff: the document for the session, plus the
/// artifact path when one was written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffOutcome {
    /// The handoff document (or the empty-session message).
    pub document: String,
    /// Where the artifact landed, when one was written.
    pub artifact: Option<String>,
}

/// The whole pipeline: prompt from turns, summary from completion,
/// artifact to the filesystem, document back. Empty turns short
/// out before completion; a failed completion propagates and writes
/// nothing.
pub fn run_handoff(
    turns: &[Turn],
    instructions: &str,
    complete: impl FnOnce(String) -> Result<String, String>,
    write_artifact: impl FnOnce(&str, &str) -> Result<(), String>,
    timestamp: u64,
) -> Result<HandoffOutcome, String> {
    if turns.is_empty() {
        return Ok(HandoffOutcome {
            document: EMPTY_SESSION_MESSAGE.to_string(),
            artifact: None,
        });
    }
    let summary = complete(build_summarization_prompt(turns, instructions))?;
    let path = artifact_filename(timestamp);
    let text = format_artifact(&summary, instructions, timestamp);
    write_artifact(&path, &text)?;
    Ok(HandoffOutcome {
        document: summary,
        artifact: Some(path),
    })
}

/// One `/handoff` invocation's answer, as the ordered plan a command returns
/// (gh #123): the artifact's location, then the document itself as the session's
/// next checkpoint.
///
/// The two host calls arrive as closures so this stays a pure function of its
/// dependencies - the native handle and the WASM bridge differ only in how they
/// reach `completion` and `fs`, which is exactly what the conformance diff
/// compares.
///
/// The document is delivered with `send-message`, not `submit-prompt`: #196 says
/// the handoff becomes the session's fresh starting point, and the reader may
/// have been typing something they do not want replaced.
pub fn handoff_plan(
    turns: &[Turn],
    instructions: &str,
    complete: impl FnOnce(String) -> Result<String, String>,
    write_artifact: impl FnOnce(&str, &str) -> Result<(), String>,
    timestamp: u64,
) -> Vec<lca_protocol::CommandEffect> {
    use lca_protocol::CommandEffect;
    match run_handoff(turns, instructions, complete, write_artifact, timestamp) {
        Ok(HandoffOutcome {
            document,
            artifact: Some(path),
        }) => vec![
            CommandEffect::ShowWidget(format!("handoff written to {path}")),
            CommandEffect::SendMessage(document),
        ],
        // No artifact: the empty-session message, which is an answer, not a
        // failure (the pipeline never reached completion).
        Ok(HandoffOutcome {
            document,
            artifact: None,
        }) => vec![CommandEffect::ShowWidget(document)],
        Err(reason) => vec![CommandEffect::ShowWidget(format!(
            "the handoff could not be completed: {reason}"
        ))],
    }
}

/// The wall clock the artifact's filename is stamped with, in milliseconds.
///
/// Two modes, one number's origin: the native half could ask `lca-session`, but
/// the WASM half cannot, and a filename whose unit differed between the two
/// deliveries would be a bug nobody would ever see in a test that only runs one.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

/// The `/handoff` command spec the host lists and tab-completes.
pub fn handoff_command_spec() -> lca_protocol::CommandSpec {
    lca_protocol::CommandSpec {
        name: "handoff".to_string(),
        hint: "[instructions]".to_string(),
        completion: lca_protocol::Completion::None,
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

    /// The native handle. The `completion` backend and the session-turn feed ride
    /// the engine, and both are installed there by the host (gh #354): this handle
    /// only asks the same `Capabilities` the WASM bridge reaches through an
    /// import, which is what keeps the two delivery modes one implementation.
    pub struct Handoff {
        cap: Arc<lca_tools::Capabilities>,
    }

    impl Handoff {
        /// Build from the engine whose manifest grants carry
        /// `completion` and workspace `fs`.
        pub fn new(cap: Arc<lca_tools::Capabilities>) -> Handoff {
            Handoff { cap }
        }
    }

    impl ExtensionDispatch for Handoff {
        fn name(&self) -> &str {
            "handoff"
        }

        fn delivery(&self) -> DeliveryMode {
            DeliveryMode::Native
        }

        fn worlds(&self) -> Vec<World> {
            vec![World::Command]
        }

        fn tool_specs(&self) -> Result<Vec<lca_protocol::ToolSpec>, DispatchError> {
            Err(DispatchError::MissingWorld {
                extension: "handoff".to_string(),
                world: "tool",
            })
        }

        fn execute_tool<'a>(
            &'a self,
            _call: &'a lca_protocol::ToolCall,
        ) -> DispatchFuture<'a, Result<lca_protocol::ToolResult, DispatchError>> {
            Box::pin(std::future::ready(Err(DispatchError::MissingWorld {
                extension: "handoff".to_string(),
                world: "tool",
            })))
        }

        fn command_specs(&self) -> Result<Vec<lca_protocol::CommandSpec>, DispatchError> {
            Ok(vec![handoff_command_spec()])
        }

        fn invoke_command(
            &self,
            _name: &str,
            argument: &str,
        ) -> Result<Vec<lca_protocol::CommandEffect>, DispatchError> {
            Ok(self.handoff(argument))
        }

        /// Install the session-turn feed (gh #354). Anything else downcasts to
        /// nothing and is ignored, like every other type-free install.
        fn set_turn_source(&self, turns: &Arc<dyn std::any::Any + Send + Sync>) {
            if let Ok(shared) = turns.clone().downcast::<lca_tools::SharedTurns>() {
                self.cap.set_turn_source(shared.0.clone());
            }
        }

        fn transform_messages(
            &self,
            _messages: Vec<lca_protocol::ChatMessage>,
        ) -> DispatchFuture<
            'static,
            Result<Result<Vec<lca_protocol::ChatMessage>, String>, DispatchError>,
        > {
            Box::pin(std::future::ready(Err(DispatchError::MissingWorld {
                extension: "handoff".to_string(),
                world: "context-transform",
            })))
        }
    }

    impl Handoff {
        /// The native `/handoff`: the same three host calls the WASM bridge makes
        /// through imports, answered by the same capability engine.
        fn handoff(&self, argument: &str) -> Vec<lca_protocol::CommandEffect> {
            let turns: Vec<Turn> = self
                .cap
                .recent_turns(u32::MAX)
                .into_iter()
                .map(|message| {
                    let calls: Vec<String> = message
                        .tool_calls
                        .iter()
                        .map(|call| call.name.clone())
                        .collect();
                    turn(message.role.as_str(), &message.text, &calls)
                })
                .collect();
            let complete = |prompt: String| -> Result<String, String> {
                // One user message: the prompt already carries the four sections
                // and the transcript, and a system role here would be a second
                // set of instructions the host's prompt did not write.
                let messages = vec![lca_protocol::ChatMessage::text(
                    lca_protocol::MessageRole::User,
                    prompt,
                )];
                self.cap
                    .complete(messages)
                    .map(|(text, _usage)| text)
                    .map_err(|err| err.to_string())
            };
            let write = |path: &str, text: &str| -> Result<(), String> {
                self.cap
                    .fs_write("workspace", path, text.as_bytes())
                    .map_err(|err| err.to_string())
            };
            handoff_plan(&turns, argument, complete, write, now_ms())
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::Handoff;

// ---------------------------------------------------------------------------
// WASM delivery mode: the command world behind the host's imports
// ---------------------------------------------------------------------------

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims
mod wasm_mode {
    wit_bindgen::generate!({
        path: "../../wit",
        world: "command",
        export_macro_name: "export_handoff",
        with: {
            "lca:host/ui-dialogs@0.7.0": generate,
            // Gh #354: the feed, and the two imports this world gained with it
            // (`completion` and `fs` had always been in the manifest and never
            // reachable from a command).
            "lca:host/session-turns@0.7.0": generate,
            "lca:host/completion@0.7.0": generate,
            "lca:host/fs@0.7.0": generate,
            "lca:host/types@0.7.0": generate,
            "lca:host/state@0.7.0": generate,
            "lca:host/session-control@0.7.0": generate,
            "lca:host/net@0.7.0": generate,
            // Gh #168 slice 3: the command world's additive credentials import.
            "lca:host/credentials@0.7.0": generate,
            "lca:host/trust@0.7.0": generate,
        "lca:host/log@0.7.0": generate,
    },
    });

    use exports::lca::ext::command_spec::{Completion, Guest as SpecGuest, Spec};
    use exports::lca::ext::invoke::{Effect, Guest as InvokeGuest};
    use lca::host::{completion, fs, session_turns};

    /// The typed completion in the WIT shape (gh #123). The case names differ only
    /// where WIT's grammar forced them (`candidates`, because `list` is a keyword).
    fn wit_completion(completion: lca_protocol::Completion) -> Completion {
        match completion {
            lca_protocol::Completion::None => Completion::None,
            lca_protocol::Completion::File => Completion::File,
            lca_protocol::Completion::List(items) => Completion::Candidates(items),
        }
    }

    /// One command's ordered plan, in the WIT shape (gh #123).
    ///
    /// `AttachImage` is host-only (the built-in `/attach`); a guest never produces it,
    /// so it is dropped rather than given an invented encoding.
    fn wit_effects(effects: Vec<lca_protocol::CommandEffect>) -> Vec<Effect> {
        use lca_protocol::CommandEffect;
        effects
            .into_iter()
            .filter_map(|effect| match effect {
                CommandEffect::InsertText(text) => Some(Effect::InsertText(text)),
                CommandEffect::SubmitPrompt(text) => Some(Effect::SubmitPrompt(text)),
                CommandEffect::SendMessage(text) => Some(Effect::SendMessage(text)),
                CommandEffect::SwitchSession(id) => Some(Effect::SwitchSession(id)),
                CommandEffect::SetModel(id) => Some(Effect::SetModel(id)),
                CommandEffect::ShowWidget(text) => Some(Effect::ShowWidget(text)),
                CommandEffect::Confirm(prompt) => Some(Effect::Confirm(prompt)),
                CommandEffect::None => Some(Effect::None),
                CommandEffect::AttachImage { .. } => None,
            })
            .collect()
    }

    pub struct HandoffWasm;

    impl SpecGuest for HandoffWasm {
        fn get_spec() -> Spec {
            let spec = super::handoff_command_spec();
            Spec {
                name: spec.name,
                hint: spec.hint,
                completion: wit_completion(spec.completion),
                extras: Vec::new(),
            }
        }
    }

    impl InvokeGuest for HandoffWasm {
        fn run(argument: String) -> Vec<Effect> {
            // Gh #354: the same three host calls the native handle makes, reached
            // through the ABI instead of directly. `u32::MAX` asks for everything
            // the host will give; the host caps it (`MAX_TURNS`), which is the
            // point - a guest cannot pull an unbounded document.
            let turns: Vec<super::Turn> = session_turns::get_recent_turns(u32::MAX)
                .into_iter()
                .map(|message| {
                    let calls: Vec<String> = message
                        .tool_calls
                        .iter()
                        .map(|call| call.name.clone())
                        .collect();
                    // Gh #149: the feed's role is a `message-role` enum, so the
                    // document's heading cannot be spelled `"Assistant"`.
                    let role = match message.role {
                        lca::host::types::MessageRole::System => "system",
                        lca::host::types::MessageRole::User => "user",
                        lca::host::types::MessageRole::Assistant => "assistant",
                        lca::host::types::MessageRole::Tool => "tool",
                    };
                    super::turn(role, &message.content, &calls)
                })
                .collect();
            let complete = |prompt: String| -> Result<String, String> {
                let messages = vec![completion::Message {
                    role: lca::host::types::MessageRole::User,
                    content: prompt,
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                    extras: Vec::new(),
                }];
                completion::request(&messages)
                    .map(|response| response.text)
                    .map_err(|err| format!("{err:?}"))
            };
            let write = |path: &str, text: &str| -> Result<(), String> {
                fs::write("workspace", path, text.as_bytes()).map_err(|err| format!("{err:?}"))
            };
            wit_effects(super::handoff_plan(
                &turns,
                &argument,
                complete,
                write,
                super::now_ms(),
            ))
        }
    }

    export_handoff!(HandoffWasm);
}
