//! Skills handling: the first-party `context-transform` consumer
//! (ADR-0015, SRDD scope): match a project skill against the latest
//! user message and inject its instructions as their own message,
//! which is why the cache boundary never sees a rewrite (Phase 4 exit
//! clause4).
//!
//! # Skill format
//!
//! `.lca/skills/<name>/SKILL.md` in the workspace: leading
//! `key: value` header lines (the first one is the skill's name, any
//! `match:` line lists comma-separated trigger words), then a `---`
//! line, then the instruction body. Documented here because no document
//! in `docs/` specifies a skills file layout and inventing one inside
//! the SRDD would be worse than owning it where the code lives.
//!
//! # Unsafe-code exemption
//!
//! The `wasm32` half carries generated `wit-bindgen` export shims; the
//! module holds the allowance.

#![deny(unsafe_code)]

/// Where skills live, relative to the workspace root.
pub const SKILLS_DIR: &str = ".lca/skills";

/// What a withheld project contribution says, once per session (gh #634).
///
/// The host's own notice text (`lca_tools::skills::UNTRUSTED_NOTICE`) says the
/// same thing, and a test pins the two literals to each other: the host merge
/// and this example deliver the same product behavior, so they must not drift.
pub const UNTRUSTED_NOTICE: &str =
    "workspace skills are not loaded because this folder is not trusted (run /trust to allow them)";

/// The notice's dedupe key (the host keeps one line per key per session).
pub const UNTRUSTED_NOTICE_KEY: &str = "untrusted";

/// Where a live trust answer comes from: a closure, not a `bool`, so the gate is
/// asked when the text is built and a `/trust` decision mid-session reaches the
/// next request (gh #634, the shape `extensions/project-memory` uses).
pub type TrustSource = std::sync::Arc<dyn Fn() -> bool + Send + Sync>;

/// The manifest this form ships with (single source for
/// [`manifest_grants`]; a test keeps them in step).
pub const MANIFEST: &str = include_str!("../extension.toml");

/// The grants the manifest declares: read access to the workspace,
/// which is where `.lca/skills` lives - nothing else.
#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::expect_used)] // the extension's own literal manifest patterns are valid by construction.
pub fn manifest_grants() -> lca_tools::CapabilityGrants {
    lca_tools::CapabilityGrants {
        fs: vec![
            lca_permissions::ScopeGrant::parse("workspace", lca_permissions::FsMode::Read)
                .expect("the manifest's own scope parses"),
        ],
        fs_declared: true,
        ..Default::default()
    }
}

/// One parsed skill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    /// The `name:` header, else the directory name.
    pub name: String,
    /// Lowercase trigger words from `match:`.
    pub match_words: Vec<String>,
    /// The instruction body after the `---` line.
    pub body: String,
}

/// Parse one `SKILL.md`: the shared frontmatter parser
/// (`lca-protocol`), mapped onto this crate's skill shape.
pub fn parse_skill(fallback_name: &str, text: &str) -> Skill {
    let parsed = lca_protocol::skills::parse_skill_text(fallback_name, text);
    Skill {
        name: parsed.name,
        match_words: parsed.match_words,
        body: parsed.body,
    }
}

/// Whether a skill matches: any trigger word appears in the latest user message
/// as a **whole word**, case-insensitively.
///
/// Gh #634: substring containment offered a skill keyed `git` for `digital`.
/// The rule is the host merge's own
/// ([`lca_protocol::skills::contains_word`]), shared so the two loaders cannot
/// disagree about what "matches" means.
pub fn skill_matches(skill: &Skill, latest_user: &str) -> bool {
    let haystack = latest_user.to_lowercase();
    skill
        .match_words
        .iter()
        .any(|word| lca_protocol::skills::contains_word(&haystack, word))
}

