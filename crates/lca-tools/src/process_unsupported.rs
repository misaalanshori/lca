//! The no-operating-system backend for [`crate::process`] (gh #687): the same
//! public surface, every spawn refused with `ErrorKind::Unsupported`.
//!
//! `TreeChild` has no values, so the compiler proves no handle code can run.
//! The portable reader/writer helpers keep their bodies.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

fn unsupported(program: &str) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        crate::platform::unsupported_text(program),
    )
}

/// A spawned child plus its pipes and tree identity. Uninhabited off
/// unix/windows: no handle can exist because no spawn succeeds.
pub enum TreeChild {}

impl TreeChild {
    /// The child's pid (also its pgid on POSIX).
    pub fn id(&self) -> u32 {
        match *self {}
    }

    /// Take the child's stdin pipe.
    pub fn stdin(&mut self) -> Option<std::process::ChildStdin> {
        match *self {}
    }

    /// Take the child's stdout pipe.
    pub fn stdout(&mut self) -> Option<std::process::ChildStdout> {
        match *self {}
    }

    /// Take the child's stderr pipe.
    pub fn stderr(&mut self) -> Option<std::process::ChildStderr> {
        match *self {}
    }

    /// Wait for exit; returns the shell-convention code (128+signal when
    /// signalled).
    pub fn wait(&mut self) -> std::io::Result<i32> {
        match *self {}
    }

    /// Non-blocking check for exit.
    pub fn try_wait(&mut self) -> std::io::Result<Option<i32>> {
        match *self {}
    }

    /// Kill the whole tree and reap the child.
    pub fn kill_tree(&mut self) {
        match *self {}
    }
}

/// Drop Windows' verbatim prefix before a path becomes somebody
/// else's working directory.
pub fn without_verbatim(path: &Path) -> PathBuf {
    path.to_path_buf()
}

/// Spawn `program` with an explicit argv in `cwd`; unsupported here.
pub fn spawn_direct(program: &str, _args: &[String], _cwd: &Path) -> std::io::Result<TreeChild> {
    Err(unsupported(program))
}

/// [`spawn_direct`] with extra environment variables; unsupported here.
pub fn spawn_direct_with_env(
    program: &str,
    _args: &[String],
    _cwd: &Path,
    _env: &std::collections::BTreeMap<String, String>,
) -> std::io::Result<TreeChild> {
    Err(unsupported(program))
}

/// Run `program` with this process's own terminal; unsupported here.
pub fn spawn_inherited(program: &str, _args: &[String], _cwd: &Path) -> std::io::Result<i32> {
    Err(unsupported(program))
}

/// Read up to `max` bytes, blocking until at least one byte arrives or EOF.
pub fn read_up_to(reader: &mut impl Read, max: usize) -> std::io::Result<Option<Vec<u8>>> {
    let mut buffer = vec![0u8; max.clamp(1, 64 * 1024)];
    let read = reader.read(&mut buffer)?;
    if read == 0 {
        Ok(None)
    } else {
        buffer.truncate(read);
        Ok(Some(buffer))
    }
}

/// Write bytes to a pipe, returning how many were accepted.
pub fn write_all(writer: &mut impl Write, bytes: &[u8]) -> std::io::Result<u64> {
    writer.write_all(bytes)?;
    writer.flush()?;
    Ok(bytes.len() as u64)
}

/// Read whatever is already buffered on a child's pipe; unsupported here
/// because no child can exist.
pub fn read_buffered<R: Read>(_reader: &mut R, _max: usize) -> std::io::Result<Option<Vec<u8>>> {
    Err(unsupported("process"))
}

// The native returns are `std::process::ChildStdin`/`ChildStdout`/`ChildStderr`;
// their types exist on this target, which is why the methods compile without
// a `cfg` arm.
