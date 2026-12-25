//! Auto-format on file-mutating tool results (gh #220): after a
//! successful `write`, `edit`, or `hash_edit` - **every built-in writing
//! tool** (gh #284 added the third; a new writing tool belongs in
//! [`extract_path`] with the same "it mutates a file" reason) - the
//! project's formatter runs over the touched file before the next step. Language knowledge
//! (`rustfmt`, `ruff`/`black`, `gofmt`, `biome`/`prettier`, `zig fmt`)
//! lives here, not in core (ADR-0013: external tool wrapping is a
//! runtime extension).
//!
//! Every degradation is a warning plus an untouched result:
//! formatter missing, formatter failing, unknown extension,
//! toggled off, non-`ok` outcome. Formatting must never break a
//! turn, and the result patch is always identity (the model's error
//! state — and success state — survive byte for byte).
//!
//! Spawning runs through the `process` capability, which means host
//! authorization like any other command: pre-approve the project's
//! formatter with an allow rule, or approve per file. A denial warns
//! like a missing binary.
//!
//! # Unsafe-code exemption
//!
//! The `wasm32` halves carry generated `wit-bindgen` export shims;
//! the module holds the allowance.

#![deny(unsafe_code)]

use std::sync::Mutex;

/// The manifest this form ships with (single source for
/// [`manifest_grants`]; a test keeps them in step).
pub const MANIFEST: &str = include_str!("../extension.toml");

/// The grants the manifest declares: `process` for the formatter
/// binaries, read-write on the workspace for the files - nothing else.
#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::expect_used)] // the extension's own literal manifest patterns are valid by construction.
pub fn manifest_grants() -> lca_tools::CapabilityGrants {
    lca_tools::CapabilityGrants {
        fs: vec![
            lca_permissions::ScopeGrant::parse("workspace", lca_permissions::FsMode::ReadWrite)
                .expect("the manifest's own scope parses"),
        ],
        fs_declared: true,
        process: true,
        ..Default::default()
    }
}

/// One formatter invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatterCommand {
    /// The binary (`rustfmt`, `ruff`, ...).
    pub program: String,
    /// Arguments with the file already in place.
    pub args: Vec<String>,
}

/// Pick the formatter for a workspace-relative path, probing config
/// files through `has_file`. `None` means no formatter claims this
/// file (silent skip, never error).
pub fn select_formatter(path: &str, has_file: impl Fn(&str) -> bool) -> Option<FormatterCommand> {
    let run = |program: &str, args: &[&str]| {
        let mut full: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        full.push(path.to_string());
        Some(FormatterCommand {
            program: program.to_string(),
            args: full,
        })
    };
    match path.rsplit('.').next().unwrap_or("") {
        "rs" => run("rustfmt", &[]),
        "go" => run("gofmt", &["-w"]),
        "zig" => run("zig", &["fmt"]),
        "py" if has_file("ruff.toml") || has_file("pyproject.toml") => run("ruff", &["format"]),
        "py" => run("black", &[]),
        "ts" | "js" | "tsx" | "jsx" | "mjs" | "cjs" if has_file("biome.json") => {
            run("biome", &["format", "--write"])
        }
        "ts" | "js" | "tsx" | "jsx" | "mjs" | "cjs" => run("prettier", &["--write"]),
        _ => None,
    }
}

/// Whether a workspace-relative path lies under a directory a bare run must
/// not touch (`lca_tools::SKIP_DIRS`: VCS internals and build output).
///
/// Matching is **component-wise**, not a substring test, and that is the whole
/// subtlety: `src/targeted/x.rs` is an ordinary source file whose directory
/// merely starts with `target`, and `src/.gitignore` is a config file whose
/// name merely starts with `.git`. Only a path component equal to a skip name
/// counts. A leading `./` or a trailing slash is tolerated, since a user types
/// both.
///
/// Native-only, like the walk it serves: `lca-tools` is a desktop dependency
/// (its capability engine needs the host), so the WASM half - which can only
/// log and never spawn - does not compile these three helpers.
#[cfg(not(target_arch = "wasm32"))]
pub fn is_skipped_path(path: &str) -> bool {
    path.split('/')
        .filter(|component| !component.is_empty() && *component != ".")
        .any(|component| lca_tools::SKIP_DIRS.contains(&component))
}

