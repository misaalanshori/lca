//! Curated file-based project memory (gh #199): a `learn` tool
//! appends facts to `MEMORY.md`, and a context-transform injects a
//! session-start-pinned snapshot at the head of the system prompt. No
//! embeddings, no daemons, no vector anything: plain Markdown the
//! owner can read, edit, and commit.
//!
//! # The freeze rule (gh #296)
//!
//! The snapshot is read **once**, on the session's first transform, and is
//! immutable for the rest of that session: a `learn` writes the files for
//! *future* sessions and never moves the active session's head. That is an
//! ADR-0017 requirement (FR-CACHE-5) — the injected block lives in
//! `messages[0]`, so re-reading it mid-session would mutate the root system
//! prompt and bust the provider's prompt cache.
//!
//! The freeze covers an **empty** start too. A session that begins with no
//! memory freezes an initialised-but-empty snapshot (the tri-state
//! [`SnapshotPin`]), so the first `learn` cannot reopen the read. Both
//! scopes are read and combined for the one block: global facts come first,
//! then project facts, because a project rule is the more specific
//! instruction when the two disagree and the model reads later text as the
//! nearer context.
//!
//! Paths: project memory lives at
//! `.lca/extensions/project-memory/MEMORY.md` under the `workspace`
//! scope; global memory lives at `MEMORY.md` under the `private`
//! scope (per-extension, `<data>/private/project-memory/`). The
//! issue's literal `~/.lca/extensions/...` global path sits inside
//! the agent state directory, which every non-`private` scope
//! refuses by construction — `private` is the vocabulary-legal
//! equivalent, and the test pins the mapping.
//!
//! # Unsafe-code exemption
//!
//! The `wasm32` half carries generated `wit-bindgen` export shims; the
//! module holds the allowance.

#![deny(unsafe_code)]

use std::sync::Mutex;

/// The manifest this form ships with (single source for
/// [`manifest_grants`]; a test keeps them in step).
pub const MANIFEST: &str = include_str!("../extension.toml");

/// The grants the manifest declares: read-write on the workspace
/// (project memory) and on the extension's own `private` directory
/// (global memory) - nothing else.
#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::expect_used)] // the extension's own literal manifest patterns are valid by construction.
pub fn manifest_grants() -> lca_tools::CapabilityGrants {
    use lca_permissions::{FsMode, ScopeGrant};
    lca_tools::CapabilityGrants {
        fs: vec![
            ScopeGrant::parse("workspace", FsMode::ReadWrite)
                .expect("the manifest's own scope parses"),
            ScopeGrant::parse("private", FsMode::ReadWrite)
                .expect("the manifest's own scope parses"),
        ],
        fs_declared: true,
        ..Default::default()
    }
}

/// Which memory file a fact belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryScope {
    /// This repository's memory.
    Project,
    /// The user's cross-repository memory.
    Global,
}

/// Project memory's path under the `workspace` scope.
pub const PROJECT_PATH: &str = ".lca/extensions/project-memory/MEMORY.md";
/// Global memory's path under the `private` scope.
pub const GLOBAL_PATH: &str = "MEMORY.md";

/// The file header a fresh memory file starts with.
pub const MEMORY_HEADER: &str = "# Project Memory & Learnings\n";

/// The snapshot budget in tokens (gh #199): roughly four characters
/// per token, truncation marked so the model knows it reads an
/// excerpt rather than the whole file.
pub const MEMORY_TOKEN_BUDGET: usize = 1024;

/// What an untrusted workspace's transform says, once per session (gh #634).
///
/// Silence would be indistinguishable from "no memory file", and only one of
/// those is the reader's to fix.
pub const UNTRUSTED_NOTICE: &str = "workspace memory and rules are not loaded because this folder is not trusted (run /trust to allow them)";

/// The notice's dedupe key (the host keeps one line per key per session).
pub const UNTRUSTED_NOTICE_KEY: &str = "untrusted";

/// Where a live trust answer comes from.
///
/// A closure, not a `bool`: the gate must be asked **when the text is built**, so
/// a `/trust` decision mid-session reaches the next request (gh #634). A frozen
/// bit would keep an untrusted repo's files out for the rest of the session, and
/// a newly trusted one's in never.
pub type TrustSource = std::sync::Arc<dyn Fn() -> bool + Send + Sync>;

