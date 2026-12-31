//! The process and pty capabilities: spawn, wait, kill (gh #629 §2).
//!
//! Split from `mod.rs` at the gate-11 ceiling, by subject: this file is "a child
//! process or terminal session and its handle's lifetime"; `process_io.rs` is the
//! pipes; `mod.rs` is the table, the grants and the engine. An inherent `impl`
//! may be partitioned across files (gh #574), so every caller path is unchanged.
//!
//! The lifecycle rule lives with the code it governs: a wait **polls** and keeps
//! the entry, so a cancelled wait leaves a child that can still be killed or
//! waited on; a completed wait releases the handle and reaps (gh #318).

use super::*;

/// How often a wait re-checks the child. One non-blocking syscall per tick; well
/// under a human's notion of "immediate", and small enough that a cancelled wait
/// returns promptly (NFR-29's neighbourhood is 50 ms).
const WAIT_POLL: std::time::Duration = std::time::Duration::from_millis(10);

/// How long `pty_write` keeps trying when the terminal's buffer is full (gh #743).
const PTY_WRITE_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

/// Which kind of child a wait is polling.
#[derive(Clone, Copy, PartialEq, Eq)]
enum WaitTarget {
    Process,
    Pty,
}

impl WaitTarget {
    fn noun(self) -> &'static str {
        match self {
            WaitTarget::Process => "process",
            WaitTarget::Pty => "pty",
        }
    }
}

/// What one poll of the table found.
enum Polled {
    /// The entry is gone: a concurrent kill released it while this wait ran.
    Gone,
    /// The entry exists but is the other kind (cannot happen under the claim).
    WrongType,
    /// The child was polled; `Ok(None)` means still running.
    Ran(std::io::Result<Option<i32>>),
}

/// The exclusive-waiter claim, released on **every** exit path (gh #629 §2).
///
/// A guard rather than three assignments because the wait has more than one way
/// out (exit, error, cancellation, a released handle) and a forgotten reset would
/// leave the handle permanently "being waited on" - which is the same class of
/// wedged state this slice is removing.
struct WaitClaim<'a> {
    caps: &'a Capabilities,
    handle: u32,
}

impl Drop for WaitClaim<'_> {
    fn drop(&mut self) {
        let mut table = lock(&self.caps.handles);
        if let Some(entry) = table.entries.get_mut(&self.handle) {
            entry.set_waiting(false);
        }
    }
}

impl Capabilities {
    // ------------------------------------------------------------------
    // process
    // ------------------------------------------------------------------

    /// Spawn a program (argv, no shell) in a granted scope, through the
    /// same prompt and grant store the model's commands use.
    pub fn process_spawn(
        &self,
        program: &str,
        args: &[String],
        cwd_scope: &str,
    ) -> Result<u32, CapabilityError> {
        self.process_spawn_in(
            program,
            args,
            cwd_scope,
            None,
            &std::collections::BTreeMap::new(),
        )
    }