/// The skip root a path lies under, for the refusal message. `None` when the
/// path is formattable.
#[cfg(not(target_arch = "wasm32"))]
pub fn skip_root(path: &str) -> Option<&'static str> {
    path.split('/')
        .filter(|component| !component.is_empty() && *component != ".")
        .find_map(|component| {
            lca_tools::SKIP_DIRS
                .iter()
                .find(|root| **root == component)
                .copied()
        })
}

/// Why an explicitly named path is refused (acceptance 2), or `None` when it
/// is formattable. The message names the root and the reason, because a
/// refusal a user cannot understand reads as a bug.
#[cfg(not(target_arch = "wasm32"))]
pub fn refusal_reason(path: &str) -> Option<String> {
    skip_root(path).map(|root| {
        format!(
            "{path}: refused - `{root}/` holds generated or version-control content; \
             run the formatter on source files instead"
        )
    })
}

/// Extract the touched path from a tool call's arguments — but only
/// for the file-mutating tools. Any other tool's `path` field (a
/// `read` included) never triggers a format.
///
/// The list is **every built-in writing tool**: the two core tools (`write`,
/// `edit`) and the shipped extension `hash_edit` (gh #284 - before that, a session
/// whose model used hash_edit never auto-formatted, and nothing reported the
/// skip). A tool that does not mutate a file (`read`, `grep`, `glob`, `list`,
/// `shell`) is never listed here, however convenient `path` looks.
pub fn extract_path(tool: &str, arguments: &str) -> Option<String> {
    if !matches!(tool, "edit" | "write" | "hash_edit") {
        return None;
    }
    serde_json::from_str::<serde_json::Value>(arguments)
        .ok()?
        .get("path")?
        .as_str()
        .map(str::to_string)
}

/// The whole call's budget, from spawn to reap (gh #634 slice 2).
///
/// A formatter is an **optional improvement**, so its cost must be bounded the
/// way its failure already is (a warning plus an untouched result). Ten seconds
/// is generous for formatting one file - the slowest real formatter on a large
/// source file measured well inside it - and short enough that a formatter which
/// never exits, or never reads the file it was handed, costs a turn ten seconds
/// rather than the turn itself. There is one clock for the wait and the stderr
/// read, because two independently bounded waits still add up to a hang.
pub const FORMAT_BUDGET: std::time::Duration = std::time::Duration::from_secs(10);

/// What the hook did with one tool result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookOutcome {
    /// The formatter ran clean over the file.
    Formatted {
        /// The binary that ran.
        program: String,
    },
    /// Nothing ran, with the reason (off, non-ok, unknown tool or
    /// type, no path).
    Skipped(String),
    /// The formatter was attempted but warned (missing, denied,
    /// failing): the result stays untouched either way.
    Warning(String),
    /// The path lies under a directory a bare run never touches
    /// (gh #357: VCS internals, build output). Named separately from
    /// [`HookOutcome::Skipped`] so the refusal is visible rather than
    /// silent.
    Refused(String),
}

/// The process surface the hook needs: spawn, wait, and the failure
/// text. Denials surface as spawn errors, which warn like a missing
/// binary.
pub trait ProcessView {
    /// Spawn the formatter in the workspace; the handle, or the
    /// reason it never started.
    fn spawn(&self, program: &str, args: &[String]) -> Result<u32, String>;
    /// Wait for the handle; the exit code.
    ///
    /// **This removes the handle from the engine's table** (`take_process`), which
    /// is why [`Self::read_stderr`] must be called *before* it: after the wait
    /// there is nothing left to read, and a failing formatter's own words are
    /// lost (gh #284).
    ///
    /// It is also the **reap**: the host reaps the child when the handle is
    /// taken, so a formatter that is killed on the budget must still be waited
    /// for afterwards (gh #634 - a timeout-only fix leaves a zombie).
    fn wait(&self, handle: u32) -> Result<i32, String>;

