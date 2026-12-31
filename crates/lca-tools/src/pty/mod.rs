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

// The platform code lives in `unix.rs` and `windows.rs` (gate 11): each holds its
// own `Inner` and the `*_impl` functions the type above dispatches to, so the
// public surface is unchanged.

#[cfg(unix)]
mod unix;
#[cfg(not(any(unix, windows)))]
mod unsupported;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
use unix::{
    Inner, kill_impl, read_impl, resize_impl, spawn_impl, try_wait_impl, wait_impl, write_impl,
};
#[cfg(not(any(unix, windows)))]
use unsupported::{
    Inner, kill_impl, read_impl, resize_impl, spawn_impl, try_wait_impl, wait_impl, write_impl,
};
#[cfg(windows)]
use windows::{
    Inner, kill_impl, read_impl, resize_impl, spawn_impl, try_wait_impl, wait_impl, write_impl,
};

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
