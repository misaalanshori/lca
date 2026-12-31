//! The no-operating-system pty backend (gh #687): `spawn_impl` refuses with
//! `ErrorKind::Unsupported`, and the handle methods have no value to touch.

use std::path::Path;

/// A pty session handle. Uninhabited: no spawn succeeds off unix/windows.
pub(super) enum Inner {}

/// Spawn a program attached to a new pseudo-terminal; unsupported here.
pub(super) fn spawn_impl(
    program: &str,
    _args: &[String],
    _cwd: &Path,
    _rows: u16,
    _cols: u16,
    _envs: &[(&str, &str)],
) -> std::io::Result<Inner> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        crate::platform::unsupported_text(program),
    ))
}

/// Read up to `max` terminal bytes.
pub(super) fn read_impl(_inner: &mut Inner, _max: usize) -> std::io::Result<Option<Vec<u8>>> {
    match *_inner {}
}

/// Forward keystrokes to the program.
pub(super) fn write_impl(_inner: &mut Inner, _bytes: &[u8]) -> std::io::Result<u64> {
    match *_inner {}
}

/// Resize the terminal.
pub(super) fn resize_impl(_inner: &mut Inner, _rows: u16, _cols: u16) -> std::io::Result<()> {
    match *_inner {}
}

/// Wait for the program to exit.
pub(super) fn wait_impl(_inner: &mut Inner) -> std::io::Result<i32> {
    match *_inner {}
}

/// Poll for exit without blocking.
pub(super) fn try_wait_impl(_inner: &mut Inner) -> std::io::Result<Option<i32>> {
    match *_inner {}
}

/// Kill the session and release it.
pub(super) fn kill_impl(_inner: &mut Inner) {
    match *_inner {}
}