    /// [`Capabilities::process_spawn`] with a directory *path* inside a
    /// scope and extra environment variables.
    ///
    /// `cwd` is resolved through the named scope, so `..`, an absolute path,
    /// and a symlink are refused exactly as any other guest path is - a
    /// config file naming `"cwd": "../../etc"` cannot aim the child outside
    /// the workspace (gh #418 Phase C#C1). `None` means the scope's own root.
    /// `env` is overlaid on the inherited environment, never substituted for
    /// it.
    pub fn process_spawn_in(
        &self,
        program: &str,
        args: &[String],
        cwd_scope: &str,
        cwd: Option<&str>,
        env: &std::collections::BTreeMap<String, String>,
    ) -> Result<u32, CapabilityError> {
        if !self.grants.process {
            return Err(self.undeclared("process"));
        }
        // Gh #645: a manifest may name the programs it runs. The list is the
        // install consent's claim, so the spawn is where it is enforced - a
        // grant that names a command and then runs another is exactly the
        // silent widening this field exists to stop. Empty = not narrowed
        // (every pre-#645 manifest).
        if !self.grants.process_programs.is_empty()
            && !self
                .grants
                .process_programs
                .iter()
                .any(|allowed| allowed == program)
        {
            return Err(self.refused(
                "process",
                program,
                CapabilityError::Permission(format!(
                    "`{program}` is not one of this extension's declared process programs ({}); \
                     the manifest's capabilities.process.programs is the allowlist",
                    self.grants.process_programs.join(", ")
                )),
            ));
        }
        let dir = match cwd.filter(|cwd| !cwd.is_empty()) {
            Some(cwd) => self.resolve(cwd_scope, cwd, false),
            None => self.scope_dir(cwd_scope),
        }
        .inspect_err(|err| {
            self.record(
                "process",
                &format!("{program} (in {cwd_scope})"),
                &err.to_string(),
            );
        })?;
        let display = format!("{program} {}", args.join(" "));
        // Gh #687: the refusal comes before the question. Grant, allowlist and
        // scope checks above stay first so an ungranted call is still a denial;
        // a build with no operating system must never ask about a program that
        // cannot run, and the refusal is recorded like a declined request.
        if !crate::platform::has_os() {
            return Err(self.refused(
                "process",
                &display,
                CapabilityError::Permission(crate::platform::unsupported_text(program)),
            ));
        }
        let action = Action::Shell {
            command: display.clone(),
            cwd: dir.clone(),
        };
        let decision = {
            // Gh #627: **a prompt on the loop thread is refused, not waited on.**
            // The interface dispatches `render`/interaction/command calls on its
            // own thread; a modal opened from there waits for the loop that is
            // waiting for the guest. The `ui-dialogs` import has had this gate
            // since gh #124; the permission prompt reaches the same thread
            // through this call, so it passes the same predicate.
            if crate::dialogs::dialogs_forbidden() {
                return Err(self.refused(
                    "process",
                    &display,
                    CapabilityError::Permission(crate::dialogs::LOOP_THREAD_DENIAL.to_string()),
                ));
            }
            // Gh #630: the prompt's own lock keeps one modal on screen; the
            // grant store is taken and released by `authorize` itself, so a
            // human answer never blocks another thread's read of it.
            let mut prompt = lock(&self.prompt);
            authorize(
                &self.store,
                &self.project,
                &action,
                self.proposals.as_ref(),
                &mut *prompt,
                None,
            )
        };
        match decision {
            Ok(outcome) if outcome.allowed => {}
            Ok(_) => {
                return Err(self.refused(
                    "process",
                    &display,
                    CapabilityError::Permission(format!("the user declined {display}")),
                ));
            }
            Err(err) => {
                return Err(self.refused(
                    "process",
                    &display,
                    CapabilityError::Io(err.to_string()),
                ));
            }
        }
        let child =
            crate::process::spawn_direct_with_env(program, args, &dir, env).map_err(|err| {
                let err = CapabilityError::from(err);
                self.record("process", &display, &err.to_string());
                err
            })?;
        let mut table = lock(&self.handles);
        let id = match table.allocate() {
            Ok(id) => id,
            Err(err) => {
                drop(table);
                self.record("process", &display, &err.to_string());
                return Err(err);
            }
        };
        table.entries.insert(
            id,
            HandleEntry::Process {
                child,
                stdout: None,
                stderr: None,
                stdin: None,
                waiting: false,
                owner: 0,
            },
        );
        Ok(id)
    }

    /// Wait for the child; returns its exit code and releases the handle.
    ///
    /// **The child stays in the table while the wait runs** (gh #629 §2). It used
    /// to be removed first and then waited on with a blocking `wait()`: a wait
    /// that was cancelled therefore left a live process with no handle, so
    /// `process_kill` answered `NotFound` for a child nobody could stop, and a
    /// `Ctrl+C` during a long child waited the child out because nothing polled
    /// the cancel flag. The poll below is non-blocking (`try_wait`), so the table
    /// lock is never held across the wait - the same rule gh #569 set for the
    /// pipes.
    ///
    /// A completed wait still **releases the handle** (gh #318): the entry is
    /// removed the moment the exit is known, which is what keeps a long session
    /// from growing the table. A cancelled wait leaves it, so `kill` and a second
    /// `wait` both still work.
    ///
    /// A wrong-type handle is refused *without* being touched - asking the
    /// process API about a PTY must not destroy the PTY.
    pub fn process_wait(&self, handle: u32) -> Result<i32, CapabilityError> {
        self.await_child_exit(handle, WaitTarget::Process)
    }

