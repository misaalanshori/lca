//! The default compaction strategy (FR-SESS-5, ADR-0015): turn the
//! candidate range into one summary, asking the active provider through
//! the `completion` capability when it is granted and falling back to a
//! mechanical excerpt summary when it is not - a strategy with no
//! capability still works, which is the whole point of keeping the two
//! separable.
//!
//! Both delivery modes share this file: the native handle speaks the
//! capability engine directly, the guest speaks the host's
//! `completion` import.
//!
//! # Unsafe-code exemption
//!
//! The `wasm32` half carries generated `wit-bindgen` export shims; the
//! module holds the allowance.

#![deny(unsafe_code)]

/// The manifest this form ships with (single source for
/// [`manifest_grants`]; a test keeps them in step).
pub const MANIFEST: &str = include_str!("../extension.toml");

/// The grants the manifest declares: `completion` only.
#[cfg(not(target_arch = "wasm32"))]
pub fn manifest_grants() -> lca_tools::CapabilityGrants {
    lca_tools::CapabilityGrants {
        completion: true,
        ..Default::default()
    }
}

/// The instruction the summarization call carries: pi's structured
/// context checkpoint (compaction.ts' exact sections, which self-limit)
/// plus an explicit word bound, so the answer stays well inside the
/// request's generation budget (`SUMMARIZATION_MAX_TOKENS`, gh #169)
/// instead of rambling into whatever cap exists.
const SUMMARY_PROMPT: &str = r#"Summarize the conversation excerpt below as a structured checkpoint that another LLM will use to continue the work. Use this exact format:

## Goal
[What the user is trying to accomplish.]

## Constraints & Preferences
- [What the user asked for, or "(none)"]

## Progress
### Done
- [x] [completed work]

### In Progress
- [ ] [current work]

### Blocked
- [Blockers, or none]

## Key Decisions
- **[decision]**: [rationale]

## Next Steps
1. [Ordered next actions]

## Critical Context
- [Exact file paths, function names, and error messages to preserve]

Keep each section concise and the whole summary under 300 words. Reply with the summary only."#;

/// One candidate record reduced to what a summary needs: its kind and
/// its raw JSON body (both modes hand over the same shape).
pub type Excerpt = (String, String);

/// Whether a JSON body is the host's previous-summary marker
/// ([`lca_protocol::PREVIOUS_SUMMARY_TYPE`], gh #36 phase 2).
pub fn is_previous_summary_body(body: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|value| {
            value
                .get("custom_type")
                .and_then(|t| t.as_str())
                .map(str::to_string)
        })
        .is_some_and(|t| t == lca_protocol::PREVIOUS_SUMMARY_TYPE)
}

/// The text a record contributes, read out of its JSON body by kind so
/// both delivery modes render identically.
pub fn record_text(kind: &str, body: &str) -> String {
    let value: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    match kind {
        "user" => value
            .get("content")
            .and_then(|c| c.as_str())
            .unwrap_or_default()
            .to_string(),
        "assistant" => {
            let blocks = value.get("content").and_then(|c| c.as_array());
            match blocks {
                Some(blocks) => blocks
                    .iter()
                    .filter_map(|block| block.get("text").and_then(|t| t.as_str()))
                    .map(str::trim)
                    .collect::<Vec<_>>()
                    .join(" "),
                None => String::new(),
            }
        }
        "tool-call" => format!(
            "-> {}({})",
            value.get("name").and_then(|n| n.as_str()).unwrap_or("tool"),
            value
                .get("arguments")
                .and_then(|a| a.as_str())
                .unwrap_or("")
        ),
        "tool-result" => format!(
            "[{}] {}",
            value
                .get("status")
                .and_then(|s| s.as_str())
                .unwrap_or("result"),
            value
                .get("content")
                .and_then(|c| c.as_str())
                .unwrap_or_default()
        ),
        // A re-compaction's range covers the previous compaction record;
        // its summary must carry forward, or every earlier fact is lost.
        "compaction" => value
            .get("summary")
            .and_then(|s| s.as_str())
            .unwrap_or_default()
            .to_string(),
        // The host's previous-summary marker (gh #36 phase 2): the
        // latest summary rides in-band so the strategy refines it.
        // Any other custom record stays a placeholder.
        "custom" => {
            let is_previous = value
                .get("custom_type")
                .and_then(|t| t.as_str())
                .is_some_and(|t| t == lca_protocol::PREVIOUS_SUMMARY_TYPE);
            if is_previous {
                value
                    .get("data")
                    .and_then(|d| d.get("text"))
                    .and_then(|t| t.as_str())
                    .unwrap_or_default()
                    .to_string()
            } else {
                "[custom]".to_string()
            }
        }
        other => format!("[{other}]"),
    }
}

