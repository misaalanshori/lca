//! Pseudo-terminal allocation for the `pty` capability (ADR-0016).
//!
//! The PTY itself is allocated host-side behind the import; the extension
//! only ever sees bytes through `read`/`write` and a `resize` control. A
//! program spawned under a pty sees a real terminal with rows, columns,
//! and raw mode available (capability catalog).
//!
//! # Unsafe-code exemption
//!
//! POSIX ptmx ioctls and Windows ConPTY are not reachable through `std`;
//! the `unsafe_ioctl` and `windows_conpty` modules below are this crate's
//! documented exemption, and every `unsafe` block carries a `SAFETY` note.

#![deny(unsafe_code)]

use std::path::Path;

/// A live pseudo-terminal session with its spawned program.
pub struct PtyChild {
    inner: Inner,
}

impl Drop for PtyChild {
    fn drop(&mut self) {
        // Nothing survives the handle: the session dies with it.
        self.kill();
    }
}

/// How far the post-exit drain got when `pty.read` answered "the session ended"
/// (gh #606).
///
/// **A diagnostic, not an answer.** `pty.read`'s ABI return is `option<list<u8>>` and
/// does not change: a guest that loops until `None` must keep seeing exactly that.
/// These fields exist so a *sixth* macOS firing of
/// `pty_spawn_delivers_terminal_output` names how far the window got, instead of
/// repeating `exit 0` with an empty payload five times - the row's own failure message
/// carries them, and `lca.host.log` gets the same line at debug level.
///
/// The two facts the drain window cannot distinguish are (a) a tail in flight and (b)
/// a master that is drained yet stays readable (macOS answers zero bytes forever).
/// `slave_closed` is the fact that *does* distinguish them where the kernel offers it:
/// Linux reports `POLLHUP` on a drained master, macOS never does.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DrainDiagnostic {
    /// Attempts this **session** has spent in the drain phase, across every `read`
    /// (not per call: a session that has answered `None` must not pay the window
    /// again on the next call - gh #477's property, held at the session's scale).
    pub attempts: u32,
    /// Terminal bytes this session has delivered in total.
    pub bytes: u64,
    /// Whether the read path observed the slave side close (`POLLHUP`, or `EIO` on
    /// Linux). `false` on a platform where a drained master does not say so.
    pub slave_closed: bool,
    /// Whether the window's ceiling was reached without the kernel naming an end -
    /// i.e. the answer rests on elapsed time alone, which is the platform macOS.
    pub exhausted: bool,
    /// How many times this session **concluded** a drain phase. `1` is the gh #477
    /// property: a caller polling a finished session must not pay the window again. This
    /// field exists because `attempts` cannot see a per-call reset on a platform that
    /// concludes at its first attempt (measured: Linux concludes at attempt 1, so a
    /// counter reset every call leaves `attempts == 1` and looks healthy).
    pub windows: u32,
}

impl DrainDiagnostic {
    /// One line for the log and for a row's failure message.
    ///
    /// Worded so a reader can tell the two worlds apart without knowing this code.
    /// Since gh #535's 2026-12-05 firings, both can be true: the kernel names the end
    /// and the tail still fails to arrive, and the message says that in words rather
    /// than leaving a reader to infer it from a pair of booleans.
    pub fn describe(&self) -> String {
        let how = if self.exhausted && self.slave_closed {
            "drain window exhausted (the kernel had named the end, and the tail still \
             did not arrive)"
        } else if self.slave_closed {
            "slave closed (the kernel named the end)"
        } else if self.exhausted {
            "drain window exhausted (no end from the kernel; elapsed time alone)"
        } else {
            "no end recorded yet"
        };
        format!(
            "attempts={} windows={} bytes={} slave_closed={} exhausted={} - {how}",
            self.attempts, self.windows, self.bytes, self.slave_closed, self.exhausted
        )
    }
}

#[cfg(unix)]
struct Inner {
    /// Master side: read output, write keystrokes, resize.
    master: std::fs::File,
    child: std::process::Child,
    /// The child's process group, for a whole-tree kill.
    pgid: u32,
    /// Bytes delivered to callers this session (gh #606's diagnostic).
    bytes_read: u64,
    /// Drain attempts spent this **session**, and whether the ceiling was reached.
    /// Session-scoped so a caller that keeps reading a finished session does not pay
    /// the window once per call.
    drain_attempts: u32,
    drain_exhausted: bool,
    /// The slave was observed closed (`POLLHUP`/`EIO`): a conclusive end on this
    /// platform, unlike a macOS master that stays readable after it is drained.
    slave_closed: bool,
    /// The last drain conclusion, for [`PtyChild::drain_diagnostic`].
    last_drain: Option<DrainDiagnostic>,
    /// A drain has concluded: the session's end is a **fact** now, so a later call
    /// answers `None` without re-entering the window (gh #606's `a_drained_master_…
    /// row` measured the counter climbing one attempt per call without this).
    drain_concluded: bool,
    /// Drain windows this session has concluded (`DrainDiagnostic::windows`).
    drain_windows: u32,
    /// The death-of-this-process floor (gh #617): a command started here must not
    /// outlive an LCA that was killed without unwinding. Disarmed by `kill`, so the
    /// helper is reaped with the session rather than with the handle.
    watch: Option<crate::process::DeathWatch>,
}

#[cfg(windows)]
struct Inner {
    /// Host end of the console input (keystrokes in).
    input: std::fs::File,
    /// Host end of the console output (terminal bytes out).
    output: std::fs::File,
    console: windows_conpty::Console,
    child: windows_conpty::ProcessHandle,
    /// Whole-tree kill, same identity the Job Object path uses. Unconditional: a
    /// session without one has no floor under a killed LCA (gh #617).
    job: crate::ops::windows_job::Job,
}