/// The injection: every matched skill becomes one appended message -
/// appended, never edited in place, so the stable cache region is
/// untouched by construction (Phase 4 exit clause4).
///
/// The role is `User`, not `System` (gh #299). Every provider builder
/// joins all `System` messages into the vendor's top-level `system` /
/// `systemInstruction`, so a trailing `System` here does not stay
/// "appended" at all: it is hoisted into the ROOT prompt, growing it on
/// the turn a skill matches and shrinking it again on the next turn that
/// matches nothing - a full KV-cache bust in both directions (ADR-0017,
/// FR-CACHE-5/6). A user-role message stays in the conversational stream
/// where it belongs; the `[skill instructions]` wrapper keeps it legible
/// to the model as injected context rather than user speech.
pub fn injection_message(matched: &[&Skill]) -> Option<lca_protocol::ChatMessage> {
    if matched.is_empty() {
        return None;
    }
    let mut text = String::new();
    for skill in matched {
        text.push_str("[skill ");
        text.push_str(&skill.name);
        text.push_str("]\n");
        text.push_str(&skill.body);
        text.push_str("\n\n");
    }
    Some(lca_protocol::ChatMessage::text(
        lca_protocol::MessageRole::User,
        format!("[skill instructions]\n{}", text.trim_end()),
    ))
}

