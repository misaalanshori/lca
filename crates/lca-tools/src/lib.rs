//! Built-in tools: read, write, edit, list, glob, grep, and shell
//! (FR-TOOL-1), behind the swappable backend trait from ADR-0013.
//!
//! No capability gates these tools: they are what defines the model's
//! access to the workspace (ADR-0013's build-time backend category). The
//! permission layer still sees every shell command and every write outside
//! the workspace through [`ToolExecutor::required_permission`] (FR-TOOL-3).
//!
//! Cancellation ([`CancelFlag`]) lives alongside the tools it cancels: its
//! [`CancelFlag::on_cancel`] registry lets a synchronous caller - a blocked WASM
//! call that cannot await - be interrupted on the cancelling thread itself, at
//! the instant of the cancel (gh #547).
//!
//! Two near-ceiling files are barrels over their own seams (gh #570):
//! `capabilities/mod.rs` keeps the engine and delegates its vocabulary to
//! `capabilities/model.rs`, and this file keeps the executor and delegates the
//! read-freshness registry to `reads.rs`. Both are re-exported here under the
//! names they had, so a caller's path never moved.

#![deny(unsafe_code)]

mod bridge;
mod cancel;
mod capabilities;
mod delegate;
pub mod dialogs;
mod diff;
mod edit;
mod freshness;
mod host_ops;
mod image;
mod nofollow;
mod open;
mod ops;
mod paths;
mod platform;
mod preview;
#[cfg(not(any(unix, windows)))]
#[path = "process_unsupported.rs"]
mod process;
#[cfg(any(unix, windows))]
mod process;
pub mod prompts;
mod pty;
pub mod rt;
mod search;
mod session_context;
pub mod shell;
pub mod skills;
mod specs;
pub mod transport;
pub mod truncate;
mod write;

pub use bridge::{BridgeError, bridge_stream};
pub use cancel::{CancelFlag, CancelListener};
pub use capabilities::CompletionBackend;
pub use capabilities::SharedBackend;
/// The inbound HTTP listener (gh #363, ADR-0049): the host owns the socket,
/// the guest answers a request.
pub use capabilities::serve_http::{
    self as serve_http, Bound, DEFAULT_PORT, HttpResponse, IncomingRequest, Listener,
    MAX_BODY_BYTES, PORT_ATTEMPTS, Refusal, Routed, ServeHttpNamespace, SessionToken,
};
pub use capabilities::{
    BrowseError, BrowseRequest, BrowseResponse, BrowserError, CompletionError, FlowId,
    MAX_OAUTH_FLOW_HOSTS, OAuthHostScope,
};
pub use capabilities::{
    BrowserOpener, Capabilities, CapabilityGrants, Denial, RESOURCE_FILE_MAX_BYTES,
    RESOURCE_PACKAGE_MAX_BYTES, RESOURCE_READ_MAX_BYTES, ResourceSource, STATE_TOTAL_MAX_BYTES,
    STATE_VALUE_MAX_BYTES, decode_query_component, loopback_oauth_page, parse_callback_query,
};
/// The session-turn feed a command guest reads (gh #354, ADR-0052).
pub use capabilities::{
    MAX_FEED_TEXT, MAX_TURN_TEXT, MAX_TURNS, SessionControlSource, SessionInfo, SharedScreen,
    SharedSessionControl, SharedTurns, SharedUiState, TurnIdentity, TurnMessage, TurnSource,
    UiStateSource,
};
pub use capabilities::{
    MAX_KEY_BYTES, MAX_SCREEN_LINE_BYTES, MAX_SCREEN_ROWS, MAX_SCREEN_TOTAL_BYTES, ScreenSnapshot,
    ScreenSource,
};
#[cfg(not(target_arch = "wasm32"))]
pub use capabilities::{Proxies, ProxyEndpoint, ProxyError, base64_encode};
#[cfg(windows)]
pub use capabilities::{SetOwnerOnlyError, set_owner_only};
pub use delegate::{ChildCommand, ChildCommandError, child_command};
pub use dialogs::{
    DialogGateError, LOOP_THREAD_DENIAL, dialog_gate, dialogs_forbidden, without_dialogs,
};
pub use freshness::{FileFreshnessTracker, StaleRead, stale_read_refusal};
pub use host_ops::{HostExecRequest, HostExecutor, HostOps, default_ops};
pub use open::{OpenUrlError, UrlLauncher, open_url, url_launchers, windows_url_launcher};
pub use ops::{
    DelegatePolicy, Entry, ExecFuture, ExecOutcome, NativeOps, SKIP_DIRS, SessionEnv, Stat,
    ToolOps, Walk,
};
pub use paths::{
    ScreenshotLookup, ScreenshotMiss, TargetError, is_inside, refuse_missing_colon, resolve_target,
    resolve_target_on, screenshot_candidates, sha256_hex,
};
pub use preview::{PREVIEW_MAX_BYTES, Preview};
pub use process::{
    TreeChild, read_buffered, read_up_to, spawn_direct, spawn_direct_with_env, spawn_inherited,
    write_all,
};
pub use pty::{DrainDiagnostic, PtyChild};
pub use session_context::{SessionScopeGuard, current_session_scope, with_session_scope};
pub use shell::{
    Kind as ShellKind, Os as ShellOs, Probe as ShellProbe, Shell, ShellResolveError, Transport,
};

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use lca_permissions::Action;
use lca_protocol::{ToolCall, ToolResult, ToolResultStatus};

