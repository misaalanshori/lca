//! Owner-only private files and folders (gh #761): the one implementation
//! every credential, grant, state, spill, session and staged-installer write
//! goes through.
//!
//! A file with a credential or a conversation must be owner-only **from the
//! moment it exists**, not after a chmod window: `create_private`,
//! `open_private_append` and `replace_private` create the file with `0600` on
//! Unix and an explicit owner-only DACL (with share mode 0 while the handle is
//! held) on Windows. `make_private` tightens what already exists, and the
//! directory helpers create missing levels owner-only.
//!
//! Safe Rust: the Windows DACL call itself lives in
//! [`crate::set_owner_only`], the crate's one documented FFI module.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

/// Process-wide counter for unique private temp names.
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Create a new owner-only file at `path`; an existing path is refused with
/// `AlreadyExists`.
pub fn create_private(path: &Path) -> io::Result<File> {
    open_private_new(path, false, false, true)
}

/// Open `path` for read and append, creating it owner-only when missing.
pub fn open_private_append(path: &Path) -> io::Result<File> {
    let mut last_error = None;
    for _ in 0..3 {
        match OpenOptions::new().read(true).append(true).open(path) {
            Ok(file) => return Ok(file),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                match open_private_new(path, true, true, false) {
                    Ok(file) => return Ok(file),
                    Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                        last_error = Some(err);
                        continue;
                    }
                    Err(err) => return Err(err),
                }
            }
            Err(err) => return Err(err),
        }
    }
    Err(last_error.unwrap_or_else(|| {
        io::Error::new(
            io::ErrorKind::AlreadyExists,
            "cannot open the private file after three attempts",
        )
    }))
}

/// Replace `path` atomically through an owner-only temp file: write, sync,
/// rename. A link at `path` is replaced, never written through.
///
/// The temp name is `.<file name>.<pid>.<n>.tmp` with a process-wide counter;
/// a collision takes the next counter (at most 100 times). The temp file is
/// removed on every failure. On Windows a rename refused by a virus scanner
/// (OS error 5 or 32) retries ten times, 20 ms apart.
pub fn replace_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty());
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let mut temp = None;
    for _ in 0..100 {
        let sequence = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate_name = format!(".{name}.{}.{sequence}.tmp", lca_protocol::instance_id());
        let candidate = match parent {
            Some(parent) => parent.join(candidate_name),
            None => Path::new(&candidate_name).to_path_buf(),
        };
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt as _;
            options.share_mode(0);
        }
        let mut file = match options.open(&candidate) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        };
        #[cfg(windows)]
        if let Err(detail) = crate::set_owner_only(&candidate) {
            drop(file);
            let _ = std::fs::remove_file(&candidate);
            return Err(io::Error::other(format!(
                "cannot make {} private: {detail}",
                candidate.display()
            )));
        }
        if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_all()) {
            drop(file);
            let _ = std::fs::remove_file(&candidate);
            return Err(err);
        }
        // Close the handle before rename: Windows share mode 0 refuses a
        // rename while it is still open.
        drop(file);
        temp = Some(candidate);
        break;
    }
    let Some(temp) = temp else {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "cannot allocate a private temporary file",
        ));
    };
    if let Err(err) = rename_private(&temp, path) {
        let _ = std::fs::remove_file(&temp);
        return Err(err);
    }
    Ok(())
}

/// Tighten the file or folder at `path` to owner-only when it is readable by
/// group or others. Follows a link, so a session folder that links to another
/// disk is tightened there.
pub fn make_private(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let metadata = std::fs::metadata(path)?;
        let mode = metadata.permissions().mode();
        if mode & 0o077 != 0 {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode & 0o700))?;
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        if std::fs::metadata(path)?.is_file() {
            crate::set_owner_only(path).map_err(io::Error::other)?;
        }
        Ok(())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Ok(())
    }
}

/// Create exactly one new owner-only folder at `path`.
pub fn create_private_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        let mut builder = std::fs::DirBuilder::new();
        builder.mode(0o700);
        builder.create(path)
    }
    #[cfg(windows)]
    {
        std::fs::create_dir(path)?;
        if let Err(detail) = crate::set_owner_only(path) {
            let _ = std::fs::remove_dir(path);
            return Err(io::Error::other(format!(
                "cannot make {} private: {detail}",
                path.display()
            )));
        }
        Ok(())
    }
    #[cfg(not(any(unix, windows)))]
    {
        std::fs::create_dir(path)
    }
}

/// Create missing folder levels owner-only and tighten the last folder.
///
/// A failure to tighten a folder that already exists is ignored, for example
/// one owned by another user.
pub fn ensure_private_dir(path: &Path) -> io::Result<()> {
    if path.exists() && !path.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "the private path exists and is not a folder",
        ));
    }
    let mut missing = Vec::new();
    let mut cursor = Some(path);
    while let Some(current) = cursor {
        if current.as_os_str().is_empty() || current.exists() {
            break;
        }
        missing.push(current.to_path_buf());
        cursor = current.parent();
    }
    for dir in missing.iter().rev() {
        match create_private_dir(dir) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                let _ = make_private(dir);
            }
            Err(err) => return Err(err),
        }
    }
    let _ = make_private(path);
    Ok(())
}

/// Create a new private file with the requested access (Unix mode `0600`,
/// Windows share mode 0 plus the owner-only DACL).
fn open_private_new(path: &Path, read: bool, append: bool, write: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options
        .read(read)
        .append(append)
        .write(write)
        .create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        options.share_mode(0);
    }
    let file = options.open(path)?;
    #[cfg(windows)]
    if let Err(detail) = crate::set_owner_only(path) {
        drop(file);
        let _ = std::fs::remove_file(path);
        return Err(io::Error::other(format!(
            "cannot make {} private: {detail}",
            path.display()
        )));
    }
    Ok(file)
}

/// Rename a private temp over its target, retrying the Windows transient
/// sharing failures (OS error 5 or 32) ten times.
fn rename_private(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        let mut attempt = 0u32;
        loop {
            match std::fs::rename(from, to) {
                Ok(()) => return Ok(()),
                Err(err) if matches!(err.raw_os_error(), Some(5) | Some(32)) && attempt < 10 => {
                    attempt += 1;
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                Err(err) => return Err(err),
            }
        }
    }
    #[cfg(not(windows))]
    {
        std::fs::rename(from, to)
    }
}