/// The filesystem view the memory needs: read plus append-write
/// through the `fs` capability, so neither mode reaches around it.
pub trait FsView: Send + Sync {
    /// One file's text; `None` when it does not exist yet.
    fn read(
        &self,
        scope: &str,
        path: &str,
    ) -> Result<Option<String>, lca_protocol::CapabilityError>;
    /// Replace one file's text (parents are the host's business).
    fn write(
        &self,
        scope: &str,
        path: &str,
        text: &str,
    ) -> Result<(), lca_protocol::CapabilityError>;
}

fn location(scope: MemoryScope) -> (&'static str, &'static str) {
    match scope {
        MemoryScope::Project => ("workspace", PROJECT_PATH),
        MemoryScope::Global => ("private", GLOBAL_PATH),
    }
}

/// Read one memory file's text; empty when it does not exist yet.
pub fn read_memory(
    fs: &dyn FsView,
    scope: MemoryScope,
) -> Result<String, lca_protocol::CapabilityError> {
    let (fs_scope, path) = location(scope);
    Ok(fs.read(fs_scope, path)?.unwrap_or_default())
}

/// Append one fact to a memory file. Returns a confirmation the tool
/// hands back to the model. Empty facts refuse; an untrusted
/// workspace refuses the global scope (the anti-poisoning
/// guardrail: a hostile repo must not reach user-global memory).
pub fn learn_fact(
    fs: &dyn FsView,
    project_trusted: bool,
    fact: &str,
    scope: MemoryScope,
) -> Result<String, String> {
    if scope == MemoryScope::Global && !project_trusted {
        return Err(
            "global memory refuses writes from an untrusted workspace; trust the project first"
                .to_string(),
        );
    }
    let fact = fact.split_whitespace().collect::<Vec<_>>().join(" ");
    if fact.is_empty() {
        return Err("there is no fact to learn in an empty message".to_string());
    }
    let (fs_scope, path) = location(scope);
    let mut text = fs
        .read(fs_scope, path)
        .map_err(|err| err.to_string())?
        .unwrap_or_default();
    if text.trim().is_empty() {
        text = MEMORY_HEADER.to_string();
    }
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str("- ");
    text.push_str(&fact);
    text.push('\n');
    fs.write(fs_scope, path, &text)
        .map_err(|err| err.to_string())?;
    Ok(format!("learned ({scope:?}): {fact}"))
}

/// Parse the `learn` tool's arguments: `fact` required, `scope`
/// defaulting to project, anything else refused.
pub fn parse_learn_args(json: &str) -> Result<(String, MemoryScope), String> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|err| format!("arguments are not JSON: {err}"))?;
    let fact = value
        .get("fact")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "the learn tool needs a `fact` string".to_string())?
        .to_string();
    let scope = match value.get("scope").and_then(serde_json::Value::as_str) {
        None | Some("project") => MemoryScope::Project,
        Some("global") => MemoryScope::Global,
        Some(other) => return Err(format!("unknown learn scope `{other}`")),
    };
    Ok((fact, scope))
}

/// Shape one memory file's text into the injected block, truncated
/// near the token budget with the cut marked.
pub fn snapshot_block(memory_text: &str) -> String {
    let mut block = String::from("# Project Memory\n");
    let char_budget = 4 * MEMORY_TOKEN_BUDGET;
    if memory_text.len() <= char_budget {
        block.push_str(memory_text);
        return block;
    }
    let mut end = char_budget;
    while !memory_text.is_char_boundary(end) {
        end -= 1;
    }
    block.push_str(&memory_text[..end]);
    block.push_str("\n…(memory truncated to the session budget)");
    block
}