pub use image::{
    ClipboardImageError, IMAGE_RESIZE_EXTRA, IMAGE_VISION_EXTRA, ImagePolicy, ImageResize,
    ImageVision, NO_VISION_NOTE, clipboard_png, display_png,
};

/// Pi's line budget for `read` (`DEFAULT_MAX_LINES` in pi's
/// `tools/truncate.ts`): at most this many lines reach the model from one
/// read, alongside the byte budget, whichever hits first (#39).
pub const READ_MAX_LINES: usize = 2000;

/// Environment flag a read-only delegate role sets on its child (gh #409
/// §4.2): while present, the child's `shell` tool accepts only a **single**
/// read-only git inspection command (`git diff`, `git log`, `git show`,
/// `git status`, ...), checked by
/// [`lca_permissions::shell::read_only_git`]. It only narrows the child's
/// own shell; the other read-only roles omit `shell` from their `--tools`
/// allowlist altogether.
pub(crate) const READ_ONLY_SHELL_ENV: &str = "LCA_READ_ONLY_SHELL";

/// The built-in tool executor.
pub struct ToolExecutor {
    ops: Arc<dyn ToolOps>,
    workspace: PathBuf,
    cwd: PathBuf,
    result_limit_bytes: usize,
    /// The timeout a `shell` call runs under when it names none (gh #40):
    /// `None` runs until completion or cancellation (pi's interactive
    /// default); `Some` keeps a backstop where nobody can cancel.
    default_timeout: Option<Duration>,
    image_policy: ImagePolicy,
    /// Whether `edit`/`write` demand a prior fresh `read` (gh #117), and the
    /// session's record of what it has seen. **One object** (gh #628): the gate
    /// value lives inside the tracker, so the flag and the table cannot
    /// disagree, and the same instance is handed to the extension host so
    /// `fs_read`/`fs_write` consult it too.
    freshness: Arc<FileFreshnessTracker>,
    /// The session this executor is driving (gh #628). The interface shares one
    /// executor across its tabs, so a change of id clears the observations: a
    /// read in one session must not authorise a write in the next.
    session_id: String,
    /// Whether image reads downscale before sending (gh #82, pi's
    /// `images.autoResize`): off passes the original bytes through.
    /// The host sets it from the config.
    auto_resize_images: bool,
    /// Where over-limit output is spilled, content-addressed, when a
    /// session is attached (`<session>/attachments`); `None` keeps
    /// today's truncate-and-drop behavior (tests, one-shot use).
    spill_dir: Option<PathBuf>,
    /// The session context shell children see (gh #129); `None` spawns
    /// with the ambient environment only. The agent loop sets it per
    /// session, like the spill dir.
    session_env: Option<SessionEnv>,
    /// The host's skill sources for the `skill` tool (gh #43); `None`
    /// answers "no skills" rather than reading somewhere unconfigured.
    skills_roots: Option<crate::skills::SkillsRoots>,
    /// Subfolder instruction files already injected this session
    /// (gh #219): the executor lives as long as the session, so this
    /// set is the at-most-once record.
    loaded_instructions: std::collections::HashSet<std::path::PathBuf>,
    /// The live fleet state delegate calls update and the interface's footer
    /// reads (gh #409 §4.2).
    fleet: lca_protocol::SharedFleet,
    /// The child program for `delegate`; `None` uses this process's own
    /// executable.
    delegate_bin: Option<PathBuf>,
    /// The read rules `list`, `glob` and `grep` apply to what they find.
    read_filter: lca_permissions::ReadFilter,
}