    /// The one wait implementation, shared by `process_wait` and `pty_wait`.
    ///
    /// The cancel that ends a wait is the one that lands **while it waits** (gh
    /// #627), so the generation is read before the first poll: a turn the user
    /// already stopped does not fail a wait that starts afterwards, and a cancel
    /// during the wait returns within one poll interval.
    fn await_child_exit(&self, handle: u32, target: WaitTarget) -> Result<i32, CapabilityError> {
        let seen = self.cancel_generation();
        // Claim the wait: the entry must exist, be this type, and have no other
        // waiter. The claim is released by `WaitClaim` on every exit path,
        // including an early `?` - the shape `ResponseCheckout` uses.
        {
            let mut table = lock(&self.handles);
            let entry = table
                .entries
                .get_mut(&handle)
                .ok_or_else(|| CapabilityError::NotFound(format!("unknown handle {handle}")))?;
            let right_type = matches!(
                target,
                WaitTarget::Process if matches!(entry, HandleEntry::Process { .. })
            ) || matches!(
                target,
                WaitTarget::Pty if matches!(entry, HandleEntry::Pty { .. })
            );
            if !right_type {
                return Err(CapabilityError::Invalid(format!(
                    "handle {handle} is not a {}",
                    target.noun()
                )));
            }
            if entry.waiting() {
                return Err(CapabilityError::Invalid(format!(
                    "handle {handle} is already being waited on"
                )));
            }
            entry.set_waiting(true);
        }
        let _claim = WaitClaim { caps: self, handle };

        loop {
            let polled = {
                let mut table = lock(&self.handles);
                match table.entries.get_mut(&handle) {
                    None => Polled::Gone,
                    Some(HandleEntry::Process { child, .. }) if target == WaitTarget::Process => {
                        Polled::Ran(child.try_wait())
                    }
                    Some(HandleEntry::Pty { pty, .. }) if target == WaitTarget::Pty => {
                        Polled::Ran(pty.try_wait())
                    }
                    // The type cannot change under the claim; answer honestly rather
                    // than looping on an entry this wait will never read.
                    Some(_) => Polled::WrongType,
                }
            };
            match polled {
                Polled::Ran(Ok(Some(code))) => {
                    // The exit is known, so the handle's job is done (gh #318).
                    lock(&self.handles).entries.remove(&handle);
                    return Ok(code);
                }
                Polled::Ran(Ok(None)) => {}
                Polled::Ran(Err(err)) => {
                    // The child cannot be observed any more (a concurrent kill
                    // reaped it, or the OS lost it). Leaving an entry nobody can
                    // wait on would be the leak this slice removes.
                    lock(&self.handles).entries.remove(&handle);
                    return Err(CapabilityError::Io(format!(
                        "cannot wait for the {}: {err}",
                        target.noun()
                    )));
                }
                Polled::Gone => {
                    return Err(CapabilityError::Io(format!(
                        "the {} wait on handle {handle} ended: the handle was released while it waited",
                        target.noun()
                    )));
                }
                Polled::WrongType => {
                    return Err(CapabilityError::Invalid(format!(
                        "handle {handle} is not a {}",
                        target.noun()
                    )));
                }
            }
            if self.cancel_generation() != seen {
                return Err(CapabilityError::Io(format!(
                    "the {} wait on handle {handle} was cancelled; the child is still running, \
                     so `kill` or a second `wait` still works",
                    target.noun()
                )));
            }
            std::thread::sleep(WAIT_POLL);
        }
    }

    /// Kill the child's whole tree and release the handle.
    pub fn process_kill(&self, handle: u32) -> Result<(), CapabilityError> {
        let mut table = lock(&self.handles);
        match table.entries.remove(&handle) {
            Some(HandleEntry::Process { mut child, .. }) => {
                child.kill_tree();
                Ok(())
            }
            Some(_) => Err(CapabilityError::Invalid(format!(
                "handle {handle} is not a process"
            ))),
            None => Err(CapabilityError::NotFound(format!(
                "unknown handle {handle}"
            ))),
        }
    }