    /// Whether the child has exited, **without** reaping it (gh #634: the peek
    /// the budget polls; the engine's `process_has_exited` does not take the
    /// handle, so the tail is still readable afterwards).
    fn has_exited(&self, handle: u32) -> bool;

    /// Kill the child's process tree (gh #634: the budget's expiry). The handle
    /// stays in the table until [`Self::wait`], which is what reaps it.
    fn kill(&self, handle: u32);
    /// What the handle has **already** written to stderr - the failing
    /// formatter's own words - without waiting (gh #284).
    ///
    /// Returns the bytes the child wrote (empty when it wrote nothing, or when the
    /// handle is unreadable), and **must not block**: it is called on a child that
    /// has failed but may not have closed its pipe yet, so a formatter that hangs
    /// must not turn a warning into a hang.
    ///
    /// **Why `String` and not `Result<String, String>`.** The defect was
    /// indistinguishable from a legitimate answer - every failing formatter
    /// reported `"rustfmt exited 1 for src/x.rs: "`, a dangling colon - so a
    /// `Result` would let "the read failed" be reported differently from "the
    /// child said nothing". It was written that way first and reverted: the trait
    /// is implemented by fakes in `tests/regressions/357-formatter-skip-vcs-and-build-roots.rs`,
    /// which is **outside this cycle's file boundary**, so a signature change would
    /// have rippled into a guard this cycle has no mandate to touch. What is lost
    /// is stated rather than hidden: an unreadable handle still reports an empty
    /// tail, exactly as it did before (it just no longer reports it *because the
    /// tail was hardcoded*), and the warning's copy is unchanged.
    ///
    /// `budget` is what is left of [`FORMAT_BUDGET`] when the read starts: the
    /// read may not outlive the same clock the wait is on (gh #634).
    fn read_stderr(&self, handle: u32, budget: std::time::Duration) -> String;
}

/// The filesystem surface the formatter needs: existence probes (to pick a
/// config-aware formatter) and the two calls a workspace walk is built from.
///
/// `list` is deliberately **one level**: the recursive, skip-aware walk is
/// [`walk_workspace`], a free function over this trait. Keeping the recursion
/// out of the implementation is what lets a test drive the real walker over a
/// fabricated tree instead of re-implementing it.
pub trait FsView {
    /// Whether a workspace-relative path exists.
    fn exists(&self, path: &str) -> bool;
    /// Workspace-relative entries directly under `dir`, one level.
    fn list(&self, dir: &str) -> Vec<String>;
    /// `(is_dir, len)` for a workspace-relative path, or `None` when it is
    /// unreadable or outside the granted scope.
    fn stat(&self, path: &str) -> Option<(bool, u64)>;
}

/// Recursively collect every file under `dir`, never descending into a
/// directory named in [`lca_tools::SKIP_DIRS`].
///
/// Gh #357. Two properties this carries:
///
/// * **The skip is evaluated at descent time**, not by filtering afterwards.
///   Not descending is the entire saving: `.git/objects` on a real repo is
///   tens of thousands of stat calls across the capability boundary, and no
///   post-filter can un-pay that.
/// * **Matching is component-wise** (the same rule [`is_skipped_path`] uses),
///   so `src/targeted/` and `src/.gitignore.rs` are ordinary content while
///   `nested/target/gen.rs` is not.
///
/// An unreadable directory ends that subtree and nothing else: a permission
/// denial deep in the tree must not abort the walk.
#[must_use]
#[cfg(not(target_arch = "wasm32"))]
pub fn walk_workspace(fs: &dyn FsView, dir: &str) -> Vec<String> {
    let mut files = Vec::new();
    for entry in fs.list(dir) {
        let path = if dir.is_empty() {
            entry.clone()
        } else {
            format!("{dir}/{entry}")
        };
        let path = path.trim_end_matches('/').to_string();
        match fs.stat(&path) {
            Some((false, _)) => files.push(path),
            Some((true, _)) => {
                if is_skipped_path(&path) {
                    continue;
                }
                files.extend(walk_workspace(fs, &path));
            }
            None => {}
        }
    }
    files
}