impl PtyChild {
    /// Spawn `program` with `args` in `cwd` attached to a new
    /// pseudo-terminal sized `rows` x `cols`. `envs` mirrors
    /// [`std::process::Command::envs`]: each entry is added to (or replaces a
    /// key in) the inherited environment.
    pub fn spawn(
        program: &str,
        args: &[String],
        cwd: &Path,
        rows: u16,
        cols: u16,
        envs: &[(&str, &str)],
    ) -> std::io::Result<PtyChild> {
        if !cwd.is_dir() {
            return Err(std::io::Error::other(format!(
                "working directory does not exist: {}",
                cwd.display()
            )));
        }
        spawn_impl(program, args, cwd, rows, cols, envs).map(|inner| PtyChild { inner })
    }

    /// Read up to `max` terminal bytes; `None` means the session ended.
    pub fn read(&mut self, max: usize) -> std::io::Result<Option<Vec<u8>>> {
        read_impl(&mut self.inner, max)
    }

    /// How far the session's post-exit drain got, as of the last `read` (gh #606).
    ///
    /// `None` until a drain phase has concluded. **Not part of `pty.read`'s answer** -
    /// the guest still sees `option<list<u8>>` - so this is for the host's log and for a
    /// row's failure message, which is where the five macOS firings needed it and had
    /// nothing.
    #[cfg(unix)]
    pub fn drain_diagnostic(&self) -> Option<DrainDiagnostic> {
        self.inner.last_drain
    }

    /// Forward keystrokes (or other input) to the program.
    pub fn write(&mut self, bytes: &[u8]) -> std::io::Result<u64> {
        write_impl(&mut self.inner, bytes)
    }

    /// Resize the terminal; the program receives SIGWINCH (or the Windows
    /// buffer-resize equivalent).
    pub fn resize(&mut self, rows: u16, cols: u16) -> std::io::Result<()> {
        resize_impl(&mut self.inner, rows, cols)
    }

    /// Wait for the program to exit; returns its exit code.
    pub fn wait(&mut self) -> std::io::Result<i32> {
        wait_impl(&mut self.inner)
    }

    /// Poll for exit without blocking: `Ok(None)` means still running.
    ///
    /// The capability layer's cancellable wait polls this (gh #629 §2), which is
    /// what lets a cancelled `pty_wait` return without taking the session out of
    /// the handle table. `wait()` is unchanged for every other caller.
    pub fn try_wait(&mut self) -> std::io::Result<Option<i32>> {
        try_wait_impl(&mut self.inner)
    }

    /// Kill everything attached to the session and release it.
    pub fn kill(&mut self) {
        kill_impl(&mut self.inner);
    }
}

// ---------------------------------------------------------------------------
// POSIX: /dev/ptmx + ioctls
// ---------------------------------------------------------------------------

#[cfg(unix)]
#[allow(unsafe_code)] // documented crate exemption: POSIX pty allocation
mod unsafe_ptmx {
    //! The POSIX pty surface std does not expose. The `posix_openpt`/
    //! `grantpt`/`unlockpt`/`ptsname` family is portable across every unix
    //! target we ship (libc defines it in `unix/mod.rs`), unlike the
    //! ptmx-specific ioctl constants, which differ per platform and do not
    //! exist in libc for macOS.

    use std::os::unix::io::{FromRawFd, RawFd};