/// The iteration instruction appended when a previous summary rides
/// along (gh #36 phase 2, pi's update shape compressed): merge the new
/// messages into it instead of restarting.
const UPDATE_PARAGRAPH: &str = "The <previous-summary> block above holds the existing checkpoint. \
Incorporate the new messages below into the existing summary: preserve its goals, constraints, \
decisions, and critical context unless contradicted or completed, mark finished items done, and \
update next steps. Use the same structured format.";

/// The manual `/compact <instructions>` text a custom record carries, or
/// `None` for every other record (gh #36).
fn compact_instructions_text(body: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let custom_type = value.get("custom_type")?.as_str()?;
    if custom_type != lca_protocol::COMPACT_INSTRUCTIONS_TYPE {
        return None;
    }
    let text = value.get("data")?.get("text")?.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// The model-facing prompt: every excerpt's text, each capped so one
/// enormous tool result cannot crowd out the rest. One call over the
/// whole range: the range is the resolved view, bounded by the window
/// itself, so a single call carries it (gh #169 lead 3 - chunk into
/// bounded passes only if an endpoint ever proves one call cannot).
/// A previous summary rides tagged (gh #36 phase 2) with the iteration
/// instruction appended; the pinned SUMMARY_PROMPT sections stay first.
/// Manual `/compact <instructions>` focus rides as one instruction line
/// (gh #36) and is not repeated as an excerpt.
fn build_prompt(excerpts: &[Excerpt]) -> String {
    let mut prompt = String::from(SUMMARY_PROMPT);
    prompt.push_str("\n\n");
    let instructions = excerpts.iter().find_map(|(kind, body)| {
        (kind == "custom")
            .then(|| compact_instructions_text(body))
            .flatten()
    });
    if let Some(text) = instructions {
        prompt.push_str("The user asked to keep in particular: ");
        prompt.push_str(&text);
        prompt.push('\n');
    }
    let mut iterating = false;
    for (kind, body) in excerpts {
        if kind == "custom" && compact_instructions_text(body).is_some() {
            continue;
        }
        let text = record_text(kind, body);
        let tagged = kind == "custom" && is_previous_summary_body(body);
        iterating = iterating || tagged;
        if tagged {
            prompt.push_str("<previous-summary>\n");
        }
        prompt.push_str(kind);
        prompt.push_str(": ");
        prompt.push_str(&text.chars().take(4000).collect::<String>());
        if tagged {
            prompt.push_str("\n</previous-summary>");
        }
        prompt.push('\n');
    }
    if iterating {
        prompt.push('\n');
        prompt.push_str(UPDATE_PARAGRAPH);
        prompt.push('\n');
    }
    prompt
}

/// The mechanical fallback (ADR-0015's honest low-tech path): the
/// leading user requests and the last exchange, which is what a
/// summary without a model can still get right.
pub fn mechanical_summary(excerpts: &[Excerpt]) -> String {
    let user_lines: Vec<String> = excerpts
        .iter()
        .filter(|(kind, _)| kind == "user")
        .map(|(_, body)| {
            record_text("user", body)
                .chars()
                .take(300)
                .collect::<String>()
        })
        .collect();
    let last = excerpts.last().map(|(kind, body)| {
        format!(
            "{kind}: {}",
            record_text(kind, body)
                .chars()
                .take(300)
                .collect::<String>()
        )
    });
    // Carry forward anything an earlier summary already distilled: a
    // re-compaction's range covers the previous compaction record,
    // and the host's marker rides in-band (gh #36 phase 2).
    //
    // Gh #281: each excerpt is decoded with *its own* kind. This used to
    // pass a hardcoded "compaction", which reads `summary` - a key the
    // host's marker record does not have, because its text lives under
    // `data.text`. Every carried-forward summary therefore rendered as ""
    // and disappeared from the fallback, precisely when the model is
    // unavailable and a long session needs its history most. The filter
    // above is what decides membership; the kind decides how to read it.
    let earlier: Vec<String> = excerpts
        .iter()
        .filter(|(kind, body)| {
            kind == "compaction" || (kind == "custom" && is_previous_summary_body(body))
        })
        .map(|(kind, body)| {
            record_text(kind, body)
                .chars()
                .take(600)
                .collect::<String>()
        })
        // An empty summary carries nothing, so it must not leave a stray
        // "Earlier summary:" header or an empty slot in the joined line.
        .filter(|text| !text.is_empty())
        .collect();
    let earlier_line = if earlier.is_empty() {
        String::new()
    } else {
        format!("\nEarlier summary: {}", earlier.join(" | "))
    };
    format!(
        "Conversation so far ({} messages). Requests: {}{}{}",
        excerpts.len(),
        user_lines.join(" | "),
        earlier_line,
        last.map(|text| format!("\nLast: {text}"))
            .unwrap_or_default()
    )
}

/// Why a completion did not produce a summary.
///
/// Gh #634: the two are **different facts** and used to be one `String`. A
/// strategy with no completion at all (the capability is not declared, or no
/// provider is active) is ADR-0015's ordinary separable state: the mechanical
/// summary, clean. A completion that was attempted and failed is a failure worth
/// a line naming it. Collapsing them sent the first case down the failure path -
/// "summarization failed: the manifest does not declare the completion
/// capability" - so the clean fallback `run_compact`'s `None` arm documents was
/// unreachable: every real caller passes `Some(closure)`.
pub enum CompleteFailure {
    /// No completion is available: the capability is undeclared, or nothing is
    /// serving it. Not a failure - the mechanical summary is the answer.
    Unavailable,
    /// A completion was attempted and failed; the text is why and reaches the
    /// user through the strategy's degradation line.
    Failed(String),
}

/// The completion path: ask for a summary of the built prompt.
pub type CompleteFn<'a> = &'a dyn Fn(&str) -> Result<String, CompleteFailure>;

/// One compaction run: the model's answer when the path works; a failed
/// or empty answer degrades to the mechanical summary behind one honest
/// line that names the failure and the recovery (gh #169) - the strategy
/// never refuses a turn (ADR-0015), but it no longer passes an excerpt
/// off as the model's answer. No completion at all is not a failure:
/// `None` and [`CompleteFailure::Unavailable`] both answer the plain
/// mechanical summary (ADR-0015's separability of strategy from capability).
pub fn run_compact(excerpts: &[Excerpt], complete: Option<CompleteFn<'_>>) -> String {
    let Some(complete) = complete else {
        return mechanical_summary(excerpts);
    };
    match complete(&build_prompt(excerpts)) {
        Ok(summary) if !summary.trim().is_empty() => summary.trim().to_string(),
        Ok(_) => degraded(excerpts, "the model returned an empty summary"),
        Err(CompleteFailure::Unavailable) => mechanical_summary(excerpts),
        Err(CompleteFailure::Failed(reason)) => degraded(excerpts, &reason),
    }
}

/// The honest degradation (gh #169): the excerpt summary still carries
/// the compaction, prefixed by why it was needed and how to retry.
///
/// Gh #594: when the reason is **our own** budget cutting the generation, the
/// line says so. A provider's failure text reads `max_tokens N` as though the
/// endpoint set the limit, and every endpoint LCA talks to would say the same
/// thing - but the budget is the one this session asked for, derived from the
/// model window (`docs/compaction.md`), so the same summary on a larger-window
/// model would not be cut at all. Naming that (and the fix: a bigger window, a
/// bigger budget) is what turns a confusing truncation into a diagnosis.
/// The number stays in the provider's own message; this adds the rule, because
/// the strategy component never sees the budget as a value of its own.
fn degraded(excerpts: &[Excerpt], why: &str) -> String {
    let budget_note = if why.contains("token cap") {
        " (that max_tokens is this session's summarization budget, derived from the \
         model window - not a provider limit; a larger model window gets a larger budget)"
    } else {
        ""
    };
    format!(
        "[summarization failed: {why}{budget_note}; excerpt summary follows - run /compact to retry]\n{}",
        mechanical_summary(excerpts)
    )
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

    /// The native handle over the shared capability engine.
    pub struct CompactionDefault {
        cap: Arc<lca_tools::Capabilities>,
    }

    impl CompactionDefault {
        /// Build from the engine whose manifest grants carry
        /// `completion`.
        pub fn new(cap: Arc<lca_tools::Capabilities>) -> CompactionDefault {
            CompactionDefault { cap }
        }

        /// The engine, for tests that inspect recorded denials.
        pub fn capabilities(&self) -> &Arc<lca_tools::Capabilities> {
            &self.cap
        }
    }

    impl ExtensionDispatch for CompactionDefault {
        fn name(&self) -> &str {
            "compaction-default"
        }

        fn delivery(&self) -> DeliveryMode {
            DeliveryMode::Native
        }

        fn worlds(&self) -> Vec<World> {
            vec![World::Compaction]
        }

        fn tool_specs(&self) -> Result<Vec<lca_protocol::ToolSpec>, DispatchError> {
            Err(DispatchError::MissingWorld {
                extension: "compaction-default".to_string(),
                world: "tool",
            })
        }

        fn execute_tool<'a>(
            &'a self,
            _call: &'a lca_protocol::ToolCall,
        ) -> DispatchFuture<'a, Result<lca_protocol::ToolResult, DispatchError>> {
            Box::pin(std::future::ready(Err(DispatchError::MissingWorld {
                extension: "compaction-default".to_string(),
                world: "tool",
            })))
        }

        fn compact(
            &self,
            records: &[lca_protocol::Record],
        ) -> DispatchFuture<'static, Result<String, DispatchError>> {
            let excerpts: Vec<Excerpt> = records
                .iter()
                .map(|record| {
                    (
                        record.type_tag().to_string(),
                        serde_json::to_string(record).unwrap_or_default(),
                    )
                })
                .collect();
            let cap = self.cap.clone();
            Box::pin(async move {
                tokio::task::spawn_blocking(move || {
                    let complete = |prompt: &str| -> Result<String, CompleteFailure> {
                        let messages = vec![lca_protocol::ChatMessage::text(
                            lca_protocol::MessageRole::User,
                            prompt,
                        )];
                        cap.complete(messages)
                            .map(|(text, _usage)| text)
                            .map_err(|err| match err {
                                // Gh #634: no capability at all is the separable
                                // state, not a failure; an undeclared capability
                                // is still recorded by the engine (FR-PERM-3).
                                lca_protocol::CapabilityError::NotGranted(_)
                                | lca_protocol::CapabilityError::Invalid(_) => {
                                    CompleteFailure::Unavailable
                                }
                                other => CompleteFailure::Failed(other.to_string()),
                            })
                    };
                    run_compact(&excerpts, Some(&complete as CompleteFn<'_>))
                })
                .await
                .map_err(|_| DispatchError::Failed("compaction-default panicked".to_string()))
            })
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::CompactionDefault;

// ---------------------------------------------------------------------------
// WASM delivery mode: the same logic behind the host's completion import
// ---------------------------------------------------------------------------

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims
mod wasm_mode {
    use super::*;

    wit_bindgen::generate!({
        path: "../../wit",
        world: "compaction",
        export_macro_name: "export_compaction",
        with: {
            "lca:host/log@0.7.0": generate,
            "lca:host/completion@0.7.0": generate,
            "lca:host/types@0.7.0": generate,
            // ADR-0030's bags: every world imports them, so every
            // `generate!` has to map them (see `extensions/conformance`).
            "lca:host/resources@0.7.0": generate,
            "lca:host/state@0.7.0": generate,
        },
    });

    use exports::lca::ext::compact::{Guest as CompactGuest, SessionRecord};
    use lca::host::completion;

    fn to_wit_completion(err: completion::Error) -> lca_protocol::CapabilityError {
        use lca_protocol::CapabilityError as E;
        match err {
            completion::Error::Permission(d) => E::Permission(d),
            completion::Error::NotGranted(d) => E::NotGranted(d),
            completion::Error::Io(d) => E::Io(d),
            completion::Error::Invalid(d) => E::Invalid(d),
        }
    }

    /// The `t` tag the summarizer keys on (gh #149). The handful of kinds the
    /// summarizer actually *decodes* are named from the enum, so a rename is a
    /// compile error; every other kind takes the document's own `t`, which is the
    /// same tag (`body` is the serialised record) - the summarizer tags those lines
    /// for the prompt and never looks inside them. Spelling all twenty here would be
    /// a second copy of the vocabulary for a string the document already carries.
    fn excerpt_kind(kind: lca::ext::types::SessionKind, body: &str) -> String {
        use lca::ext::types::SessionKind as K;
        match kind {
            K::User => "user".to_string(),
            K::Assistant => "assistant".to_string(),
            K::ToolCall => "tool-call".to_string(),
            K::ToolResult => "tool-result".to_string(),
            K::Custom => "custom".to_string(),
            K::Compaction => "compaction".to_string(),
            _ => serde_json::from_str::<serde_json::Value>(body)
                .ok()
                .and_then(|value| value.get("t")?.as_str().map(str::to_string))
                .unwrap_or_default(),
        }
    }

    pub struct CompactionWasm;

    impl CompactGuest for CompactionWasm {
        fn compact(records: Vec<SessionRecord>) -> Result<String, String> {
            let excerpts: Vec<Excerpt> = records
                .into_iter()
                .map(|record| (excerpt_kind(record.kind, &record.body), record.body))
                .collect();
            let complete = |prompt: &str| -> Result<String, CompleteFailure> {
                let messages = vec![lca_protocol::ChatMessage::text(
                    lca_protocol::MessageRole::User,
                    prompt,
                )];
                let wit_messages: Vec<completion::Message> = messages
                    .iter()
                    .map(|message| completion::Message {
                        role: match message.role {
                            lca_protocol::MessageRole::System => {
                                lca::host::types::MessageRole::System
                            }
                            lca_protocol::MessageRole::User => lca::host::types::MessageRole::User,
                            lca_protocol::MessageRole::Assistant => {
                                lca::host::types::MessageRole::Assistant
                            }
                            lca_protocol::MessageRole::Tool => lca::host::types::MessageRole::Tool,
                        },
                        content: message
                            .content
                            .iter()
                            .filter_map(|block| match block {
                                lca_protocol::ContentBlock::Text { text } => Some(text.as_str()),
                                _ => None,
                            })
                            .collect::<Vec<_>>()
                            .join(""),
                        tool_calls: Vec::new(),
                        tool_call_id: None,
                        extras: Vec::new(),
                    })
                    .collect();
                let response = completion::request(&wit_messages)
                    .map_err(to_wit_completion)
                    .map_err(|err| match err {
                        // Gh #634: the guest's not-granted / no-provider answer is
                        // the separable state (the host already recorded the
                        // attempt); a denial or an I/O failure is not.
                        lca_protocol::CapabilityError::NotGranted(_)
                        | lca_protocol::CapabilityError::Invalid(_) => CompleteFailure::Unavailable,
                        other => CompleteFailure::Failed(other.to_string()),
                    })?;
                Ok(response.text)
            };
            Ok(run_compact(&excerpts, Some(&complete as CompleteFn<'_>)))
        }
    }

    export_compaction!(CompactionWasm);
}