/// The pin's state: `None` means "not frozen yet", `Some(_)` means
/// "frozen", where the inner `None` is a frozen **empty** snapshot.
///
/// The tri-state is the whole point (gh #296). A plain
/// `Option<String>` conflates "not yet initialised" with "initialised
/// but empty", so a session that started with no memory stored `None`,
/// and a mid-session `learn` — which writes the file — made the next
/// call re-read it and inject a block into `messages[0]` on turn 2+. That
/// is a root-system mutation mid-session: the same cache-bust class as
/// gh #299. Freezing the emptiness is what keeps the head byte-identical.
pub type SnapshotPin = Mutex<Option<Option<String>>>;

/// Read both memory scopes once and freeze the combined snapshot.
///
/// The first call loads global then project memory into the pin; every
/// later call reuses the pin, including when what it froze was *empty*.
/// A mid-session `learn` updates the files for future sessions but never
/// moves the active session's head (ADR-0017, FR-CACHE-5).
///
/// Global and project are read through the same `snapshot_block`, so the
/// session sees one block under one heading. Global comes first: a
/// project rule is the more specific instruction when the two disagree,
/// and the model reads later text as the nearer context.
pub fn pinned_snapshot(fs: &dyn FsView, pin: &SnapshotPin, trusted: bool) -> Option<String> {
    // Gh #634: an untrusted workspace contributes **nothing** to the system
    // prompt, and nothing is frozen either - the pin stays unset so the first
    // trusted request reads the files instead of replaying an empty snapshot for
    // the rest of the session. The check is here, at the load, because this is
    // the one seam every read goes through; `learn`'s global-scope refusal is a
    // write-side guard and never covered this path.
    if !trusted {
        return None;
    }
    let mut guard = pin.lock().unwrap_or_else(|poison| poison.into_inner());
    if guard.is_none() {
        let global = read_memory(fs, MemoryScope::Global).unwrap_or_default();
        let project = read_memory(fs, MemoryScope::Project).unwrap_or_default();
        let combined = format!("{global}\n{project}");
        let combined = combined.trim();
        *guard = Some(if combined.is_empty() {
            None
        } else {
            Some(snapshot_block(combined))
        });
    }
    guard.clone().flatten()
}

/// The whole transform: prepend the frozen block to the head of the
/// system prompt (same head rule as rules-compat: grow the leading
/// system message in place, else insert one). No snapshot, no touch.
pub fn transform_with_memory(
    mut messages: Vec<lca_protocol::ChatMessage>,
    snapshot: Option<&str>,
) -> Vec<lca_protocol::ChatMessage> {
    let Some(block) = snapshot else {
        return messages;
    };
    let prepend_to_system = messages
        .first()
        .is_some_and(|first| first.role == lca_protocol::MessageRole::System);
    if prepend_to_system {
        let first = &mut messages[0];
        let mut text = block.to_string();
        for part in std::mem::take(&mut first.content) {
            match part {
                lca_protocol::ContentBlock::Text { text: tail } => {
                    text.push('\n');
                    text.push_str(&tail);
                }
                other => first.content.push(other),
            }
        }
        first
            .content
            .insert(0, lca_protocol::ContentBlock::Text { text });
    } else {
        messages.insert(
            0,
            lca_protocol::ChatMessage::text(lca_protocol::MessageRole::System, block.to_string()),
        );
    }
    messages
}

/// The `learn` tool spec the model sees.
pub fn learn_tool_spec() -> lca_protocol::ToolSpec {
    lca_protocol::ToolSpec {
        name: "learn".to_string(),
        description: "Record an architectural rule or fact for future sessions.".to_string(),
        parameters: serde_json::json!({
            "type": "object",
            "properties": {
                "fact": {
                    "type": "string",
                    "description": "Concise architectural rule or fact to remember."
                },
                "scope": {
                    "type": "string",
                    "enum": ["project", "global"],
                    "default": "project",
                    "description": "'project' (default) for repository rules; 'global' for user-wide preferences."
                }
            },
            "required": ["fact"]
        }),
        output_schema: None,
        exposure: lca_protocol::ToolExposure::Direct,
        namespace: None,
        annotations: None,
        extras: Default::default(),
    }
}

/// Convenience over the free functions for tests and the WASM guest:
/// one memory bound to one filesystem view and one trust answer.
pub struct ProjectMemory<'a> {
    fs: &'a dyn FsView,
    trust: TrustSource,
    pin: SnapshotPin,
}