    /// Open a master/slave pty pair's master side, unlocked and ready.
    pub(super) fn open_master() -> std::io::Result<std::fs::File> {
        // SAFETY: posix_openpt returns a fresh descriptor or -1; O_NOCTTY
        // keeps the slave from becoming a controlling terminal.
        let fd = unsafe { libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: `fd` is open and owned by us.
        if unsafe { libc::grantpt(fd) } != 0 {
            let err = std::io::Error::last_os_error();
            // SAFETY: closing our own descriptor on the error path.
            unsafe { libc::close(fd) };
            return Err(err);
        }
        // SAFETY: `fd` is the slave descriptor `openpty` just returned and
        // `unlockpt` takes only that integer, borrowing nothing else; on failure the
        // next block closes it, so the handle is not leaked.
        if unsafe { libc::unlockpt(fd) } != 0 {
            let err = std::io::Error::last_os_error();
            // SAFETY: closing our own descriptor on the error path.
            unsafe { libc::close(fd) };
            return Err(err);
        }
        // SAFETY: `fd` transfers to the File, which closes it on drop.
        Ok(unsafe { std::fs::File::from_raw_fd(fd) })
    }

    /// The slave path for an open master (copied out immediately: the
    /// libc buffer is overwritten by the next call).
    pub(super) fn slave_path(fd: RawFd) -> std::io::Result<std::path::PathBuf> {
        use std::ffi::CStr;
        // SAFETY: ptsname writes into a libc-owned buffer for this fd.
        let ptr = unsafe { libc::ptsname(fd) };
        if ptr.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: NUL-terminated string from the C library.
        let name = unsafe { CStr::from_ptr(ptr) };
        Ok(std::path::PathBuf::from(
            name.to_string_lossy().into_owned(),
        ))
    }

    /// Set the window size on the master; the kernel signals the group.
    pub(super) fn set_winsize(fd: RawFd, rows: u16, cols: u16) -> std::io::Result<()> {
        let size = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: `fd` is open and `size` outlives the call.
        let rc = unsafe { libc::ioctl(fd, libc::TIOCSWINSZ, &size) };
        if rc < 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    /// The raw descriptor of an open file.
    /// Put the master into nonblocking mode: a live panel polls it
    /// between keystrokes, and "no data yet" has to be an empty read
    /// rather than a frozen frame (`read_impl` maps `WouldBlock`).
    pub(super) fn set_nonblocking(file: &std::fs::File) -> std::io::Result<()> {
        // SAFETY: our own open descriptor; F_GETFL/F_SETFL with
        // libc::O_NONBLOCK is the portable POSIX spelling (the constant
        // differs between Linux and macOS, which is why libc decides it
        // and not a literal here).
        unsafe {
            let flags = libc::fcntl(raw_fd(file), libc::F_GETFL);
            if flags < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::fcntl(raw_fd(file), libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        Ok(())
    }

    pub(super) fn raw_fd(file: &std::fs::File) -> RawFd {
        use std::os::unix::io::AsRawFd;
        file.as_raw_fd()
    }

    /// Wait up to `timeout_ms` for the master to have **data** to read.
    ///
    /// `true` means bytes are available now; `false` means the window closed
    /// without any. Only `POLLIN` counts: `POLLHUP`/`POLLERR` mean the other
    /// end is gone, which is the session's *end* and not data, and treating it
    /// as data makes a drained pty look permanently readable - the loop then
    /// spins against its own EOF instead of terminating.
    ///
    /// Interrupts are reported as "no data": a signal is not the session's
    /// state, and the caller's next read still sees whatever is really there.
    /// Like [`Self::wait_readable`], but also reports whether the kernel named the
    /// **end** (`POLLHUP`), which is the fact gh #606 needs: `POLLIN` alone cannot
    /// distinguish a late tail from a drained-but-readable master, while `POLLHUP`
    /// says the slave side is gone and no further bytes can arrive.
    ///
    /// `(readable, hung_up)`. Everywhere the old helper was used the answer it needs
    /// is the first element, so the two stay one syscall rather than two.
    pub(super) fn poll_state(
        file: &std::fs::File,
        timeout_ms: i32,
    ) -> std::io::Result<(bool, bool)> {
        let mut pfd = libc::pollfd {
            fd: raw_fd(file),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid pollfd, alive for the duration of the call.
        let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        if rc < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                return Ok((false, false));
            }
            return Err(err);
        }
        let readable = rc > 0 && (pfd.revents & libc::POLLIN) != 0;
        // `POLLHUP` and `POLLERR` both mean the other end is gone on a pty master.
        let hung_up = rc > 0 && (pfd.revents & (libc::POLLHUP | libc::POLLERR)) != 0;
        Ok((readable, hung_up))
    }

    pub(super) fn wait_readable(file: &std::fs::File, timeout_ms: i32) -> std::io::Result<bool> {
        let mut pfd = libc::pollfd {
            fd: raw_fd(file),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid pollfd, alive for the duration of the call.
        let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        if rc < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                return Ok(false);
            }
            return Err(err);
        }
        Ok(rc > 0 && (pfd.revents & libc::POLLIN) != 0)
    }
}

#[cfg(unix)]
fn spawn_impl(
    program: &str,
    args: &[String],
    cwd: &Path,
    rows: u16,
    cols: u16,
    envs: &[(&str, &str)],
) -> std::io::Result<Inner> {
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::process::CommandExt;

    let master = unsafe_ptmx::open_master()?;
    let fd = unsafe_ptmx::raw_fd(&master);
    let slave_path = unsafe_ptmx::slave_path(fd)?;
    let slave = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOCTTY)
        .open(&slave_path)?;
    // Size the pair once the slave exists: every reference implementation
    // sizes an attached pair, and a master with no open slave is the one
    // shape macOS may refuse with ENOTTY (#88). Harmless everywhere else.
    unsafe_ptmx::set_winsize(fd, rows, cols)?;

    let cwd = crate::process::without_verbatim(cwd);
    let mut cmd = std::process::Command::new(program);
    cmd.args(args)
        .current_dir(&cwd)
        .envs(envs.iter().copied())
        .stdin(std::process::Stdio::from(slave.try_clone()?))
        .stdout(std::process::Stdio::from(slave.try_clone()?))
        .stderr(std::process::Stdio::from(slave));
    // Own process group so the whole session dies together.
    cmd.process_group(0);
    let child = cmd.spawn()?;
    let pgid = child.id();
    // The parent's slave copies moved into the child's stdio; holding one
    // open would stop the master from ever reporting EOF (platform notes
    // class of bug: inherited handles keep pipes alive).
    // A live panel polls the master between keystrokes: nonblocking
    // makes "no data yet" an empty read instead of a frozen frame
    // (read_impl maps WouldBlock to an empty chunk; EOF stays EIO).
    unsafe_ptmx::set_nonblocking(&master)?;
    // Armed before the session is handed back, so the only window is the spawn
    // itself (`DeathWatch`'s doc names it).
    let watch = crate::process::DeathWatch::arm(pgid).inspect_err(|_| {
        crate::process::kill_process_group(pgid);
    })?;
    Ok(Inner {
        master,
        child,
        pgid,
        bytes_read: 0,
        drain_attempts: 0,
        drain_exhausted: false,
        slave_closed: false,
        last_drain: None,
        drain_concluded: false,
        drain_windows: 0,
        watch: Some(watch),
    })
}

/// How long one `read` waits for output before answering "nothing yet".
///
/// This is a readiness window, not a delay: the call returns the moment the
/// master is readable (or the session ends), and only spends the full window
/// when the program is genuinely silent. Sized at roughly one frame so a
/// frame-driven caller (the `ui` panel) still gets its answer promptly while a
/// caller looping until `None` (the conformance probe) makes a handful of
/// calls instead of hundreds of thousands.
#[cfg(unix)]
const READY_WAIT: std::time::Duration = std::time::Duration::from_millis(8);

/// How long each attempt in the post-exit drain phase waits for a late tail
/// (gh #477, gh #535).
///
/// A pty's master reports its end on terms of its own: the child exiting does
/// not mean the bytes it wrote have been drained, and the platform that keeps
/// failing (`exit 0 ` with an empty result) reported the end before the tail
/// was readable. gh #477 spent a single 4 ms window on that; **macOS CI then
/// lost the whole of `echo pty-ok` twice in a fortnight**, at 3.5-4.7 s into a
/// run whose typed id starts with `candidate-share`, so 4 ms was a guess rather
/// than a measurement.
///
/// The attempt count and the step are separate because the platforms differ in
/// what they can tell us: on Linux an EOF is conclusive (`poll` reports
/// `POLLHUP`, never `POLLIN`, so no step is ever spent and the loop exits at
/// once), while on macOS a **drained** master polls readable forever and
/// answers a read with zero bytes - so the only way to give a late tail real
/// time there is to sleep, and the only way to keep that from becoming gh
/// #477's 614,104-calls-per-second spin is to make the sleep unconditional in
/// the branch that would otherwise spin.
#[cfg(unix)]
const DRAIN_STEP: std::time::Duration = std::time::Duration::from_millis(5);

/// How many post-exit drain attempts may spend a [`DRAIN_STEP`] each.
///
/// 20 x 5 ms = a **100 ms ceiling**, reached only on a platform whose drained
/// master still claims readability. The phase runs once per session, at the end,
/// so this is a shutdown cost and never a steady-state one.
#[cfg(unix)]
const DRAIN_ATTEMPTS: u32 = 20;

/// Has the child exited? `try_wait` caches the status, so the `wait` that
/// every caller runs afterwards still reports the real exit code.
#[cfg(unix)]
fn child_exited(inner: &mut Inner) -> std::io::Result<bool> {
    Ok(inner.child.try_wait()?.is_some())
}

#[cfg(unix)]
fn read_impl(inner: &mut Inner, max: usize) -> std::io::Result<Option<Vec<u8>>> {
    let deadline = std::time::Instant::now() + READY_WAIT;
    loop {
        // Read first: output may already be buffered, and a read that returns
        // data costs nothing. Only an *empty* answer has to wait.
        let end_of_stream = match crate::process::read_up_to(&mut inner.master, max) {
            Ok(Some(bytes)) if !bytes.is_empty() => {
                inner.bytes_read += bytes.len() as u64;
                if let Some(last) = inner.last_drain.as_mut() {
                    last.bytes = inner.bytes_read;
                }
                return Ok(Some(bytes));
            }
            // Unreachable today (`read_up_to` maps a zero-byte read to `None`),
            // but the arm is what keeps this match honest if that ever changes.
            Ok(Some(_)) => false,
            // `read_up_to` reports a zero-byte read as `None`, and Linux reports
            // EIO once every slave side is gone. Both mean the master saw its
            // end - which on a pty can arrive before the tail is readable, the
            // "exit 0, no output" shape gh #477 was filed for.
            Ok(None) => true,
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => false,
            // EIO is the kernel naming the end: on Linux/macOS every slave side
            // is gone (gh #606's `slave_closed` - the fact `POLLIN` cannot give).
            Err(err) if err.raw_os_error() == Some(5) => {
                inner.slave_closed = true;
                true
            }
            Err(err) => return Err(err),
        };
        if end_of_stream {
            // A concluded drain is sticky: the session's end is a fact from here on, and
            // re-entering the window on every later call would make a caller that polls a
            // finished session pay an attempt per call (measured, and the reason this
            // branch exists).
            if inner.drain_concluded {
                return Ok(None);
            }
            // Not the end while the child is still alive: it may write again.
            //
            // Gh #612: **unless the kernel has already named the end.** `EIO` on the
            // master means every slave descriptor is gone, so no process can write
            // another byte - and waiting for `try_wait` to notice a child that has
            // not been reaped yet is what made this answer "nothing yet" thousands of
            // times: the poll below reports `POLLHUP` with no `POLLIN`, the read
            // returned `EIO`, and each call cost ~4 µs - measured **2,508 calls/s**
            // (the gh #477 row's own bound) on a loaded box, 203 such polls in one
            // 500 ms window. The drain window below is the right place to spend that
            // time: it is bounded, it gives a late tail its 100 ms, and the kernel's
            // answer ends it on the first attempt where nothing can still arrive.
            if !child_exited(inner)? && !inner.slave_closed {
                // fall through to the wait below and look again
            } else if inner.drain_attempts >= DRAIN_ATTEMPTS {
                // Child gone, drain phase spent: the buffer is genuinely empty -
                // after **waiting** for it, which is what "spent" means now that a
                // named end no longer ends the window early (gh #535, 2026-12-05).
                inner.drain_exhausted = true;
                inner.drain_concluded = true;
                inner.drain_windows += 1;
                // Snapshot **after** the counters move: the diagnostic is what a firing
                // reads, so a window that concluded must already be counted in it.
                inner.last_drain = Some(drain_diagnostic(inner));
                lca_debug::core::event("pty.drain", &drain_diagnostic(inner).describe());
                return Ok(None);
            } else {
                // Child gone and an end seen - a late tail may still be in
                // flight. **Spend a real window on it, and spend it only where
                // that window is the only signal there is** (gh #535):
                //
                // - Linux makes an EOF conclusive: `poll` reports `POLLHUP` and
                //   never `POLLIN`, so the probe below answers `false`, this
                //   breaks out at once, and the loop costs microseconds.
                // - macOS leaves a *drained* master permanently readable and
                //   answers a read with zero bytes, so there `POLLIN` is still
                //   set and the sleep is the only source of elapsed time. The
                //   sleep is therefore unconditional in this branch - the exact
                //   opposite of gh #477's spin, which had no wait at all.
                //
                // Gh #606: the probe also reports `POLLHUP`, and `slave_closed`
                // records that the kernel named the end. It does **not** end the
                // window: gh #535's 2026-12-05 firings showed the kernel naming the
                // end *before* the tail is readable on macOS (see below), so HUP is
                // a fact about what can still be *written*, not about what has
                // already been read.
                inner.drain_attempts += 1;
                let (readable, hung_up) = unsafe_ptmx::poll_state(&inner.master, 0)?;
                if hung_up {
                    inner.slave_closed = true;
                }
                // Gh #535's measurement, at the failing state (2026-12-05, four
                // consecutive macOS firings on one head): the first said
                // `attempts=1 windows=1 bytes=0 slave_closed=true exhausted=false`
                // - HUP concluded the drain immediately - and after HUP was given
                // one step the next said `attempts=2 ... bytes=0`. So the kernel
                // can report `POLLHUP` **well ahead of** the child's last write
                // being readable, and "HUP + zero bytes" is not the conclusive
                // answer this branch assumed: it is the answer taken before the
                // tail landed. (That also retires the gh #612 note below that HUP
                // should end the window on the first attempt: it was written from
                // the Linux shape, where the tail *is* readable at HUP.)
                //
                // So a named end spends the window exactly as a readable one does,
                // and the **ceiling** is what bounds the spend. The cost is one
                // window - 20 x 5 ms - once per session, at shutdown, on every
                // platform; `drain_concluded` makes every later call free, so no
                // frame pays it twice. Losing a session's last output to save
                // 100 ms at its end is the wrong trade, and it is the one this
                // branch made.
                let _ = readable;
                std::thread::sleep(DRAIN_STEP);
                continue;
            }
        }
        // Nothing to return yet. gh #477: wait for the master to have data
        // instead of answering `WouldBlock` with an empty chunk immediately -
        // that tight loop ran at a measured 614,104 calls/second and starved
        // the very writer it was waiting for.
        let remaining = deadline
            .saturating_duration_since(std::time::Instant::now())
            .as_millis();
        if remaining == 0 || !unsafe_ptmx::wait_readable(&inner.master, remaining as i32)? {
            // The window closed with the program still silent. "Nothing yet"
            // is an honest answer: the session is open (a confirmed end would
            // have returned above), and a caller with a frame to draw must not
            // be blocked for output that may never come.
            //
            // Gh #612: an *event that is not readability* (poll answering
            // `POLLHUP`/`POLLERR` while a read still has nothing) is not the same
            // answer as an expired window, and returning on it immediately is the
            // spin shape. It is reachable only when the end has been seen but the
            // child is not reaped - a case the drain branch above now takes - so
            // this is the belt: a call that started *after* an end was seen waits
            // one step rather than answering at syscall speed.
            if inner.slave_closed || remaining == 0 {
                return Ok(Some(Vec::new()));
            }
            std::thread::sleep(DRAIN_STEP);
            return Ok(Some(Vec::new()));
        }
    }
}

/// Snapshot the session's drain facts (gh #606).
#[cfg(unix)]
fn drain_diagnostic(inner: &Inner) -> DrainDiagnostic {
    DrainDiagnostic {
        attempts: inner.drain_attempts,
        bytes: inner.bytes_read,
        slave_closed: inner.slave_closed,
        exhausted: inner.drain_exhausted,
        windows: inner.drain_windows,
    }
}

#[cfg(unix)]
fn write_impl(inner: &mut Inner, bytes: &[u8]) -> std::io::Result<u64> {
    crate::process::write_all(&mut inner.master, bytes)
}

#[cfg(unix)]
fn resize_impl(inner: &mut Inner, rows: u16, cols: u16) -> std::io::Result<()> {
    use std::os::unix::io::AsRawFd;
    unsafe_ptmx::set_winsize(inner.master.as_raw_fd(), rows, cols)
}

#[cfg(unix)]
fn wait_impl(inner: &mut Inner) -> std::io::Result<i32> {
    let status = inner.child.wait()?;
    use std::os::unix::process::ExitStatusExt;
    Ok(status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(1)))
}