/// The whole transform over a loaded skill set: find the latest user
/// message, select the matches, append the injection (FR-CTX-2).
pub fn transform_with_skills(
    mut messages: Vec<lca_protocol::ChatMessage>,
    skills: &[Skill],
) -> Vec<lca_protocol::ChatMessage> {
    let latest_user = messages
        .iter()
        .rev()
        .find(|message| message.role == lca_protocol::MessageRole::User)
        .map(|message| {
            message
                .content
                .iter()
                .filter_map(|block| match block {
                    lca_protocol::ContentBlock::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default();
    let matched: Vec<&Skill> = skills
        .iter()
        .filter(|skill| skill_matches(skill, &latest_user))
        .collect();
    if let Some(injection) = injection_message(&matched) {
        messages.push(injection);
    }
    messages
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

    /// The filesystem view the transform needs: exactly the `fs`
    /// capability's read surface, so neither mode reaches around it.
    pub trait FsView: Send + Sync {
        /// Entries under a workspace-relative directory; `None` when it
        /// does not exist (no skill is a pass-through, not an error).
        fn list(&self, path: &str) -> Result<Option<Vec<String>>, lca_protocol::CapabilityError>;
        /// One file's text.
        fn read(&self, path: &str) -> Result<Option<String>, lca_protocol::CapabilityError>;
    }

    impl FsView for lca_tools::Capabilities {
        fn list(&self, path: &str) -> Result<Option<Vec<String>>, lca_protocol::CapabilityError> {
            match self.fs_list("workspace", path) {
                Ok(entries) => Ok(Some(
                    entries
                        .into_iter()
                        .map(|entry| entry.trim_end_matches('/').to_string())
                        .collect(),
                )),
                Err(lca_protocol::CapabilityError::NotFound(_)) => Ok(None),
                Err(err) => Err(err),
            }
        }

        fn read(&self, path: &str) -> Result<Option<String>, lca_protocol::CapabilityError> {
            match self.fs_read("workspace", path) {
                Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
                Err(lca_protocol::CapabilityError::NotFound(_)) => Ok(None),
                Err(err) => Err(err),
            }
        }
    }

    /// Load every skill under the skills directory through the fs view.
    /// A missing directory, an unreadable file, or a denial is a
    /// pass-through: skills handling must never break a turn (its only
    /// failure mode is injecting nothing).
    ///
    /// Gh #634: `trusted` is the **gate at the load**, the same seam slice 1
    /// put the memory and rulebook reads behind. An untrusted workspace
    /// contributes nothing and this function does not touch the filesystem at
    /// all - a check after the read would still leak through a cache.
    pub fn load_skills(fs: &dyn FsView, trusted: bool) -> Vec<Skill> {
        if !trusted {
            return Vec::new();
        }
        let Ok(Some(entries)) = fs.list(SKILLS_DIR) else {
            return Vec::new();
        };
        let mut skills = Vec::new();
        for entry in entries {
            if let Ok(Some(text)) = fs.read(&format!("{SKILLS_DIR}/{entry}/SKILL.md")) {
                skills.push(parse_skill(&entry, &text));
            }
        }
        skills
    }

    /// The native handle: transform over the workspace's skills
    /// directory, read through the `fs` capability (declared `read` on
    /// the workspace only).
    pub struct Skills {
        cap: Arc<lca_tools::Capabilities>,
        trust: TrustSource,
    }

    impl Skills {
        /// Build from the engine whose manifest grants carry `fs`, and the live
        /// trust answer the project source is gated on (gh #634).
        pub fn new(cap: Arc<lca_tools::Capabilities>, trust: TrustSource) -> Skills {
            Skills { cap, trust }
        }

        /// The engine, for tests that inspect recorded denials.
        pub fn capabilities(&self) -> &Arc<lca_tools::Capabilities> {
            &self.cap
        }
    }

    impl ExtensionDispatch for Skills {
        fn name(&self) -> &str {
            "skills"
        }

        fn delivery(&self) -> DeliveryMode {
            DeliveryMode::Native
        }

        fn worlds(&self) -> Vec<World> {
            vec![World::ContextTransform]
        }

        fn tool_specs(&self) -> Result<Vec<lca_protocol::ToolSpec>, DispatchError> {
            Err(DispatchError::MissingWorld {
                extension: "skills".to_string(),
                world: "tool",
            })
        }

        fn execute_tool<'a>(
            &'a self,
            _call: &'a lca_protocol::ToolCall,
        ) -> DispatchFuture<'a, Result<lca_protocol::ToolResult, DispatchError>> {
            Box::pin(std::future::ready(Err(DispatchError::MissingWorld {
                extension: "skills".to_string(),
                world: "tool",
            })))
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
            messages: Vec<lca_protocol::ChatMessage>,
        ) -> DispatchFuture<
            'static,
            Result<Result<Vec<lca_protocol::ChatMessage>, String>, DispatchError>,
        > {
            let cap = self.cap.clone();
            let trust = self.trust.clone();
            Box::pin(async move {
                tokio::task::spawn_blocking(move || {
                    // Gh #634: an untrusted project contributes no skill and its
                    // directory is never read. Native mode cannot notify through
                    // the host's `notify-once` seam (no interface reaches a
                    // transform), so the withholding is silent here and stated
                    // rather than papered over - the sandboxed form says its
                    // piece through `lca:host/trust`.
                    let skills = load_skills(cap.as_ref(), trust());
                    transform_with_skills(messages, &skills)
                })
                .await
                .map_err(|_| DispatchError::Failed("skills panicked".to_string()))
                .map(Ok)
            })
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::{FsView, Skills, load_skills};

// ---------------------------------------------------------------------------
// WASM delivery mode: the same logic behind the host's fs import
// ---------------------------------------------------------------------------

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims
mod wasm_mode {
    use super::*;

    wit_bindgen::generate!({
        path: "../../wit",
        world: "context-transform",
        export_macro_name: "export_transform",
        with: {
            "lca:host/log@0.7.0": generate,
            "lca:host/fs@0.7.0": generate,
            // ADR-0030's bags: every world imports them.
            "lca:host/resources@0.7.0": generate,
            "lca:host/state@0.7.0": generate,
            // Gh #634: the world imports it, so the mapping is required; the
            // project source below is gated on it (the workspace's
            // `.lca/skills` is a discovered contribution, not this package's
            // own resources).
            "lca:host/trust@0.7.0": generate,
        },
    });

    use exports::lca::ext::transform::{Guest as TransformGuest, Message as WasmMessage};
    use lca::ext::types::ToolCall as WasmToolCall;
    use lca::host::fs;

    fn load_guest_skills(trusted: bool) -> Vec<Skill> {
        if !trusted {
            return Vec::new();
        }
        let Ok(entries) = fs::list_entries("workspace", SKILLS_DIR) else {
            return Vec::new();
        };
        let mut skills = Vec::new();
        for entry in entries {
            let entry = entry.trim_end_matches('/').to_string();
            if let Ok(bytes) = fs::read("workspace", &format!("{SKILLS_DIR}/{entry}/SKILL.md")) {
                skills.push(parse_skill(&entry, &String::from_utf8_lossy(&bytes)));
            }
        }
        skills
    }

    pub struct SkillsWasm;

    impl TransformGuest for SkillsWasm {
        fn transform(messages: Vec<WasmMessage>) -> Result<Vec<WasmMessage>, String> {
            // Gh #634: an untrusted project contributes no skill, and its files
            // are never read. Asked per request, so `/trust` mid-session lands
            // on the next one; said once, because silence and "no skills" are
            // different facts.
            let trusted = lca::host::trust::project_trusted();
            if !trusted {
                lca::host::trust::notify_once(UNTRUSTED_NOTICE_KEY, UNTRUSTED_NOTICE);
            }
            let protocol: Vec<lca_protocol::ChatMessage> = messages
                .iter()
                .map(|message| lca_protocol::ChatMessage {
                    role: match message.role {
                        lca::ext::types::MessageRole::System => lca_protocol::MessageRole::System,
                        lca::ext::types::MessageRole::User => lca_protocol::MessageRole::User,
                        lca::ext::types::MessageRole::Assistant => {
                            lca_protocol::MessageRole::Assistant
                        }
                        lca::ext::types::MessageRole::Tool => lca_protocol::MessageRole::Tool,
                    },
                    content: message
                        .content
                        .iter()
                        .map(|block| match block {
                            lca::ext::types::ContentBlock::Text(text) => {
                                lca_protocol::ContentBlock::Text { text: text.clone() }
                            }
                            lca::ext::types::ContentBlock::Image((media_type, bytes)) => {
                                lca_protocol::ContentBlock::Image {
                                    media_type: media_type.clone(),
                                    bytes: bytes.clone(),
                                }
                            }
                            // 0.7 (gh #352): a reasoning block crosses typed, with its replay
                            // signature; a guest that needs the signature reads it from here.
                            lca::ext::types::ContentBlock::Reasoning(block) => {
                                lca_protocol::ContentBlock::Reasoning {
                                    reasoning: block.text.clone(),
                                    signature: block.signature.clone(),
                                }
                            }
                        })
                        .collect(),
                    tool_calls: message
                        .tool_calls
                        .iter()
                        .map(|call| lca_protocol::ToolCall {
                            call_id: call.call_id.clone(),
                            name: call.name.clone(),
                            arguments: call.arguments.clone(),
                            // Gh #149: the guest record carries the link; the
                            // protocol names the same fact `parent_call_id`.
                            parent_call_id: call.parent.clone(),
                        })
                        .collect(),
                    tool_call_id: message.tool_call_id.clone(),
                    usage: None,
                    extras: Default::default(),
                })
                .collect();
            let transformed = transform_with_skills(protocol, &load_guest_skills(trusted));
            Ok(transformed
                .into_iter()
                .map(|message| WasmMessage {
                    role: match message.role {
                        lca_protocol::MessageRole::System => lca::ext::types::MessageRole::System,
                        lca_protocol::MessageRole::User => lca::ext::types::MessageRole::User,
                        lca_protocol::MessageRole::Assistant => {
                            lca::ext::types::MessageRole::Assistant
                        }
                        lca_protocol::MessageRole::Tool => lca::ext::types::MessageRole::Tool,
                    },
                    content: message
                        .content
                        .iter()
                        .filter_map(|block| match block {
                            lca_protocol::ContentBlock::Text { text } => {
                                Some(lca::ext::types::ContentBlock::Text(text.clone()))
                            }
                            lca_protocol::ContentBlock::Image { media_type, bytes } => {
                                Some(lca::ext::types::ContentBlock::Image((
                                    media_type.clone(),
                                    bytes.clone(),
                                )))
                            }
                            // 0.7 (gh #352): typed, so a transform sees the
                            // signature rather than a `text` block that lost it.
                            lca_protocol::ContentBlock::Reasoning {
                                reasoning,
                                signature,
                            } => Some(lca::ext::types::ContentBlock::Reasoning(
                                lca::ext::types::ReasoningBlock {
                                    text: reasoning.clone(),
                                    signature: signature.clone(),
                                },
                            )),
                            lca_protocol::ContentBlock::ToolCall { .. } => None,
                        })
                        .collect(),
                    tool_calls: message
                        .tool_calls
                        .iter()
                        .map(|call| WasmToolCall {
                            call_id: call.call_id.clone(),
                            name: call.name.clone(),
                            arguments: call.arguments.clone(),
                            parent: call.parent_call_id.clone(),
                            extras: Vec::new(),
                        })
                        .collect(),
                    tool_call_id: message.tool_call_id,
                    extras: Vec::new(),
                })
                .collect())
        }
    }

    export_transform!(SkillsWasm);
}