impl ToolExecutor {
    /// The backend's resolved shell, when it owns one (ADR-0041): the tool
    /// description and `/settings` read it from here.
    pub fn resolved_shell(&self) -> Option<&Shell> {
        self.ops.shell()
    }

    /// The shell resolution error, when the backend is broken.
    pub fn resolved_shell_error(&self) -> Option<&str> {
        self.ops.shell_error()
    }

    /// Built-ins this backend cannot run, for the registry to hide (gh #687):
    /// `shell` without commands, `delegate` without native workers.
    pub fn unavailable_builtins(&self) -> &'static [&'static str] {
        match (self.ops.runs_commands(), self.ops.runs_workers()) {
            (true, true) => &[],
            (true, false) => &["delegate"],
            (false, true) => &["shell"],
            (false, false) => &["shell", "delegate"],
        }
    }

    /// Build an executor over a backend.
    pub fn new(
        ops: Arc<dyn ToolOps>,
        workspace: PathBuf,
        cwd: PathBuf,
        result_limit_bytes: usize,
        default_timeout: Option<Duration>,
    ) -> ToolExecutor {
        ToolExecutor {
            ops,
            workspace,
            cwd,
            result_limit_bytes,
            default_timeout,
            image_policy: ImagePolicy::unknown(),
            freshness: Arc::new(FileFreshnessTracker::new(true)),
            session_id: String::new(),
            auto_resize_images: true,
            spill_dir: None,
            skills_roots: None,
            session_env: None,
            loaded_instructions: std::collections::HashSet::new(),
            fleet: std::sync::Arc::new(std::sync::Mutex::new(lca_protocol::Fleet::default())),
            delegate_bin: None,
            read_filter: lca_permissions::ReadFilter::default(),
        }
    }

    /// The read rules `list`, `glob` and `grep` apply to what they find. The
    /// turn sets it for each of those calls.
    pub fn set_read_filter(&mut self, filter: lca_permissions::ReadFilter) {
        self.read_filter = filter;
    }

    /// What the active model can do with images (#39). Unknown by
    /// default: images pass through at original size. Set per turn from
    /// the resolved model's metadata.
    pub fn set_image_policy(&mut self, policy: ImagePolicy) {
        self.image_policy = policy;
    }

    /// Point the executor at the host's skill sources, so the `skill`
    /// tool loads bodies through the same files the merge reads (gh #43).
    /// Set by the front end alongside the agent config's own roots.
    pub fn set_skills_roots(&mut self, roots: Option<crate::skills::SkillsRoots>) {
        self.skills_roots = roots;
    }

    /// Point the executor at the session's attachment directory. Set by the
    /// agent loop per turn (the session owns the directory).
    pub fn set_spill_dir(&mut self, dir: Option<PathBuf>) {
        self.spill_dir = dir;
    }

    /// Set the session context shell children see (gh #129, pi's `PI_*`
    /// row): identifiers and names only, never secrets. Set by the agent
    /// loop alongside the spill dir; `None` restores ambient-only spawn.
    pub fn set_session_env(&mut self, env: Option<SessionEnv>) {
        self.session_env = env;
    }

    /// Set the read-before-edit gate (gh #117). `ToolExecutor::new`
    /// keeps it on (the historical behavior every existing row pins);
    /// the product default is off (pi parity) and arrives here through
    /// the host's config.
    pub fn set_edit_requires_read(&mut self, required: bool) {
        // Gh #628: the setting lives **in the session's tracker**, which the
        // extension host shares - one object, so extension-backed writers read
        // the same rule and one session's setting cannot reach another's.
        self.freshness.set_require_read(required);
    }

    /// The session's freshness record, for a caller that must hand the **same**
    /// instance to another surface (the extension host's `fs` capability).
    pub fn freshness(&self) -> Arc<FileFreshnessTracker> {
        self.freshness.clone()
    }

    /// Share a session's tracker with this executor (gh #628).
    ///
    /// The executor builds its own with the gate on, which is what every caller
    /// wants; this is for the surfaces that already hold one - the interface
    /// hands the same instance to the extension host, and a row that wants to
    /// watch the record from outside needs the same object.
    pub fn set_freshness(&mut self, freshness: Arc<FileFreshnessTracker>) {
        self.freshness = freshness;
    }

    /// Point the executor at the session it is driving (gh #628).
    ///
    /// One interface run keeps one executor across `/new`, `/resume`, `/fork`
    /// and `/tree` jumps. When the session id changes, the observations are
    /// cleared - reads belong to the session that made them - while the gate
    /// value stays, because that is the operator's setting rather than session
    /// state.
    pub fn enter_session(&mut self, session_id: &str) {
        if self.session_id != session_id {
            self.freshness.clear();
            self.session_id = session_id.to_string();
        }
    }

    /// Re-observe a file a **post-tool hook** rewrote (gh #628).
    ///
    /// The formatter extension runs `rustfmt` as a subprocess, so the rewrite
    /// never passes through a tool: without this the tracker still holds the
    /// pre-format bytes, and the model's next `edit` is refused as stale for a
    /// file *the session itself* just changed. `on_tool_result` hooks run after
    /// the tool, so the host re-reads the path the call named: the observation
    /// becomes the content that is now on disk.
    ///
    /// Only `edit` and `write` name a file this way, and only when the target
    /// still exists.
    pub fn reobserve_after_hooks(&mut self, call: &ToolCall) {
        if !matches!(call.name.as_str(), "edit" | "write") {
            return;
        }
        let Ok(args) = serde_json::from_str::<serde_json::Value>(&call.arguments) else {
            return;
        };
        let Some(path) = args.get("path").and_then(|value| value.as_str()) else {
            return;
        };
        let Ok(target) = resolve_target(&self.cwd, Path::new(path)) else {
            return;
        };
        if let Ok(bytes) = std::fs::read(&target) {
            self.freshness.observe(&target, &bytes);
        }
    }

    /// Set image downscaling (gh #82). `ToolExecutor::new` resizes
    /// (pi's default); off passes originals through.
    pub fn set_auto_resize_images(&mut self, resize: bool) {
        self.auto_resize_images = resize;
    }

    /// Write `full` under the spill dir by content hash, returning the hash.
    /// `None` when no session is attached or the write fails; the caller
    /// then keeps today's truncate-only behavior.
    fn spill(&self, full: &str) -> Option<String> {
        let dir = self.spill_dir.as_ref()?;
        let digest = sha256_hex(full.as_bytes());
        let path = dir.join(&digest);
        if path.exists() {
            return Some(digest);
        }
        lca_permissions::ensure_private_dir(dir).ok()?;
        lca_permissions::replace_private(&path, full.as_bytes()).ok()?;
        Some(digest)
    }

    /// Build a result, spilling the untruncated text when the display was
    /// cut (FR-TOOL-7). The hash rides in `extras` (the ABI's non-structural
    /// extension point) and the model gets a one-line stub naming it.
    /// The spill path rides the structured fields (gh #40), so the
    /// `--json` envelope and the session record name the file instead of
    /// burying it in prose.
    #[allow(clippy::too_many_arguments)] // one explicit count beside the spill's existing fields.
    fn spilled(
        &self,
        call_id: &str,
        full: &str,
        mut content: String,
        hidden: usize,
        truncated: bool,
        status: ToolResultStatus,
        exit_code: Option<i32>,
    ) -> ToolResult {
        // Gh #159/#718: callers mask the whole text before truncation, so the
        // spill is saved whole and cannot leak what the record masks.
        let attachment = truncated.then(|| self.spill(full)).flatten();
        if let Some(hash) = &attachment {
            content.push_str(&format!(
                "\n[full output: {} bytes, attachment {hash}]",
                full.len()
            ));
        }
        let full_output_path = attachment.as_deref().and_then(|hash| {
            self.spill_dir
                .as_ref()
                .map(|dir| dir.join(hash).to_string_lossy().into_owned())
        });
        let mut result = ToolResult {
            call_id: call_id.to_string(),
            status,
            content,
            truncated,
            images: Vec::new(),
            extras: Default::default(),
            exit_code,
            full_output_path,
            nested: Vec::new(),
            duration_ms: None,
        };
        if let Some(hash) = attachment {
            result.extras.insert("attachment".to_string(), hash);
        }
        if hidden > 0 {
            result
                .extras
                .insert("redacted".to_string(), hidden.to_string());
        }
        result
    }

    /// The workspace root this executor serves.
    pub fn workspace(&self) -> &Path {
        &self.workspace
    }

    /// What must be approved before this call runs (FR-TOOL-3): every shell
    /// command, and any tool call whose resolved target leaves the workspace -
    /// a write, or a read/list/search.
    pub fn required_permission(&self, call: &ToolCall) -> Option<Action> {
        let Ok(args) = serde_json::from_str::<serde_json::Value>(&call.arguments) else {
            return None;
        };
        match call.name.as_str() {
            "shell" => {
                let command = args
                    .get("command")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                Some(Action::Shell {
                    command: command.to_string(),
                    cwd: self.cwd.clone(),
                })
            }
            "write" | "edit" => {
                let path = args.get("path").and_then(|v| v.as_str())?;
                let target = resolve_target(&self.cwd, Path::new(path)).ok()?;
                self.write_action(&target)
            }
            // FR-TOOL-3 reads "a tool call targets a path outside the
            // workspace root", not just a write; a read/list/glob/grep outside
            // the workspace asks first too. `glob` takes a folder too, so a
            // deny rule must see it (gh #759). Gh #215: credential filenames
            // ask even in-workspace, or the turn never authorizes and the
            // sensitive escalation never fires. Gh #259: every read routes
            // through `authorize()` for rule matching — the trust fast path
            // and the R3 cut keep the no-rule case exactly as silent as
            // today, while allow/deny rules finally apply in-workspace.
            "read" | "list" | "glob" | "grep" => {
                let path = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
                let target = resolve_target(&self.cwd, Path::new(path)).ok()?;
                Some(Action::ReadPath { path: target })
            }
            _ => None,
        }
    }

    /// Run one call and return its result (FR-TOOL-7 marks truncation).
    /// Gh #214: the timer starts here — after the turn authorized, so
    /// permission-prompt waits never inflate it — and stamps
    /// `duration_ms` plus the WIT-compatible `extras["duration-ms"]`.
    pub async fn execute(
        &mut self,
        call: &ToolCall,
        on_output: &mut (dyn FnMut(&[u8]) + Send),
        cancel: &CancelFlag,
    ) -> ToolResult {
        let approved = self.required_permission(call);
        self.execute_approved(call, approved.as_ref(), on_output, cancel)
            .await
    }

    /// Append undiscovered subfolder instructions to a read/list
    /// result (gh #219): the walk stays inside the workspace (outside
    /// paths inject nothing), each file caps at 8 KiB, and loaded
    /// files record so a session hears each once.
    fn inject_local_instructions(&mut self, args: &serde_json::Value, result: &mut ToolResult) {
        let path = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
        let Ok(target) = crate::paths::resolve_target(&self.cwd, std::path::Path::new(path)) else {
            return;
        };
        let root =
            std::fs::canonicalize(&self.workspace).unwrap_or_else(|_| self.workspace.clone());
        for file in crate::paths::discover_instructions(&target, &root, &self.loaded_instructions) {
            let Ok(text) = std::fs::read_to_string(&file) else {
                continue;
            };
            let text = text.trim();
            if text.is_empty() {
                self.loaded_instructions.insert(file);
                continue;
            }
            let (capped, _) = crate::truncate::truncate_head_tail(text, 8192, usize::MAX, None);
            let rel = file.strip_prefix(&root).unwrap_or(&file);
            result.content.push_str(&format!(
                "\n\nLoaded localized instructions from {}:\n{capped}\n",
                rel.display()
            ));
            self.loaded_instructions.insert(file);
        }
    }

    /// The `skill` tool (gh #43): load one skill's full instructions by
    /// name, through the same files the merge reads. No permission gate:
    /// the merge already reads these files every turn without asking,
    /// so gating the lazy load would be theater. A restricted skill
    /// (`disable-model-invocation`) answers here only through
    /// `/skill:name`, never through this tool.
    async fn skill(&mut self, call: &ToolCall, args: &serde_json::Value) -> ToolResult {
        let Some(name) = args.get("name").and_then(|v| v.as_str()) else {
            return ToolResult::error(call.call_id.clone(), "name is required");
        };
        let Some(roots) = self.skills_roots.as_ref() else {
            return ToolResult::error(
                call.call_id.clone(),
                "skills are not configured on this host",
            );
        };
        let found = crate::skills::collect(roots)
            .into_iter()
            .find(|skill| skill.name == name);
        match found {
            None => ToolResult::error(call.call_id.clone(), format!("no skill named `{name}`")),
            Some(skill) if !skill.model_invocable => ToolResult::error(
                call.call_id.clone(),
                format!("skill `{name}` is available only through /skill:{name}"),
            ),
            Some(skill) => ToolResult::ok(
                call.call_id.clone(),
                format!(
                    "[skill {} from {}]\n{}",
                    name,
                    skill.source.label(),
                    skill.body
                ),
            ),
        }
    }

    async fn read(&mut self, call: &ToolCall, args: &serde_json::Value) -> ToolResult {
        let Some(path) = args.get("path").and_then(|v| v.as_str()) else {
            return ToolResult::error(call.call_id.clone(), "path is required");
        };
        // gh #405 gap 1: resolve a macOS screenshot by shape, and only when nothing
        // is at the literal path - an ordinary read is never second-guessed.
        let resolved = match resolve_target(&self.cwd, Path::new(path)) {
            Ok(target) => target,
            Err(err) => return ToolResult::error(call.call_id.clone(), err.to_string()),
        };
        let (target, miss) = crate::paths::screenshot_or_literal(resolved);
        let bytes = match self.ops.read(&target) {
            Ok(bytes) => bytes,
            Err(err) => {
                let hint = miss.as_ref().map(|m| format!("\n{m}")).unwrap_or_default();
                return ToolResult::error(
                    call.call_id.clone(),
                    format!("cannot read {path}: {err}{hint}"),
                );
            }
        };
        // Gh #628: **only a read that shows the model bytes counts.** The
        // observation used to be recorded here, before the offset and line-cap
        // checks, so `read(offset: 99999)` - which answers "beyond end of file"
        // and shows nothing - left the file marked fresh and authorised an edit
        // of content the model never saw. The image branch below and the window
        // at the end of this function record instead; every early return here is
        // a read that delivered no content.
        //
        // R5: an image file comes back as image content, not lossy UTF-8; the
        // interface renders it through the terminal's graphics ladder.
        // (#39: per-model vision and resize ride the executor's image
        // policy; unknown models behave exactly as before.)
        if let Some(media_type) = lca_protocol::sniff_image_media_type(&bytes) {
            self.freshness.observe(&target, &bytes);
            return crate::image::read_image_result(
                &self.image_policy,
                self.auto_resize_images,
                &call.call_id,
                media_type,
                bytes,
            );
        }
        let text = String::from_utf8_lossy(&bytes);
        let mut lines: Vec<&str> = text.split('\n').collect();
        if text.ends_with('\n') {
            lines.pop(); // the trailing newline is not an extra line
        }
        let total = lines.len();
        let offset = args
            .get("offset")
            .and_then(|v| v.as_u64())
            .unwrap_or(1)
            .max(1) as usize;
        if offset > total {
            return ToolResult::error(
                call.call_id.clone(),
                format!("Offset {offset} is beyond end of file ({total} lines total)"),
            );
        }
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize);
        if limit == Some(0) {
            return ToolResult::error(call.call_id.clone(), "limit must be at least 1");
        }
        let wanted_end = limit.map_or(total, |limit| (offset - 1).saturating_add(limit).min(total));
        let budget = self.result_limit_bytes;
        let end = truncate::page_end(&lines, offset, wanted_end, budget, READ_MAX_LINES);
        // The spill holds the whole requested window: the page cuts the
        // display, never the recoverable record.
        let window = numbered_window(&lines, offset, wanted_end);
        if end < offset {
            // #39: one line over the whole budget is not content to cut.
            let mut out = if self.ops.runs_commands() {
                format!(
                    "[Line {offset} is {}, exceeds {} limit. Use shell: sed -n '{offset}p' {path} | head -c {budget}]",
                    format_bytes(lines[offset - 1].len()),
                    format_bytes(budget),
                )
            } else {
                format!(
                    "[Line {offset} is {}, exceeds {} limit. Use grep to find the part you need.]",
                    format_bytes(lines[offset - 1].len()),
                    format_bytes(budget),
                )
            };
            if offset < total {
                out.push_str(&format!(
                    "\n[Use offset={} to continue after it.]",
                    offset + 1
                ));
            }
            let (window, _) = lca_debug::secret::redact_tool_text(&window);
            let (out, hidden) = lca_debug::secret::redact_tool_text(&out);
            return self.spilled(
                &call.call_id,
                &window,
                out,
                hidden,
                true,
                ToolResultStatus::Ok,
                None,
            );
        }
        let truncated = end < wanted_end;
        let mut out = numbered_window(&lines, offset, end);
        if truncated {
            let reason = if end + 1 - offset == READ_MAX_LINES {
                format!("{READ_MAX_LINES}-line")
            } else {
                format_bytes(budget)
            };
            out.push_str(&format!(
                "\n[Showing lines {offset}-{end} of {total} ({reason} limit). Use offset={} to continue.]",
                end + 1
            ));
        } else if end < total {
            out.push_str(&format!(
                "\n[{} more lines in file. Use offset={} to continue.]",
                total - end,
                end + 1
            ));
        }
        // The window is the model's view of the file, so this is the observation
        // (gh #628). A caller that asked for an in-range window has now seen the
        // bytes it will edit.
        self.freshness.observe(&target, &bytes);
        let (window, _) = lca_debug::secret::redact_tool_text(&window);
        let (out, hidden) = lca_debug::secret::redact_tool_text(&out);
        self.spilled(
            &call.call_id,
            &window,
            out,
            hidden,
            truncated,
            ToolResultStatus::Ok,
            None,
        )
    }

    async fn shell(
        &mut self,
        call: &ToolCall,
        args: &serde_json::Value,
        on_output: &mut (dyn FnMut(&[u8]) + Send),
        cancel: &CancelFlag,
    ) -> ToolResult {
        let Some(command) = args.get("command").and_then(|v| v.as_str()) else {
            return ToolResult::error(call.call_id.clone(), "command is required");
        };
        // Gh #409 §4.2: the reviewer role gets `shell` only for read-only git
        // inspection; the child sets this flag, and the guard lives here so a
        // model that asks for anything else is refused before permission or
        // execution, not asked nicely in a prompt.
        if std::env::var_os(READ_ONLY_SHELL_ENV).is_some()
            && !lca_permissions::shell::read_only_git(command)
        {
            return ToolResult::error(
                call.call_id.clone(),
                "this worker's role is read-only: its shell accepts only one read-only git inspection command (git diff, git log, git show, git status, git rev-parse, git blame, git ls-files, git describe or git diff-tree); use read, list, glob and grep for files; nothing ran",
            );
        }
        // A per-call `timeout` overrides the configured default for this
        // call (gh #40, pi's `bash` parameter of the same name). Zero or
        // negative is rejected like pi rejects it: a timeout that fires
        // immediately helps nothing and hides the mistake.
        let timeout = match args.get("timeout").and_then(|v| v.as_u64()) {
            Some(0) => {
                return ToolResult::error(
                    call.call_id.clone(),
                    "timeout must be at least 1 second",
                );
            }
            Some(secs) => Some(Duration::from_secs(secs)),
            None => self.default_timeout,
        };

        let (outcome, full) = match self
            .ops
            .exec(
                command,
                &self.cwd,
                timeout,
                on_output,
                cancel.clone(),
                self.session_env.as_ref(),
            )
            .await
        {
            Ok(pair) => pair,
            Err(err) => {
                return ToolResult::error(
                    call.call_id.clone(),
                    format!("cannot run command: {err}"),
                );
            }
        };
        let full_text = String::from_utf8_lossy(&full);
        // Gh #718: mask the whole text before truncation, so a value cut in
        // half by the display limit is still recognized and masked.
        let (full_text, hidden) = lca_debug::secret::redact_tool_text(&full_text);
        // Gh #216: shell keeps invocation flags (head) and the failure
        // summary (tail); bytes alone bound it, as before.
        let (content, truncated) =
            truncate::truncate_head_tail(&full_text, self.result_limit_bytes, usize::MAX, None);
        let (status, content, exit_code) = match outcome {
            ExecOutcome::Exit { code: 0 } => (
                ToolResultStatus::Ok,
                if content.is_empty() {
                    "(no output)".to_string()
                } else {
                    content
                },
                Some(0),
            ),
            ExecOutcome::Exit { code } => (
                ToolResultStatus::Error,
                format!("{content}\nCommand exited with code {code}"),
                Some(code),
            ),
            ExecOutcome::Timeout => (
                ToolResultStatus::Timeout,
                match timeout {
                    Some(limit) => format!(
                        "{content}\nCommand timed out after {} seconds",
                        limit.as_secs()
                    ),
                    None => format!("{content}\nCommand timed out"),
                },
                None,
            ),
            ExecOutcome::Cancelled => (
                ToolResultStatus::Error,
                format!("{content}\nCommand cancelled"),
                None,
            ),
        };
        self.spilled(
            &call.call_id,
            &full_text,
            content,
            hidden,
            truncated,
            status,
            exit_code,
        )
    }
}