/// Wait for `handle` to exit, polling until `deadline`; `false` when the clock
/// ran out (gh #634 slice 2).
///
/// The peek is `has_exited`, which does not take the handle: the caller still
/// needs it to kill, wait and read. Ten milliseconds is the same tick the stderr
/// read uses, so a formatter's normal completion is not slowed down by the
/// deadline's existence.
fn wait_until_exit(process: &dyn ProcessView, handle: u32, deadline: std::time::Instant) -> bool {
    loop {
        if process.has_exited(handle) {
            return true;
        }
        let now = std::time::Instant::now();
        if now >= deadline {
            return false;
        }
        std::thread::sleep(
            std::time::Duration::from_millis(10).min(deadline.saturating_duration_since(now)),
        );
    }
}

/// The toggleable state: on by default, flipped by command.
pub struct FormatterState {
    enabled: Mutex<bool>,
}

impl Default for FormatterState {
    /// On: format every successful edit/write result.
    fn default() -> FormatterState {
        FormatterState::new()
    }
}

impl FormatterState {
    /// On: format every successful edit/write result.
    pub fn new() -> FormatterState {
        FormatterState {
            enabled: Mutex::new(true),
        }
    }

    /// Off: used by tests (users flip with the command).
    pub fn disabled() -> FormatterState {
        FormatterState {
            enabled: Mutex::new(false),
        }
    }

    /// Whether auto-format currently runs.
    pub fn enabled(&self) -> bool {
        *self
            .enabled
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// Handle one tool result: the outcome matrix. The caller maps
    /// every outcome to an identity result patch.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn handle_result(
        &self,
        process: &dyn ProcessView,
        fs: &dyn FsView,
        tool: &str,
        arguments: &str,
        status_ok: bool,
    ) -> HookOutcome {
        if !self.enabled() {
            return HookOutcome::Skipped("auto-format is off".to_string());
        }
        if !status_ok {
            return HookOutcome::Skipped("the tool result was not ok".to_string());
        }
        let Some(path) = extract_path(tool, arguments) else {
            return HookOutcome::Skipped("no formattable file in this call".to_string());
        };
        self.format_file(process, fs, &path)
    }