#[cfg(unix)]
fn try_wait_impl(inner: &mut Inner) -> std::io::Result<Option<i32>> {
    use std::os::unix::process::ExitStatusExt;
    Ok(inner.child.try_wait()?.map(|status| {
        status
            .code()
            .unwrap_or_else(|| 128 + status.signal().unwrap_or(1))
    }))
}

#[cfg(unix)]
fn kill_impl(inner: &mut Inner) {
    // The session is ending: disarm the death-of-this-process floor so its helper
    // does not outlive the session it watched (gh #617).
    drop(inner.watch.take());
    // Group kill first: the child may have forked (platform notes).
    crate::process::kill_process_group(inner.pgid);
    let _ = inner.child.kill();
    let _ = inner.child.wait();
}

// ---------------------------------------------------------------------------
// Windows: ConPTY
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[allow(unsafe_code)] // documented crate exemption: ConPTY handles
mod windows_conpty {
    use std::os::windows::io::FromRawHandle;
    use std::path::Path;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Console::{
        COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON, ResizePseudoConsole,
    };
    use windows_sys::Win32::System::Pipes::CreatePipe;
    use windows_sys::Win32::System::Threading::{
        CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList,
        EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE,
        InitializeProcThreadAttributeList, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
        PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW, TerminateProcess,
        UpdateProcThreadAttribute, WaitForSingleObject,
    };

