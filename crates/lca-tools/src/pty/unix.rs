//! The POSIX pty implementation: `/dev/ptmx`, the ioctl surface and the read
//! drain (gh #606/#535). Split from `pty/mod.rs` at the gate-11 ceiling; the
//! public type and its dispatch are unchanged.

use super::DrainDiagnostic;
use std::path::Path;

#[cfg(unix)]
pub(super) struct Inner {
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
    pub(super) last_drain: Option<DrainDiagnostic>,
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

// ---------------------------------------------------------------------------

#[cfg(unix)]
#[allow(unsafe_code)] // documented crate exemption: POSIX pty allocation
pub(super) mod unsafe_ptmx {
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
pub(super) fn spawn_impl(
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
pub(super) fn child_exited(inner: &mut Inner) -> std::io::Result<bool> {
    Ok(inner.child.try_wait()?.is_some())
}

#[cfg(unix)]
pub(super) fn read_impl(inner: &mut Inner, max: usize) -> std::io::Result<Option<Vec<u8>>> {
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
pub(super) fn drain_diagnostic(inner: &Inner) -> DrainDiagnostic {
    DrainDiagnostic {
        attempts: inner.drain_attempts,
        bytes: inner.bytes_read,
        slave_closed: inner.slave_closed,
        exhausted: inner.drain_exhausted,
        windows: inner.drain_windows,
    }
}

#[cfg(unix)]
pub(super) fn write_impl(inner: &mut Inner, bytes: &[u8]) -> std::io::Result<u64> {
    crate::process::write_available(&mut inner.master, bytes)
}

#[cfg(unix)]
pub(super) fn resize_impl(inner: &mut Inner, rows: u16, cols: u16) -> std::io::Result<()> {
    use std::os::unix::io::AsRawFd;
    unsafe_ptmx::set_winsize(inner.master.as_raw_fd(), rows, cols)
}

#[cfg(unix)]
pub(super) fn wait_impl(inner: &mut Inner) -> std::io::Result<i32> {
    let status = inner.child.wait()?;
    use std::os::unix::process::ExitStatusExt;
    Ok(status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(1)))
}

#[cfg(unix)]
pub(super) fn try_wait_impl(inner: &mut Inner) -> std::io::Result<Option<i32>> {
    use std::os::unix::process::ExitStatusExt;
    Ok(inner.child.try_wait()?.map(|status| {
        status
            .code()
            .unwrap_or_else(|| 128 + status.signal().unwrap_or(1))
    }))
}

#[cfg(unix)]
pub(super) fn kill_impl(inner: &mut Inner) {
    // The session is ending: disarm the death-of-this-process floor so its helper
    // does not outlive the session it watched (gh #617).
    drop(inner.watch.take());
    // Group kill first: the child may have forked (platform notes).
    crate::process::kill_process_group(inner.pgid);
    let _ = inner.child.kill();
    let _ = inner.child.wait();
}