impl<'a> ProjectMemory<'a> {
    /// Bind to a view of a trusted workspace.
    pub fn new_trusted(fs: &'a dyn FsView) -> ProjectMemory<'a> {
        ProjectMemory::new_with_source(fs, std::sync::Arc::new(|| true))
    }

    /// Bind to a view of an untrusted workspace (global refuses, and the
    /// transform contributes nothing - gh #634).
    pub fn new_untrusted(fs: &'a dyn FsView) -> ProjectMemory<'a> {
        ProjectMemory::new_with_source(fs, std::sync::Arc::new(|| false))
    }

    /// Bind to a workspace whose trust is answered **live** (gh #634): the
    /// source is asked on every call, so a `/trust` mid-session is honoured on
    /// the next request instead of being frozen at construction.
    pub fn new_with_source(fs: &'a dyn FsView, trust: TrustSource) -> ProjectMemory<'a> {
        ProjectMemory {
            fs,
            trust,
            pin: Mutex::new(None),
        }
    }

    /// Learn one fact; the confirmation the tool returns.
    pub fn learn(&self, fact: &str, scope: MemoryScope) -> Result<String, String> {
        learn_fact(self.fs, (self.trust)(), fact, scope)
    }

    /// Transform one turn's messages through the pinned snapshot.
    pub fn transform(
        &self,
        messages: Vec<lca_protocol::ChatMessage>,
    ) -> Vec<lca_protocol::ChatMessage> {
        let snapshot = pinned_snapshot(self.fs, &self.pin, (self.trust)());
        transform_with_memory(messages, snapshot.as_deref())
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
        fn read(
            &self,
            scope: &str,
            path: &str,
        ) -> Result<Option<String>, lca_protocol::CapabilityError> {
            match self.fs_read(scope, path) {
                Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
                Err(lca_protocol::CapabilityError::NotFound(_)) => Ok(None),
                Err(err) => Err(err),
            }
        }

        fn write(
            &self,
            scope: &str,
            path: &str,
            text: &str,
        ) -> Result<(), lca_protocol::CapabilityError> {
            self.fs_write(scope, path, text.as_bytes())
        }
    }

    /// The native handle. `project_trusted` arrives at construction
    /// from the host's trust store (`is_trust_stored(cwd)`): the sandbox
    /// has no trust import, so the bit crosses here, not through a
    /// model-controlled argument (which prompt injection could set).
    pub struct ProjectMemoryNative {
        cap: Arc<lca_tools::Capabilities>,
        trust: TrustSource,
        pin: SnapshotPin,
    }

    impl ProjectMemoryNative {
        /// Build from the engine and a **live** trust source (gh #634).
        ///
        /// The source is asked on every transform, so a trust decision that
        /// changes mid-session is honoured on the next request.
        pub fn new(cap: Arc<lca_tools::Capabilities>, trust: TrustSource) -> ProjectMemoryNative {
            ProjectMemoryNative {
                cap,
                trust,
                pin: Mutex::new(None),
            }
        }

        /// Build with a fixed answer: for an embedder that owns the trust
        /// decision and never revises it within a session.
        pub fn new_fixed(cap: Arc<lca_tools::Capabilities>, trusted: bool) -> ProjectMemoryNative {
            ProjectMemoryNative::new(cap, Arc::new(move || trusted))
        }
    }

    impl ExtensionDispatch for ProjectMemoryNative {
        fn name(&self) -> &str {
            "project-memory"
        }

        fn delivery(&self) -> DeliveryMode {
            DeliveryMode::Native
        }

        fn worlds(&self) -> Vec<World> {
            vec![World::Tool, World::ContextTransform]
        }

        fn tool_specs(&self) -> Result<Vec<lca_protocol::ToolSpec>, DispatchError> {
            Ok(vec![learn_tool_spec()])
        }

        fn execute_tool<'a>(
            &'a self,
            call: &'a lca_protocol::ToolCall,
        ) -> DispatchFuture<'a, Result<lca_protocol::ToolResult, DispatchError>> {
            let cap = self.cap.clone();
            let trusted = (self.trust)();
            let arguments = call.arguments.clone();
            let call_id = call.call_id.clone();
            Box::pin(async move {
                let ok = |content: String| lca_protocol::ToolResult {
                    call_id: call_id.clone(),
                    status: lca_protocol::ToolResultStatus::Ok,
                    content,
                    truncated: false,
                    exit_code: None,
                    full_output_path: None,
                    nested: Vec::new(),
                    duration_ms: None,
                    images: Vec::new(),
                    extras: Default::default(),
                };
                let refused = |content: String| lca_protocol::ToolResult {
                    call_id: call_id.clone(),
                    status: lca_protocol::ToolResultStatus::Error,
                    content,
                    truncated: false,
                    exit_code: None,
                    full_output_path: None,
                    nested: Vec::new(),
                    duration_ms: None,
                    images: Vec::new(),
                    extras: Default::default(),
                };
                match parse_learn_args(&arguments) {
                    Ok((fact, scope)) => match learn_fact(cap.as_ref(), trusted, &fact, scope) {
                        Ok(confirmation) => Ok(ok(confirmation)),
                        Err(reason) => Ok(refused(reason)),
                    },
                    Err(reason) => Ok(refused(reason)),
                }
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
            messages: Vec<lca_protocol::ChatMessage>,
        ) -> DispatchFuture<
            'static,
            Result<Result<Vec<lca_protocol::ChatMessage>, String>, DispatchError>,
        > {
            let cap = self.cap.clone();
            // The pin lives on the handle, and one handle serves one
            // workspace (the engine's roots fix it at build): same
            // workspace shares the freeze, another workspace builds
            // another handle with its own pin.
            let trusted = (self.trust)();
            let snapshot = pinned_snapshot(cap.as_ref(), &self.pin, trusted);
            // Gh #634: the native delivery mode has no interface seam a
            // transform can notify through (no `Dialogs` handle reaches one), so
            // it gates silently; the WASM half - the mode the shipped binary
            // runs - raises [`UNTRUSTED_NOTICE`] once through `lca:host/trust`.
            Box::pin(std::future::ready(Ok(Ok(transform_with_memory(
                messages,
                snapshot.as_deref(),
            )))))
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::ProjectMemoryNative;

// ---------------------------------------------------------------------------
// WASM delivery mode
// ---------------------------------------------------------------------------
//
// The guest has no project-trust import, so it cannot enforce the
// global-write guardrail itself: WASM `learn` serves the project
// scope only and refuses `global` with the reason, while the native
// handle above serves both behind its constructor trust bit.

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims
mod wasm_mode {
    use super::*;

    /// The guest-side pin: one component instance serves one session, so a
    /// process-wide freeze is the session-start snapshot. Tri-state for the
    /// same reason as the host pin (gh #296): an empty start must freeze as
    /// an initialised `None`, not stay uninitialised.
    static PIN: SnapshotPin = Mutex::new(None);

    /// The guest filesystem behind the shared [`FsView`], one copy
    /// per world module (each `generate!` owns its host bindings).
    struct GuestFs;

    mod wasm_tool {
        wit_bindgen::generate!({
                path: "../../wit",
                world: "tool",
                export_macro_name: "export_memory_tool",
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

        impl super::super::FsView for super::GuestFs {
            fn read(
                &self,
                scope: &str,
                path: &str,
            ) -> Result<Option<String>, lca_protocol::CapabilityError> {
                match fs::read(scope, path) {
                    Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
                    Err(_) => Ok(None),
                }
            }

            fn write(
                &self,
                scope: &str,
                path: &str,
                text: &str,
            ) -> Result<(), lca_protocol::CapabilityError> {
                fs::write(scope, path, text.as_bytes()).map_err(|_| {
                    lca_protocol::CapabilityError::Io("fs write refused".to_string())
                })?;
                Ok(())
            }
        }
        pub struct LearnWasm;

        impl SchemaGuest for LearnWasm {
            fn get_schema() -> Schema {
                let spec = super::super::learn_tool_spec();
                Schema {
                    name: spec.name,
                    description: spec.description,
                    parameters: spec.parameters.to_string(),
                    output_schema: None,
                    extras: Vec::new(),
                }
            }
        }

        impl ExecuteTrait for LearnWasm {
            fn run(call: ToolCall) -> WasmResult {
                let fail = |content: String| WasmResult {
                    call_id: call.call_id.clone(),
                    status: ToolStatus::Error,
                    content: Some(content),
                    truncated: false,
                    images: Vec::new(),
                    extras: Vec::new(),
                };
                let (fact, scope) = match super::super::parse_learn_args(&call.arguments) {
                    Ok(parsed) => parsed,
                    Err(reason) => return fail(reason),
                };
                // The guest has no project-trust import: the project
                // scope always serves; `global` refuses with the reason
                // (the native handle serves it behind its trust bit).
                if scope == super::super::MemoryScope::Global {
                    return fail(
                        "global memory refuses writes from the WASM sandbox; trust the project and use the native handle"
                            .to_string(),
                    );
                }
                match super::super::learn_fact(&super::GuestFs, true, &fact, scope) {
                    Ok(confirmation) => WasmResult {
                        call_id: call.call_id,
                        status: ToolStatus::Ok,
                        content: Some(confirmation),
                        truncated: false,
                        images: Vec::new(),
                        extras: Vec::new(),
                    },
                    Err(reason) => fail(reason),
                }
            }
        }

        export_memory_tool!(LearnWasm);
    }

    mod wasm_transform {
        wit_bindgen::generate!({
            path: "../../wit",
            world: "context-transform",
            export_macro_name: "export_memory_transform",
            with: {
                "lca:host/log@0.7.0": generate,
                "lca:host/fs@0.7.0": generate,
                "lca:host/resources@0.7.0": generate,
                "lca:host/state@0.7.0": generate,
                "lca:host/trust@0.7.0": generate,
            },
        });

        use exports::lca::ext::transform::{Guest as TransformGuest, Message as WasmMessage};
        use lca::ext::types::ToolCall as WasmToolCall;

        fn from_wasm(message: &WasmMessage) -> lca_protocol::ChatMessage {
            lca_protocol::ChatMessage {
                role: match message.role {
                    lca::ext::types::MessageRole::System => lca_protocol::MessageRole::System,
                    lca::ext::types::MessageRole::User => lca_protocol::MessageRole::User,
                    lca::ext::types::MessageRole::Assistant => lca_protocol::MessageRole::Assistant,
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
                        parent_call_id: call.parent.clone(),
                    })
                    .collect(),
                tool_call_id: message.tool_call_id.clone(),
                usage: None,
                extras: Default::default(),
            }
        }

        fn to_wasm(message: &lca_protocol::ChatMessage) -> WasmMessage {
            WasmMessage {
                role: match message.role {
                    lca_protocol::MessageRole::System => lca::ext::types::MessageRole::System,
                    lca_protocol::MessageRole::User => lca::ext::types::MessageRole::User,
                    lca_protocol::MessageRole::Assistant => lca::ext::types::MessageRole::Assistant,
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
                        // 0.7 (gh #352): typed, so a context transform sees the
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
                        _ => None,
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
                tool_call_id: message.tool_call_id.clone(),
                extras: Vec::new(),
            }
        }

        pub struct MemoryWasm;

        impl TransformGuest for MemoryWasm {
            fn transform(messages: Vec<WasmMessage>) -> Result<Vec<WasmMessage>, String> {
                let protocol: Vec<lca_protocol::ChatMessage> =
                    messages.iter().map(from_wasm).collect();
                // Gh #634: the host's own trust answer, asked at the load. An
                // untrusted workspace contributes nothing, and the reason is
                // said once rather than left as silence.
                let trusted = lca::host::trust::project_trusted();
                if !trusted {
                    lca::host::trust::notify_once(
                        super::super::UNTRUSTED_NOTICE_KEY,
                        super::super::UNTRUSTED_NOTICE,
                    );
                }
                let snapshot = super::super::pinned_snapshot(&super::GuestFs, &super::PIN, trusted);
                Ok(
                    super::super::transform_with_memory(protocol, snapshot.as_deref())
                        .iter()
                        .map(to_wasm)
                        .collect(),
                )
            }
        }

        export_memory_transform!(MemoryWasm);
    }
}