    /// Format one file through its formatter: the shared core of the
    /// hook and the `run` command.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn format_file(
        &self,
        process: &dyn ProcessView,
        fs: &dyn FsView,
        path: &str,
    ) -> HookOutcome {
        // Gh #357: a path under a VCS or build root is refused, never
        // formatted - even when the user named it explicitly. This is the one
        // gate both the hook and `run <path>` pass through, so an explicit
        // path and a model-touched path get the same answer.
        if let Some(reason) = refusal_reason(path) {
            return HookOutcome::Refused(reason);
        }
        let Some(command) = select_formatter(path, |probe| fs.exists(probe)) else {
            return HookOutcome::Skipped(format!("no formatter for {path}"));
        };
        let handle = match process.spawn(&command.program, &command.args) {
            Ok(handle) => handle,
            Err(reason) => {
                return HookOutcome::Warning(format!(
                    "{} did not run for {path}: {reason}",
                    command.program
                ));
            }
        };
        // Gh #634 slice 2: **one clock for the whole call.** The read used to be
        // bounded and the wait was not, so a formatter that stopped reading its
        // stdin - or simply never exited - hung the turn forever: `wait` has no
        // deadline in the engine, and a hook runs synchronously inside a turn.
        let deadline = std::time::Instant::now() + FORMAT_BUDGET;
        if !wait_until_exit(process, handle, deadline) {
            // Expire it: kill the tree, then wait so the child is **reaped**
            // rather than left as a zombie whose handle no one holds.
            process.kill(handle);
            let _ = process.wait(handle);
            return HookOutcome::Warning(format!(
                "{} did not finish within {}s for {path}; the file was left as the tool wrote it",
                command.program,
                FORMAT_BUDGET.as_secs()
            ));
        }
        // Gh #284: **read the tail before waiting**, because `wait` removes the
        // handle from the engine's table (`take_process`) and a closed handle can
        // never be read again. The read is non-blocking
        // (`process_read_stderr_buffered`), so it is safe against a child that is
        // still alive: it answers what has already been written rather than waiting
        // for a write that may never come.
        let stderr = process.read_stderr(
            handle,
            deadline.saturating_duration_since(std::time::Instant::now()),
        );
        match process.wait(handle) {
            Ok(0) => HookOutcome::Formatted {
                program: command.program,
            },
            Ok(code) => {
                let tail: String = stderr
                    .trim()
                    .chars()
                    .rev()
                    .take(300)
                    .collect::<String>()
                    .chars()
                    .rev()
                    .collect();
                HookOutcome::Warning(format!(
                    "{} exited {code} for {path}: {tail}",
                    command.program
                ))
            }
            Err(reason) => HookOutcome::Warning(format!(
                "{} never finished for {path}: {reason}",
                command.program
            )),
        }
    }

    /// The `formatter` command: `on`, `off`, `run [path]` (a file, or
    /// the whole workspace when empty). Reports plain text for the
    /// notice area.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn handle_command(
        &self,
        process: &dyn ProcessView,
        fs: &dyn FsView,
        argument: &str,
    ) -> String {
        let mut words = argument.split_whitespace();
        match words.next().unwrap_or("") {
            "on" => {
                *self
                    .enabled
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner()) = true;
                "formatter: on — successful edit/write results format automatically".to_string()
            }
            "off" => {
                *self
                    .enabled
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner()) = false;
                "formatter: off — results pass through untouched".to_string()
            }
            "run" => {
                let targets: Vec<String> = match words.next() {
                    // An explicitly named path is still passed through
                    // [`FormatterState::format_file`], which refuses a skip
                    // root with a reason (gh #357 acceptance 2) - so naming
                    // `target/gen/out.rs` reports the refusal rather than
                    // silently formatting build output.
                    Some(path) => vec![path.to_string()],
                    // The bare run: the skip-aware walk, then the extension
                    // filter. `walk_workspace` never descends into
                    // `lca_tools::SKIP_DIRS`, so generated and VCS content is
                    // neither stat'ed nor formatted (gh #357).
                    None => walk_workspace(fs, "")
                        .into_iter()
                        .filter(|path| select_formatter(path, |probe| fs.exists(probe)).is_some())
                        .collect(),
                };
                if targets.is_empty() {
                    return "formatter: nothing formattable found".to_string();
                }
                let mut lines = Vec::new();
                for target in targets {
                    match self.format_file(process, fs, &target) {
                        HookOutcome::Formatted { program } => {
                            lines.push(format!("{target}: {program}"));
                        }
                        HookOutcome::Skipped(reason)
                        | HookOutcome::Warning(reason)
                        | HookOutcome::Refused(reason) => {
                            lines.push(format!("{target}: {reason}"));
                        }
                    }
                }
                lines.join("\n")
            }
            _ => "formatter: on|off|run [path]".to_string(),
        }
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
        fn exists(&self, path: &str) -> bool {
            self.fs_stat("workspace", path).is_ok()
        }

        /// One level only. The recursion lives in
        /// [`super::walk_workspace`], so the skip rule has exactly one
        /// implementation and a test can drive it without a real filesystem.
        fn list(&self, dir: &str) -> Vec<String> {
            self.fs_list("workspace", dir).unwrap_or_default()
        }

        fn stat(&self, path: &str) -> Option<(bool, u64)> {
            self.fs_stat("workspace", path).ok()
        }
    }

    impl ProcessView for lca_tools::Capabilities {
        fn spawn(&self, program: &str, args: &[String]) -> Result<u32, String> {
            let owned: Vec<String> = args.to_vec();
            self.process_spawn(program, &owned, "workspace")
                .map_err(|err| err.to_string())
        }

        fn wait(&self, handle: u32) -> Result<i32, String> {
            self.process_wait(handle).map_err(|err| err.to_string())
        }

        /// Gh #634: the non-consuming peek the budget polls. A refusal (a handle
        /// a concurrent kill took) reads as "exited", so the caller stops waiting
        /// and reports what the wait says.
        fn has_exited(&self, handle: u32) -> bool {
            self.process_has_exited(handle).unwrap_or(true)
        }

        /// Gh #634: the budget's expiry. Killing the tree is the engine's (a
        /// formatter may have spawned children); the handle is reaped by the
        /// `wait` that follows, which is the half that stops a zombie.
        fn kill(&self, handle: u32) {
            let _ = self.process_kill(handle);
        }

        /// Gh #284: the failing formatter's own words, through gh #459's bounded
        /// read (`process_read_stderr_buffered`), which answers `Some(empty)` for a
        /// live child with nothing written and drains a closed pipe.
        ///
        /// A child that has **exited** closes its pipe, so draining to EOF collects
        /// everything it wrote - the shape `crates/lca-mcp/src/stdio_tail.rs` documents,
        /// including "2 of 5 runs missed the last words through a purely-buffered
        /// read". A live child may never close its pipe, so that case takes only
        /// what is there.
        ///
        /// **The whole read is bounded** (`SETTLE`), and it has to be: a buffered
        /// read alone collected *nothing* in practice, because rustfmt writes its
        /// diagnostics after the spawn returns (measured: the warning still read
        /// `rustfmt exited 1 for src/broken.rs: `). So it waits for the child to
        /// exit - peeking through `process_has_exited`, which does **not** remove
        /// the handle, unlike `process_wait` - for at most two seconds, then takes
        /// whatever arrived. A formatter that wedges costs a bounded delay and a
        /// warning; it never turns a warning into a hang.
        fn read_stderr(&self, handle: u32, budget: std::time::Duration) -> String {
            const TAIL_BYTES: usize = 2000;
            /// How long the read waits for the child's pipe to close. A formatter
            /// that is genuinely wedged must not turn a warning into a hang, so the
            /// wait is bounded and the tail is whatever arrived by then.
            const SETTLE: std::time::Duration = std::time::Duration::from_secs(2);
            // Gh #634: the read may not outlive the whole call's clock. The child
            // has already exited by the time this runs (the budget waited for
            // it), so `SETTLE` is normally idle; the bound matters when the wait
            // reported an exit and the pipe still had a writer.
            let settle = SETTLE.min(budget);
            let started = std::time::Instant::now();
            // A live child may never close its pipe, and a buffered read of a live
            // child answers "nothing yet" - measured here: rustfmt writes its
            // diagnostics *after* the spawn returns, so a single pre-wait buffered
            // read collected not one byte and the warning kept its dangling colon.
            // So wait for the child to exit, bounded. `process_has_exited` peeks
            // without removing the handle from the table (that is `process_wait`'s
            // job, which is exactly why this runs before it).
            while !self.process_has_exited(handle).unwrap_or(false) {
                if started.elapsed() >= settle {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            let mut collected: Vec<u8> = Vec::new();
            loop {
                // Once the child has exited its pipe is closed, so this read returns
                // at EOF rather than blocking; before that, the read is bounded to
                // what is buffered. Either way it returns (gh #459's contract).
                let chunk = if self.process_has_exited(handle).unwrap_or(false) {
                    self.process_read_stderr(handle, TAIL_BYTES)
                } else {
                    self.process_read_stderr_buffered(handle, TAIL_BYTES)
                };
                match chunk {
                    Ok(Some(bytes)) if !bytes.is_empty() => collected.extend_from_slice(&bytes),
                    // `None` is EOF and an `Err` is "the handle is gone": both end
                    // the read with whatever was already collected.
                    _ => break,
                }
            }
            String::from_utf8_lossy(&collected).into_owned()
        }
    }

    /// The native handle: hook plus commands over the engine.
    pub struct Formatter {
        state: FormatterState,
        cap: Arc<lca_tools::Capabilities>,
    }

    impl Formatter {
        /// Build from the engine whose manifest grants carry
        /// `process` and workspace read-write.
        pub fn new(cap: Arc<lca_tools::Capabilities>) -> Formatter {
            Formatter {
                state: FormatterState::new(),
                cap,
            }
        }
    }

    impl ExtensionDispatch for Formatter {
        fn name(&self) -> &str {
            "formatter"
        }

        fn delivery(&self) -> DeliveryMode {
            DeliveryMode::Native
        }

        fn worlds(&self) -> Vec<World> {
            vec![World::HooksToolResult, World::Command]
        }

        fn tool_specs(&self) -> Result<Vec<lca_protocol::ToolSpec>, DispatchError> {
            Err(DispatchError::MissingWorld {
                extension: "formatter".to_string(),
                world: "tool",
            })
        }

        fn execute_tool<'a>(
            &'a self,
            _call: &'a lca_protocol::ToolCall,
        ) -> DispatchFuture<'a, Result<lca_protocol::ToolResult, DispatchError>> {
            Box::pin(std::future::ready(Err(DispatchError::MissingWorld {
                extension: "formatter".to_string(),
                world: "tool",
            })))
        }

        fn command_specs(&self) -> Result<Vec<lca_protocol::CommandSpec>, DispatchError> {
            // One spec, verbs as arguments (`/formatter on`,
            // `/formatter run src/main.rs`): the WASM component serves
            // one spec per world, so three colon specs would fragment
            // the interface across modes.
            Ok(vec![lca_protocol::CommandSpec {
                name: "formatter".to_string(),
                hint: "on|off|run [path]".to_string(),
                completion: lca_protocol::Completion::File,
                extras: Default::default(),
            }])
        }

        fn invoke_command(
            &self,
            _name: &str,
            argument: &str,
        ) -> Result<Vec<lca_protocol::CommandEffect>, DispatchError> {
            Ok(vec![lca_protocol::CommandEffect::ShowWidget(
                self.state
                    .handle_command(self.cap.as_ref(), self.cap.as_ref(), argument),
            )])
        }

        fn transform_messages(
            &self,
            _messages: Vec<lca_protocol::ChatMessage>,
        ) -> DispatchFuture<
            'static,
            Result<Result<Vec<lca_protocol::ChatMessage>, String>, DispatchError>,
        > {
            Box::pin(std::future::ready(Err(DispatchError::MissingWorld {
                extension: "formatter".to_string(),
                world: "context-transform",
            })))
        }
        fn on_tool_result<'a>(
            &'a self,
            call: &'a lca_protocol::ToolCall,
            result: &'a lca_protocol::ToolResult,
        ) -> DispatchFuture<'a, Result<lca_protocol::ToolResultPatch, DispatchError>> {
            let outcome = self.state.handle_result(
                self.cap.as_ref(),
                self.cap.as_ref(),
                &call.name,
                &call.arguments,
                result.status == lca_protocol::ToolResultStatus::Ok,
            );
            // Identity, always: formatting is a side effect on the
            // file, never a rewrite of what the model saw. A warning
            // that mutated the result would teach the model the file
            // is broken when only its style pass failed.
            let _ = outcome;
            Box::pin(std::future::ready(Ok(
                lca_protocol::ToolResultPatch::default(),
            )))
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::Formatter;