    /// Kill every process handle in the table (gh #736).
    ///
    /// Responses and terminals stay. The table lock is released before any
    /// kill, because `kill_tree` waits for each process to exit.
    pub fn kill_processes(&self) {
        let mut children = Vec::new();
        {
            let mut table = lock(&self.handles);
            let ids: Vec<u32> = table
                .entries
                .iter()
                .filter_map(|(id, entry)| {
                    matches!(entry, HandleEntry::Process { .. }).then_some(*id)
                })
                .collect();
            for id in ids {
                if let Some(HandleEntry::Process { child, .. }) = table.entries.remove(&id) {
                    children.push(child);
                }
            }
        }
        for mut child in children {
            child.kill_tree();
        }
    }

    // ------------------------------------------------------------------
    // pty
    // ------------------------------------------------------------------

    /// Spawn a program attached to a new pseudo-terminal (ADR-0016).
    pub fn pty_spawn(
        &self,
        program: &str,
        args: &[String],
        cwd_scope: &str,
        rows: u16,
        cols: u16,
    ) -> Result<u32, CapabilityError> {
        if !self.grants.pty {
            return Err(self.undeclared("pty"));
        }
        if rows == 0 || cols == 0 {
            return Err(CapabilityError::Invalid(
                "terminal dimensions must be non-zero".to_string(),
            ));
        }
        let dir = self.scope_dir(cwd_scope).inspect_err(|err| {
            self.record(
                "pty",
                &format!("{program} (in {cwd_scope})"),
                &err.to_string(),
            );
        })?;
        let display = format!("{program} {}", args.join(" "));
        // Gh #687: same order as `process_spawn_in` - dimensions and scope
        // first, then the build's refusal, before any prompt.
        if !crate::platform::has_os() {
            return Err(self.refused(
                "pty",
                &display,
                CapabilityError::Permission(crate::platform::unsupported_text(program)),
            ));
        }
        let action = Action::Shell {
            command: display.clone(),
            cwd: dir.clone(),
        };
        let decision = {
            // Gh #627: **a prompt on the loop thread is refused, not waited on.**
            // The interface dispatches `render`/interaction/command calls on its
            // own thread; a modal opened from there waits for the loop that is
            // waiting for the guest. The `ui-dialogs` import has had this gate
            // since gh #124; the permission prompt reaches the same thread
            // through this call, so it passes the same predicate.
            if crate::dialogs::dialogs_forbidden() {
                return Err(self.refused(
                    "pty",
                    &display,
                    CapabilityError::Permission(crate::dialogs::LOOP_THREAD_DENIAL.to_string()),
                ));
            }
            // Gh #630: the prompt's own lock keeps one modal on screen; the
            // grant store is taken and released by `authorize` itself, so a
            // human answer never blocks another thread's read of it.
            let mut prompt = lock(&self.prompt);
            authorize(
                &self.store,
                &self.project,
                &action,
                self.proposals.as_ref(),
                &mut *prompt,
                None,
            )
        };
        match decision {
            Ok(outcome) if outcome.allowed => {}
            Ok(_) => {
                return Err(self.refused(
                    "pty",
                    &display,
                    CapabilityError::Permission(format!("the user declined {display}")),
                ));
            }
            Err(err) => {
                return Err(self.refused("pty", &display, CapabilityError::Io(err.to_string())));
            }
        }
        let child =
            crate::pty::PtyChild::spawn(program, args, &dir, rows, cols, &[]).map_err(|err| {
                let err = CapabilityError::from(err);
                self.record("pty", &display, &err.to_string());
                err
            })?;
        let mut table = lock(&self.handles);
        let id = match table.allocate() {
            Ok(id) => id,
            Err(err) => {
                drop(table);
                self.record("pty", &display, &err.to_string());
                return Err(err);
            }
        };
        table.entries.insert(
            id,
            HandleEntry::Pty {
                pty: child,
                waiting: false,
                owner: 0,
            },
        );
        Ok(id)
    }