/// Resolve a tool-supplied path against the working directory, following
/// the deepest existing ancestor so `..` and symlinks are both honoured
/// before any inside-workspace check (FR-TOOL-3, threat model's traversal
/// scenarios).
/// Truncate at a line boundary, keeping the head (FR-TOOL-7).
/// The offset window with line numbers, as the model sees it.
fn numbered_window(lines: &[&str], offset: usize, end: usize) -> String {
    let mut numbered = String::new();
    for (index, line) in lines[offset - 1..end].iter().enumerate() {
        numbered.push_str(&format!("{:6}\t{line}\n", offset + index));
    }
    numbered
}

fn truncate_line(line: &str, max_chars: usize) -> String {
    if line.chars().count() <= max_chars {
        line.to_string()
    } else {
        let head: String = line.chars().take(max_chars).collect();
        format!("{head}... [truncated]")
    }
}

fn format_bytes(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes}B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1}KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1}MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// Pi-name aliases for built-in tools (gh #119 decision): the model may
/// call these names; everything downstream (permission, dispatch, records)
/// sees the canonical name. One entry per tool in the schema (no
/// tool-count bloat); the descriptions name the aliases. Records always
/// store the canonical name, so logs, the reserved-name registry
/// (FR-EXT-11), and headless consumers never break.
pub fn canonical_tool_name(name: &str) -> &str {
    match name {
        "find" => "glob",
        "ls" => "list",
        "bash" => "shell",
        _ => name,
    }
}