// ---------------------------------------------------------------------------
// WASM delivery mode: the result hook plus the commands
// ---------------------------------------------------------------------------

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims
mod wasm_mode {

    // The hook world imports the log and the extension's own `state` bag: no fs
    // reads, no process spawns. The WASM half therefore decides (which formatter
    // the file claims) and reports (host log + identity patch), while the actual
    // spawn stays native-only.
    //
    // **The switch has exactly one authority: the host's state bag** (gh #634
    // slice 2). It used to be a guest `static`, and the command world and the
    // hooks world are separate `Store`s - separate linear memories - so
    // `/formatter off` wrote a flag the hook could never read. The key is the
    // extension's own namespace (`state` is identity-scoped by the host), so no
    // other extension can read or write it.
    /// The one key both halves use. **Absent reads as on**: the extension ships
    /// enabled and a fresh install has never written it, so `"0"` is the only
    /// value that turns it off.
    const ENABLED_KEY: &str = "enabled";

    mod wasm_hook {
        wit_bindgen::generate!({
            path: "../../wit",
            world: "hooks-tool-result",
            export_macro_name: "export_formatter_hook",
            with: {
                "lca:host/log@0.7.0": generate,
                // Gh #634 slice 2: the switch the command world writes.
                "lca:host/state@0.7.0": generate,
                // Gh #4: the clock and the active session's id (additive).
                "lca:host/clock@0.7.0": generate,
                "lca:host/session-turns@0.7.0": generate,
                "lca:host/types@0.7.0": generate,
            },
        });