    /// Read up to `max` terminal bytes; `None` when the session ended.
    ///
    /// Gh #606: when a `None` rests on the drain window rather than on the kernel
    /// naming the end, the conclusion is logged (`lca.host.log`, `pty.drain`) so a
    /// sixth macOS firing of the conformance row names the attempt and byte counts
    /// instead of repeating its empty payload. **The answer itself is unchanged**: the
    /// ABI return is `option<list<u8>>`.
    pub fn pty_read(&self, handle: u32, max: usize) -> Result<Option<Vec<u8>>, CapabilityError> {
        let mut table = lock(&self.handles);
        let entry = table
            .entries
            .get_mut(&handle)
            .ok_or_else(|| CapabilityError::NotFound(format!("unknown handle {handle}")))?;
        let HandleEntry::Pty { pty, .. } = entry else {
            return Err(CapabilityError::Invalid(format!(
                "handle {handle} is not a pty"
            )));
        };
        let answer = pty.read(max)?;
        #[cfg(unix)]
        if answer.is_none()
            && let Some(diagnostic) = pty.drain_diagnostic()
        {
            lca_debug::core::event(
                "pty.drain",
                &format!("pty_read handle={handle} {}", diagnostic.describe()),
            );
            // Kept on a per-engine cell so a test row (and, in a real session,
            // `lca.host.log`) can quote it: `pty.read`'s answer carries bytes only.
            *lock(&self.last_drain) = Some(diagnostic);
        }
        Ok(answer)
    }

    /// The last `pty.read` drain conclusion, for the host's log and for rows (gh #606).
    ///
    /// `None` until an `None`-answer rested on a drain window. One slot, not a per-handle
    /// map: the diagnostic exists to explain a firing, and a session opening two ptys
    /// still reports one shape at a time.
    pub fn last_drain(&self) -> Option<crate::pty::DrainDiagnostic> {
        *lock(&self.last_drain)
    }

    /// Forward keystrokes to the program; returns how many bytes the terminal
    /// accepted, after at most one second (gh #743).
    pub fn pty_write(&self, handle: u32, bytes: &[u8]) -> Result<u64, CapabilityError> {
        if bytes.is_empty() {
            return Ok(0);
        }
        let started = std::time::Instant::now();
        let seen = self.cancel_generation();
        loop {
            let sent = {
                let mut table = lock(&self.handles);
                let entry = table
                    .entries
                    .get_mut(&handle)
                    .ok_or_else(|| CapabilityError::NotFound(format!("unknown handle {handle}")))?;
                let HandleEntry::Pty { pty, .. } = entry else {
                    return Err(CapabilityError::Invalid(format!(
                        "handle {handle} is not a pty"
                    )));
                };
                pty.write(bytes)?
            };
            if sent > 0 {
                return Ok(sent);
            }
            if started.elapsed() >= PTY_WRITE_WAIT || self.cancel_generation() != seen {
                return Ok(0);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// Resize the terminal.
    pub fn pty_resize(&self, handle: u32, rows: u16, cols: u16) -> Result<(), CapabilityError> {
        let mut table = lock(&self.handles);
        let entry = table
            .entries
            .get_mut(&handle)
            .ok_or_else(|| CapabilityError::NotFound(format!("unknown handle {handle}")))?;
        let HandleEntry::Pty { pty, .. } = entry else {
            return Err(CapabilityError::Invalid(format!(
                "handle {handle} is not a pty"
            )));
        };
        Ok(pty.resize(rows, cols)?)
    }

    /// Wait for the program; returns its exit code and releases the handle.
    ///
    /// The same rule as [`Capabilities::process_wait`] (gh #629 §2): the session
    /// stays in the table while the wait polls, so a cancelled wait leaves it
    /// killable, and a completed wait still releases it and its master fd (gh
    /// #318). A wrong-type handle is refused without being consumed.
    pub fn pty_wait(&self, handle: u32) -> Result<i32, CapabilityError> {
        self.await_child_exit(handle, WaitTarget::Pty)
    }

    /// End the session and release the handle.
    pub fn pty_kill(&self, handle: u32) -> Result<(), CapabilityError> {
        let mut table = lock(&self.handles);
        match table.entries.remove(&handle) {
            Some(HandleEntry::Pty { mut pty, .. }) => {
                pty.kill();
                Ok(())
            }
            Some(_) => Err(CapabilityError::Invalid(format!(
                "handle {handle} is not a pty"
            ))),
            None => Err(CapabilityError::NotFound(format!(
                "unknown handle {handle}"
            ))),
        }
    }
}