/// Why a glob pattern did not compile (gh #571).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GlobPatternError {
    /// The pattern is not valid glob syntax.
    #[error("{0}")]
    InvalidGlob(String),
}

/// A compiled glob with `*`-stays-in-segment semantics (gh #119,
/// pi's `find` contract): `*` and `?` never cross `/`, `**` spans any
/// number of segments including none. Character classes and alternates
/// ride along; the hand-rolled matcher they replace knew neither.
pub fn glob_matcher(pattern: &str) -> Result<globset::GlobMatcher, GlobPatternError> {
    globset::GlobBuilder::new(pattern)
        .literal_separator(true)
        .build()
        .map(|glob| glob.compile_matcher())
        .map_err(|err| GlobPatternError::InvalidGlob(err.to_string()))
}

#[cfg(test)]
mod tests {
    use super::{glob_matcher, is_inside, resolve_target};
    use std::path::Path;

    #[test]
    fn glob_matches_segments_and_double_star() {
        let yes = |pattern: &str, path: &str| {
            glob_matcher(pattern).expect("valid pattern").is_match(path)
        };
        assert!(yes("src/**/*.rs", "src/a/b/main.rs"));
        assert!(yes("**/*.rs", "main.rs"));
        assert!(yes("*.rs", "main.rs"));
        assert!(!yes("*.rs", "src/main.rs"));
        assert!(yes("a?c", "abc"));
        assert!(!yes("a?c", "ac"));
    }

    #[test]
    fn inside_is_component_wise_not_a_string_prefix() {
        assert!(is_inside(Path::new("/ws/src/x"), Path::new("/ws")));
        assert!(!is_inside(Path::new("/ws-evil/x"), Path::new("/ws")));
    }

    #[test]
    fn resolve_target_normalizes_parent_traversal() {
        let root = lca_testkit::scratch_path("lca-resolve");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("ws")).expect("mkdir");
        let resolved =
            resolve_target(&root.join("ws"), Path::new("../outside.txt")).expect("resolves");
        let canonical_root = std::fs::canonicalize(&root).expect("canonical");
        assert_eq!(resolved, canonical_root.join("outside.txt"));
        std::fs::remove_dir_all(&root).ok();
    }
}