        use exports::lca::ext::hook_tool_result::{Guest, ToolCall, ToolResult, ToolResultPatch};
        use lca::ext::types::ToolStatus;
        use lca::host::{log, state};

        pub struct FormatterHook;

        impl Guest for FormatterHook {
            fn on_tool_result(call: ToolCall, outcome: ToolResult) -> ToolResultPatch {
                let none = ToolResultPatch {
                    content: None,
                    is_error: None,
                };
                // Gh #634 slice 2: the switch is host state, not a guest
                // `static`, because this world and the command world are
                // different instances with different memories.
                let on = match state::read(super::ENABLED_KEY) {
                    Some(bytes) => bytes != b"0",
                    None => true,
                };
                if !on {
                    return none;
                }
                if outcome.status != ToolStatus::Ok {
                    return none;
                }
                let Some(path) = super::super::extract_path(&call.name, &call.arguments) else {
                    return none;
                };
                match super::super::select_formatter(&path, |_| false) {
                    Some(command) => {
                        log::info(&format!(
                            "formatter (wasm): {} claims {}; spawn is native-only",
                            command.program, path
                        ));
                    }
                    None => {}
                }
                none
            }
        }

        export_formatter_hook!(FormatterHook);
    }

    mod wasm_command {
        wit_bindgen::generate!({
                path: "../../wit",
                world: "command",
                export_macro_name: "export_formatter_command",
                with: {
                    "lca:host/ui-dialogs@0.7.0": generate,
                    // Gh #354: the command world gained the turn feed plus the `completion`
                    // and `fs` imports it never had; every world's `generate!` must map
                    // exactly the imports it declares.
                    "lca:host/session-turns@0.7.0": generate,
                    "lca:host/types@0.7.0": generate,
                    "lca:host/completion@0.7.0": generate,
                    "lca:host/fs@0.7.0": generate,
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

        pub struct FormatterCommand;

        impl SpecGuest for FormatterCommand {
            fn get_spec() -> Spec {
                // One spec serves the verbs: the host routes the
                // full `/formatter ...` line as the argument.
                Spec {
                    name: "formatter".to_string(),
                    hint: "on|off|run [path]".to_string(),
                    completion: wit_completion(lca_protocol::Completion::None),
                    extras: Vec::new(),
                }
            }
        }

        impl InvokeGuest for FormatterCommand {
            fn run(argument: String) -> Vec<Effect> {
                let word = argument.split_whitespace().next().unwrap_or("");
                let effect = match word {
                    "on" => {
                        let _ = lca::host::state::write(super::ENABLED_KEY, b"1");
                        Effect::ShowWidget(
                            "formatter: on (wasm decisions only; spawning stays native)"
                                .to_string(),
                        )
                    }
                    "off" => {
                        let _ = lca::host::state::write(super::ENABLED_KEY, b"0");
                        Effect::ShowWidget("formatter: off".to_string())
                    }
                    _ => Effect::ShowWidget(
                        "formatter (wasm): run needs the native half".to_string(),
                    ),
                };
                vec![effect]
            }
        }

        export_formatter_command!(FormatterCommand);
    }
}
