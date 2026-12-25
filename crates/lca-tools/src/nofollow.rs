//! The last step of a write: open the resolved path itself, never a link in its place (gh #758).
use std::fs::File;
use std::io::{Result, Write as _};
use std::path::Path;

#[cfg(any(unix, windows))]
const LINK_REFUSED: &str = "the path is a link that cannot be followed safely; nothing was written";

/// Write `bytes` to `path`, which the caller has already resolved.
pub(crate) fn write_no_follow(path: &Path, bytes: &[u8]) -> Result<()> {
    open_for_write(path)?.write_all(bytes)
}

#[cfg(unix)]
fn open_for_write(path: &Path) -> Result<File> {
    use std::os::unix::fs::OpenOptionsExt as _;
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .map_err(|err| match err.raw_os_error() {
            Some(libc::ELOOP) => std::io::Error::other(LINK_REFUSED),
            _ => err,
        })
}

#[cfg(windows)]
fn open_for_write(path: &Path) -> Result<File> {
    use std::os::windows::fs::{MetadataExt as _, OpenOptionsExt as _};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
    };
    // Not truncated on open: with this flag a link opens as itself, so its type is read first.
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let meta = file.metadata()?;
    if meta.file_type().is_symlink() {
        return Err(std::io::Error::other(LINK_REFUSED));
    }
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        // A cloud or deduplicated file: a reparse point, not a link. Its data needs the ordinary open.
        file = std::fs::OpenOptions::new().write(true).open(path)?;
    }
    file.set_len(0)?;
    Ok(file)
}

#[cfg(not(any(unix, windows)))]
fn open_for_write(path: &Path) -> Result<File> {
    File::create(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn scratch(name: &str) -> PathBuf {
        let root = lca_testkit::scratch_path(name);
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("mkdir");
        root
    }

    #[test]
    fn a_final_link_is_refused_and_its_target_is_untouched() {
        let root = scratch("lca-nofollow-link");
        let target = root.join("target.txt");
        std::fs::write(&target, b"keep me").expect("seed");
        let link = root.join("link.txt");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &link).expect("symlink");
        #[cfg(windows)]
        if let Err(err) = std::os::windows::fs::symlink_file(&target, &link) {
            if err.raw_os_error() == Some(1314) {
                let _ = std::fs::remove_dir_all(&root);
                return;
            }
            panic!("symlink: {err}");
        }
        let err = write_no_follow(&link, b"overwrite").expect_err("link refused");
        assert_eq!(
            err.to_string(),
            "the path is a link that cannot be followed safely; nothing was written"
        );
        assert_eq!(std::fs::read(&target).expect("target"), b"keep me");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_existing_file_is_replaced_and_a_new_one_is_created() {
        let root = scratch("lca-nofollow-plain");
        let existing = root.join("existing.txt");
        std::fs::write(&existing, b"old").expect("seed");
        write_no_follow(&existing, b"new").expect("replace");
        assert_eq!(std::fs::read(&existing).expect("read"), b"new");
        let fresh = root.join("fresh.txt");
        write_no_follow(&fresh, b"created").expect("create");
        assert_eq!(std::fs::read(&fresh).expect("read"), b"created");
        let _ = std::fs::remove_dir_all(&root);
    }
}
