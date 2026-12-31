//! Target-selected async file helpers (gh #688): `tokio::fs` natively,
//! `std::fs` inline on `wasm32-wasip2` where there is no blocking pool.
//!
//! `create_new` answers `false` when the file already existed and creates the
//! file owner-only (`0600`) on Unix. The native writer flushes before it
//! reports the create, because Tokio reports a write error only at the flush.

use std::io;
use std::path::Path;

/// One directory entry as these helpers expose it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirItem {
    /// The entry's file name.
    pub name: String,
    /// Whether the entry is a directory.
    pub is_dir: bool,
}

#[cfg(not(target_arch = "wasm32"))]
mod imp {
    use std::io;
    use std::path::Path;

    use super::DirItem;

    pub(super) async fn read(path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
        tokio::fs::read(path).await
    }

    pub(super) async fn read_to_string(path: impl AsRef<Path>) -> io::Result<String> {
        tokio::fs::read_to_string(path).await
    }

    pub(super) async fn create_dir_all(path: impl AsRef<Path>) -> io::Result<()> {
        tokio::fs::create_dir_all(path).await
    }

    pub(super) async fn try_exists(path: impl AsRef<Path>) -> io::Result<bool> {
        tokio::fs::try_exists(path).await
    }

    pub(super) async fn metadata(path: impl AsRef<Path>) -> io::Result<std::fs::Metadata> {
        tokio::fs::metadata(path).await
    }

    pub(super) async fn read_dir(path: impl AsRef<Path>) -> io::Result<Vec<DirItem>> {
        let mut entries = tokio::fs::read_dir(path).await?;
        let mut items = Vec::new();
        while let Some(entry) = entries.next_entry().await? {
            let is_dir = entry
                .file_type()
                .await
                .map(|kind| kind.is_dir())
                .unwrap_or(false);
            items.push(DirItem {
                name: entry.file_name().to_string_lossy().into_owned(),
                is_dir,
            });
        }
        Ok(items)
    }

    pub(super) async fn create_new(path: impl AsRef<Path>, bytes: &[u8]) -> io::Result<bool> {
        use tokio::io::AsyncWriteExt;

        let mut options = tokio::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = match options.open(path.as_ref()).await {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
            Err(err) => return Err(err),
        };
        file.write_all(bytes).await?;
        // Gh #547: flush before reporting the create; Tokio's `Drop` only
        // schedules the close and a write error surfaces only at the flush.
        file.flush().await?;
        Ok(true)
    }
}

#[cfg(target_arch = "wasm32")]
mod imp {
    use std::io;
    use std::path::Path;

    use super::DirItem;

    pub(super) async fn read(path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
        std::fs::read(path)
    }

    pub(super) async fn read_to_string(path: impl AsRef<Path>) -> io::Result<String> {
        std::fs::read_to_string(path)
    }

    pub(super) async fn create_dir_all(path: impl AsRef<Path>) -> io::Result<()> {
        std::fs::create_dir_all(path)
    }

    pub(super) async fn try_exists(path: impl AsRef<Path>) -> io::Result<bool> {
        path.as_ref().try_exists()
    }

    pub(super) async fn metadata(path: impl AsRef<Path>) -> io::Result<std::fs::Metadata> {
        std::fs::metadata(path)
    }

    pub(super) async fn read_dir(path: impl AsRef<Path>) -> io::Result<Vec<DirItem>> {
        let mut items = Vec::new();
        for entry in std::fs::read_dir(path)? {
            let entry = entry?;
            let is_dir = entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false);
            items.push(DirItem {
                name: entry.file_name().to_string_lossy().into_owned(),
                is_dir,
            });
        }
        Ok(items)
    }

    pub(super) async fn create_new(path: impl AsRef<Path>, bytes: &[u8]) -> io::Result<bool> {
        use std::io::Write;

        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = match options.open(path.as_ref()) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
            Err(err) => return Err(err),
        };
        file.write_all(bytes)?;
        file.flush()?;
        Ok(true)
    }
}

/// Read a file's bytes.
pub async fn read(path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
    imp::read(path).await
}

/// Read a file as UTF-8 text.
pub async fn read_to_string(path: impl AsRef<Path>) -> io::Result<String> {
    imp::read_to_string(path).await
}

/// Create a directory and every missing parent.
pub async fn create_dir_all(path: impl AsRef<Path>) -> io::Result<()> {
    imp::create_dir_all(path).await
}

/// Whether `path` exists, as a `Result` (an unreadable parent is an error,
/// not `false`).
pub async fn try_exists(path: impl AsRef<Path>) -> io::Result<bool> {
    imp::try_exists(path).await
}

/// Metadata for `path`.
pub async fn metadata(path: impl AsRef<Path>) -> io::Result<std::fs::Metadata> {
    imp::metadata(path).await
}

/// The entries of one directory.
pub async fn read_dir(path: impl AsRef<Path>) -> io::Result<Vec<DirItem>> {
    imp::read_dir(path).await
}

/// Create `path` exclusively with `bytes`, owner-only on Unix.
///
/// Returns `Ok(false)` when the file already existed. On the native backend
/// the write is flushed before success is reported.
pub async fn create_new(path: impl AsRef<Path>, bytes: &[u8]) -> io::Result<bool> {
    imp::create_new(path, bytes).await
}

#[cfg(test)]
mod tests {
    use super::*;

    // Verifies: gh #688 - create_new creates once, reports an existing file
    // as false, and leaves the original bytes untouched.
    #[test]
    fn create_new_reports_whether_it_created_the_file() {
        let root =
            lca_protocol::temp_root().join(format!("lca-rt-fs-{}", lca_protocol::instance_id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("mkdir");
        let path = root.join("f");
        let first = crate::rt::block_on(create_new(&path, b"one"));
        assert!(first.expect("create"));
        let second = crate::rt::block_on(create_new(&path, b"two"));
        assert!(!second.expect("create"));
        assert_eq!(std::fs::read(&path).expect("read"), b"one");
        let items = crate::rt::block_on(read_dir(&root)).expect("list");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].name, "f");
        assert!(!items[0].is_dir);
        let _ = std::fs::remove_dir_all(&root);
    }

    // Verifies: gh #688 - okay read/read_to_string round trip.
    #[test]
    fn read_and_read_to_string_read_the_same_bytes() {
        let root = lca_protocol::temp_root()
            .join(format!("lca-rt-fs-read-{}", lca_protocol::instance_id()));
        std::fs::create_dir_all(&root).expect("mkdir");
        let path = root.join("text");
        crate::rt::block_on(create_new(&path, b"hello")).expect("create");
        let bytes = crate::rt::block_on(read(&path)).expect("read");
        let text = crate::rt::block_on(read_to_string(&path)).expect("read string");
        assert_eq!(bytes, b"hello");
        assert_eq!(text, "hello");
        assert!(crate::rt::block_on(try_exists(&path)).expect("exists"));
        assert_eq!(
            crate::rt::block_on(metadata(&path))
                .expect("metadata")
                .len(),
            5
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