    /// A pseudo-console. The host owns the input-write and output-read
    /// ends as `File`s; this owns only the console itself.
    pub struct Console {
        hpc: Option<HPCON>,
    }

    impl Console {
        /// Build the console plus the two host-side pipe ends
        /// (input-to-console write, console-output read).
        pub fn new(rows: u16, cols: u16) -> std::io::Result<(Console, HANDLE, HANDLE)> {
            let mut input_read: HANDLE = std::ptr::null_mut();
            let mut input_write: HANDLE = std::ptr::null_mut();
            let mut output_read: HANDLE = std::ptr::null_mut();
            let mut output_write: HANDLE = std::ptr::null_mut();
            // SAFETY: the four `&mut HANDLE` slots are stack locals initialised to
            // null just above; `CreatePipe` only writes them once it has succeeded, so
            // a failure leaves the nulls and the `last_os_error` branch reads none.
            unsafe {
                if CreatePipe(&mut input_read, &mut input_write, std::ptr::null(), 0) == 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if CreatePipe(&mut output_read, &mut output_write, std::ptr::null(), 0) == 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            let mut hpc: HPCON = 0;
            let size = COORD {
                X: cols as i16,
                Y: rows as i16,
            };
            // SAFETY: valid pipe handles and a writable HPCON slot; ConPTY
            // duplicates the handles it keeps.
            if unsafe { CreatePseudoConsole(size, input_read, output_write, 0, &mut hpc) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
            // SAFETY: both handles are the ones `CreatePipe` just returned and
            // `CreatePseudoConsole` duplicated a copy of, so closing this process's
            // originals is exactly right - the console keeps its own ends, and the
            // child sees EOF once that console closes.
            unsafe {
                CloseHandle(input_read);
                CloseHandle(output_write);
            }
            Ok((Console { hpc: Some(hpc) }, input_write, output_read))
        }

        /// Resize; the program receives the new buffer size.
        pub fn resize(&self, rows: u16, cols: u16) -> std::io::Result<()> {
            let Some(hpc) = self.hpc else { return Ok(()) };
            // SAFETY: `hpc` is the live `HPCON` this console owns until its `Drop`,
            // and `ResizePseudoConsole` takes the size **by value** as a `COORD`, so
            // there is no pointer into Rust memory for the callee to write through.
            if unsafe {
                ResizePseudoConsole(
                    hpc,
                    COORD {
                        X: cols as i16,
                        Y: rows as i16,
                    },
                )
            } != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        }

        /// End the session: closing the console releases the output pipe
        /// so readers see EOF, and conhost signals its clients.
        pub fn close(&mut self) {
            if let Some(hpc) = self.hpc.take() {
                // SAFETY: valid HPCON, closed exactly once (taken above).
                unsafe { ClosePseudoConsole(hpc) };
            }
        }
    }

    // SAFETY: a pseudo-console handle is an owned kernel object usable
    // from any thread; it is only touched through the ConPTY API and
    // closed exactly once in Drop. This keeps the capability engine
    // (and therefore the host store data) Send, which WasiView requires.
    unsafe impl Send for Console {}

    // Gh #571: the `unsafe impl Send` above is a promise about the *fields*, so a
    // field added later (an `Rc`, a `*mut c_void` with no owning rule) must fail
    // to compile rather than quietly break it. A `const` assertion runs at
    // compile time and adds no code.
    const _: fn() = || {
        fn assert_send<T: Send>() {}
        assert_send::<Console>();
        assert_send::<ProcessHandle>();
    };

    impl Drop for Console {
        fn drop(&mut self) {
            self.close();
        }
    }

    /// A spawned console-attached process.
    pub struct ProcessHandle {
        handle: HANDLE,
        pid: u32,
    }

    impl ProcessHandle {
        /// Whether the process has exited, without waiting on it: a
        /// zero-time Wait on the handle answers in microseconds.
        pub fn exited(&self) -> bool {
            // WAIT_OBJECT_0 is zero: the object is signaled.
            // SAFETY: the handle is open for this process's lifetime.
            let signaled = unsafe {
                windows_sys::Win32::System::Threading::WaitForSingleObject(self.handle, 0)
            };
            signaled == 0
        }

        /// The spawned process id, for Job Object attachment.
        pub fn pid(&self) -> Option<u32> {
            (self.pid != 0).then_some(self.pid)
        }

        /// Block until exit; returns the exit code.
        pub fn wait(&mut self) -> i32 {
            // SAFETY: `self.handle` is the process handle this `ProcessHandle` owns
            // and closes in `Drop`; `WaitForSingleObject` and `GetExitCodeProcess`
            // only read it, and `code` is a local `u32` they write.
            unsafe {
                WaitForSingleObject(self.handle, INFINITE);
                let mut code: u32 = 0;
                if GetExitCodeProcess(self.handle, &mut code) != 0 {
                    code as i32
                } else {
                    -1
                }
            }
        }

        /// Terminate the process.
        pub fn kill(&mut self) {
            // SAFETY: valid handle for a process we created.
            unsafe {
                TerminateProcess(self.handle, 1);
                WaitForSingleObject(self.handle, INFINITE);
            }
        }
    }

    // SAFETY: an owned process handle, terminated/waited only through the
    // Win32 process API from any thread; closed exactly once in Drop.
    unsafe impl Send for ProcessHandle {}

    impl Drop for ProcessHandle {
        fn drop(&mut self) {
            // SAFETY: the handle is ours; closed exactly once.
            unsafe { CloseHandle(self.handle) };
        }
    }

    /// A `CreateProcessW` Unicode environment block: the inherited variables
    /// with `envs` merged over them, each `KEY=VALUE` NUL-terminated and the
    /// whole block NUL-terminated. Empty when there are no overrides, so the
    /// caller passes `nullptr` and inherits as before.
    fn environment_block(envs: &[(&str, &str)]) -> Vec<u16> {
        if envs.is_empty() {
            return Vec::new();
        }
        let mut merged: std::collections::BTreeMap<std::ffi::OsString, std::ffi::OsString> =
            std::env::vars_os().collect();
        for (key, value) in envs {
            merged.insert((*key).to_string().into(), (*value).to_string().into());
        }
        let mut block = Vec::new();
        for (key, value) in merged {
            let mut entry = key.to_string_lossy().into_owned();
            entry.push('=');
            entry.push_str(&value.to_string_lossy());
            block.extend(entry.encode_utf16());
            block.push(0);
        }
        block.push(0);
        block
    }

    /// Spawn `program args` in `cwd` attached to `console`, with `envs`
    /// merged over the inherited environment (the same contract as
    /// [`std::process::Command::envs`]).
    pub fn spawn_with_console(
        program: &str,
        args: &[String],
        cwd: &Path,
        console: &Console,
        envs: &[(&str, &str)],
    ) -> std::io::Result<ProcessHandle> {
        let quote = |arg: &str| {
            if arg.contains(' ') || arg.contains('"') {
                format!("\"{}\"", arg.replace('"', "\\\""))
            } else {
                arg.to_string()
            }
        };
        let mut cmdline = format!("\"{program}\"");
        for arg in args {
            cmdline.push(' ');
            cmdline.push_str(&quote(arg));
        }
        let mut cmdline_wide: Vec<u16> = cmdline.encode_utf16().chain(std::iter::once(0)).collect();
        let cwd = crate::process::without_verbatim(cwd);
        let cwd_wide: Vec<u16> = cwd
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        let mut attr_size: usize = 0;
        // SAFETY: this is the documented first call of a two-call sequence - a null
        // `lpAttributeList` is legal and makes the API report the size it needs into
        // `attr_size`, writing no list at all.
        unsafe {
            InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut attr_size);
        }
        if attr_size == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut attr_list = vec![0u8; attr_size];
        // SAFETY: `attr_list` is sized from `attr_size`, which the two-call probe
        // above measured with a null list, and `InitializeProcThreadAttributeList`
        // writes at most that many bytes into a buffer this function owns.
        if unsafe {
            InitializeProcThreadAttributeList(
                attr_list.as_mut_ptr() as *mut _,
                1,
                0,
                &mut attr_size,
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: `STARTUPINFOW` is plain-old-data that Win32 documents as
        // zero-initialised before use, and `mem::zeroed` on it produces no invalid
        // bit pattern; the `cb` field is then set explicitly just below.
        let zeroed_startup: STARTUPINFOW = unsafe { std::mem::zeroed() };
        let mut startup = STARTUPINFOEXW {
            StartupInfo: STARTUPINFOW {
                cb: std::mem::size_of::<STARTUPINFOEXW>() as u32,
                ..zeroed_startup
            },
            lpAttributeList: attr_list.as_mut_ptr() as *mut _,
        };
        // The child's std handles must be explicitly invalid, or a parent
        // with redirected stdio (a test harness, a daemon, an editor) leaks
        // those handles into the pty child and its output never reaches the
        // pseudoconsole pipe. Wezterm's `pseudocon` sets exactly this trio
        // for exactly this reason.
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = INVALID_HANDLE_VALUE;
        startup.StartupInfo.hStdOutput = INVALID_HANDLE_VALUE;
        startup.StartupInfo.hStdError = INVALID_HANDLE_VALUE;
        // PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE takes the HPCON *value*
        // itself as lpValue, with cbSize = sizeof(HPCON). Microsoft's own
        // sample and wezterm's `procthreadattr::set_pty` both pass it this
        // way. Passing the address of a local instead makes
        // UpdateProcThreadAttribute return success while the child is born
        // on a fresh default console - the pty pipe then never receives a
        // byte. That mismatch was the root cause of the Windows pty
        // quarantine; see docs/platform-notes.md.
        let hpc_value = console.hpc.unwrap_or(0);
        // SAFETY: `startup.lpAttributeList` is the block
        // `InitializeProcThreadAttributeList` allocated with room for exactly this
        // one attribute and still owns at this point; `cbSize` is
        // `size_of::<HPCON>()`, the size `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE`
        // documents; `lpValue` is the `HPCON` **value** (not its address), which
        // that pseudo-attribute requires - a pointer makes the call succeed while
        // the child is born on a fresh console (`docs/platform-notes.md`, the
        // Windows pty quarantine); both out-parameters are optional and passed
        // null. The call writes only into that attribute block.
        let updated = unsafe {
            UpdateProcThreadAttribute(
                startup.lpAttributeList,
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                hpc_value as *const core::ffi::c_void,
                std::mem::size_of::<HPCON>(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if updated == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut info = PROCESS_INFORMATION::default();
        // An empty override list inherits the parent environment (the
        // documented `lpEnvironment = null` case); otherwise build a merged
        // Unicode block, since `CreateProcessW` replaces rather than merges.
        let mut env_block = environment_block(envs);
        let env_ptr: *const core::ffi::c_void = if env_block.is_empty() {
            std::ptr::null()
        } else {
            env_block.as_mut_ptr() as *const core::ffi::c_void
        };
        // SAFETY: all pointers valid and owned across the call;
        // CreateProcessW may mutate the buffers we own.
        let created = unsafe {
            CreateProcessW(
                std::ptr::null(),
                cmdline_wide.as_mut_ptr(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                env_ptr,
                cwd_wide.as_ptr(),
                &startup.StartupInfo,
                &mut info,
            )
        };
        // SAFETY: the list is finished; its buffer is dropped with Vec.
        unsafe { DeleteProcThreadAttributeList(startup.lpAttributeList) };
        if created == 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: close the thread handle we do not need; the process
        // handle transfers to ProcessHandle below.
        unsafe { CloseHandle(info.hThread) };
        Ok(ProcessHandle {
            handle: info.hProcess,
            pid: info.dwProcessId,
        })
    }

    /// Wrap a raw pipe end as a `File`.
    pub fn file_from_pipe(handle: HANDLE) -> std::fs::File {
        // SAFETY: caller transfers ownership of an open pipe handle.
        unsafe { std::fs::File::from_raw_handle(handle as *mut _) }
    }
}

#[cfg(windows)]
fn spawn_impl(
    program: &str,
    args: &[String],
    cwd: &Path,
    rows: u16,
    cols: u16,
    envs: &[(&str, &str)],
) -> std::io::Result<Inner> {
    let (console, input_write, output_read) = windows_conpty::Console::new(rows, cols)?;
    let input = windows_conpty::file_from_pipe(input_write);
    let output = windows_conpty::file_from_pipe(output_read);
    let mut child = windows_conpty::spawn_with_console(program, args, cwd, &console, envs)?;
    // The Job Object *is* this platform's death-of-owner floor (gh #617): closing
    // its handle - which is what process death does - kills the tree. A session
    // without one can outlive LCA, so refuse it here for the same reason
    // `spawn_direct` refuses (gh #322) instead of handing back a session whose tree
    // cannot be killed.
    let Some(job) = child.pid().and_then(crate::ops::windows_job::Job::attach) else {
        child.kill();
        return Err(std::io::Error::other(
            "cannot assign the pty session's process to a Job Object",
        ));
    };
    Ok(Inner {
        input,
        output,
        console,
        child,
        job,
    })
}

#[cfg(windows)]
// The crate exemption for raw handles covers this function the same
// way it covers `windows_conpty`: the peek is over an owned pipe end.
#[allow(unsafe_code)]
fn read_impl(inner: &mut Inner, max: usize) -> std::io::Result<Option<Vec<u8>>> {
    // The ConPTY output pipe reaches EOF only when the console is
    // closed, and the console is closed after the child is waited -
    // which callers do after this function reports the end of the
    // stream. A reader waiting for that EOF was therefore waiting on
    // its own next call: every Windows pty consumer deadlocked into a
    // timeout (conformance, the ui panel, the conformance diff all
    // tripped over it). Peek first, so no data is "nothing yet" like
    // the nonblocking master on POSIX, and report the end of the
    // stream when the child has exited and the pipe has drained.
    use std::os::windows::io::AsRawHandle;
    let mut available: u32 = 0;
    // SAFETY: `inner.output.as_raw_handle()` is this console's live pipe end (held
    // by `inner` for the call), the buffer arguments are optional and passed null,
    // and `&mut available` is a local `u32` the API only writes.
    let ok = unsafe {
        windows_sys::Win32::System::Pipes::PeekNamedPipe(
            inner.output.as_raw_handle() as *mut _,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            &mut available,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        let err = std::io::Error::last_os_error();
        return match err.kind() {
            // Broken pipe: the console side is gone; that is EOF.
            std::io::ErrorKind::BrokenPipe => Ok(None),
            std::io::ErrorKind::UnexpectedEof => Ok(None),
            _ => Err(err),
        };
    }
    if available > 0 {
        let chunk = crate::process::read_up_to(&mut inner.output, max)?;
        return Ok(chunk);
    }
    let exited = inner.child.exited();
    if !exited {
        // Nothing yet: yield the CPU rather than hammering. The
        // ConPTY pump lives in this same process, and a reader in a
        // tight loop on a loaded runner can crowd out the very thread
        // whose output it is waiting for. Two milliseconds is
        // imperceptible to a frame poll.
        std::thread::sleep(std::time::Duration::from_millis(2));
        return Ok(Some(Vec::new()));
    }
    // The child is gone and the pipe is empty - but ConPTY can hold
    // the program's output in its own conversion pipeline until the
    // console goes away, and a fast child (cmd /C echo) exits before
    // anything it wrote reaches the pipe: tests saw only the
    // console's opening escape sequences. Closing the console is the
    // documented flush - wait_impl's comment says it releases the
    // output pipe for exactly this reason - and it is idempotent
    // (hpc.take), so the reader can do it too: the final bytes come
    // out, then the next call reads the EOF that follows.
    inner.console.close();
    crate::process::read_up_to(&mut inner.output, max)
}

#[cfg(windows)]
fn write_impl(inner: &mut Inner, bytes: &[u8]) -> std::io::Result<u64> {
    crate::process::write_all(&mut inner.input, bytes)
}

#[cfg(windows)]
fn resize_impl(inner: &mut Inner, rows: u16, cols: u16) -> std::io::Result<()> {
    inner.console.resize(rows, cols)
}

#[cfg(windows)]
fn wait_impl(inner: &mut Inner) -> std::io::Result<i32> {
    let code = inner.child.wait();
    // Closing the console releases the output pipe so readers see EOF.
    inner.console.close();
    Ok(code)
}

#[cfg(windows)]
fn try_wait_impl(inner: &mut Inner) -> std::io::Result<Option<i32>> {
    // A zero-time wait on the process handle answers in microseconds; once it is
    // signalled, `wait()` returns immediately with the code.
    if inner.child.exited() {
        return Ok(Some(inner.child.wait()));
    }
    Ok(None)
}

#[cfg(windows)]
fn kill_impl(inner: &mut Inner) {
    // The job is unconditional now (gh #617): the tree kill is the job kill, and
    // `TerminateJobObject` on an already-empty job is a no-op like the group kill.
    inner.job.kill();
    inner.child.kill();
    inner.console.close();
}
