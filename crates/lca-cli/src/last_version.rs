//! The startup changelog policy (gh #400): `~/.lca/last-version` remembers
//! the version of the last fresh interactive start, so an upgrade prints one
//! line under the header and a first start or a resumed session prints
//! nothing. Headless, RPC and ACP never reach this module.

use std::path::Path;

/// The file inside the data directory that holds the last interactive start's
/// product version.
const FILE: &str = "last-version";

/// Record this interactive start and return the one line to show under the
/// header, if any. Resumed sessions neither read nor write the file. Write
/// failures are silent: a read-only home must not stop the interface.
pub(crate) fn startup_notice(data: &Path, running: &str, resumed: bool) -> Option<String> {
    if resumed {
        return None;
    }
    let path = data.join(FILE);
    let stored = match std::fs::read_to_string(&path) {
        Ok(text) => Some(text.trim().to_string()),
        // Missing or unreadable: record the running version and show nothing.
        Err(_) => None,
    };
    write_version(&path, running);
    match stored {
        Some(stored) if is_older(&stored, running) => Some(format!(
            "Updated to {running}. /changelog shows what is new."
        )),
        _ => None,
    }
}

/// Whether `stored` names an older product version than `running`. Stable
/// versions compare numerically; an unstable `X.Y.Z.b<sha>` compares the whole
/// text, exactly as the version string is displayed.
fn is_older(stored: &str, running: &str) -> bool {
    match (
        crate::update::semver_of(stored),
        crate::update::semver_of(running),
    ) {
        (Some(stored), Some(running)) => stored < running,
        _ => stored < running,
    }
}

/// Best-effort owner-only write through the private-file helper.
fn write_version(path: &Path, running: &str) {
    if let Some(parent) = path.parent() {
        let _ = lca_permissions::ensure_private_dir(parent);
    }
    let _ = lca_permissions::replace_private(path, format!("{running}\n").as_bytes());
}

#[cfg(test)]
mod tests {
    use super::startup_notice;

    fn scratch(name: &str) -> lca_testkit::ScratchDir {
        let root = lca_testkit::ScratchDir::new(name);
        std::fs::create_dir_all(root.path()).expect("mkdir");
        root
    }

    // Verifies: gh #400 - a first start writes the version and shows nothing.
    #[test]
    fn a_first_start_records_the_version_and_shows_nothing() {
        let root = scratch("last-version-first");
        assert_eq!(startup_notice(root.path(), "0.7.0", false), None);
        let stored = std::fs::read_to_string(root.path().join("last-version")).expect("read");
        assert_eq!(stored.trim(), "0.7.0");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(root.path().join("last-version"))
                .expect("meta")
                .permissions()
                .mode();
            assert_eq!(mode & 0o077, 0, "the version file is private");
        }
    }

    // Verifies: gh #400 - the same version records it and shows nothing.
    #[test]
    fn the_same_version_records_and_shows_nothing() {
        let root = scratch("last-version-same");
        std::fs::write(root.path().join("last-version"), "0.7.0\n").expect("seed");
        assert_eq!(startup_notice(root.path(), "0.7.0", false), None);
        assert_eq!(
            std::fs::read_to_string(root.path().join("last-version"))
                .expect("read")
                .trim(),
            "0.7.0"
        );
    }

    // Verifies: gh #400 - an upgrade shows the one line under the header and
    // records the running version.
    #[test]
    fn an_upgrade_shows_the_updated_line_and_records_the_version() {
        let root = scratch("last-version-upgrade");
        std::fs::write(root.path().join("last-version"), "0.6.0").expect("seed");
        assert_eq!(
            startup_notice(root.path(), "0.7.0", false),
            Some("Updated to 0.7.0. /changelog shows what is new.".to_string())
        );
        assert_eq!(
            std::fs::read_to_string(root.path().join("last-version"))
                .expect("read")
                .trim(),
            "0.7.0"
        );
    }

    // Verifies: gh #400 - an unstable upgrade compares the whole version text
    // and a downgrade records the version and shows nothing.
    #[test]
    fn an_unstable_upgrade_compares_the_whole_text_and_a_downgrade_is_silent() {
        let root = scratch("last-version-unstable");
        std::fs::write(root.path().join("last-version"), "0.7.0.b1111111").expect("seed");
        assert_eq!(
            startup_notice(root.path(), "0.7.0.b2222222", false),
            Some("Updated to 0.7.0.b2222222. /changelog shows what is new.".to_string())
        );
        std::fs::write(root.path().join("last-version"), "0.8.0").expect("seed");
        assert_eq!(startup_notice(root.path(), "0.7.0", false), None);
        assert_eq!(
            std::fs::read_to_string(root.path().join("last-version"))
                .expect("read")
                .trim(),
            "0.7.0"
        );
    }

    // Verifies: gh #400 - a resumed session shows nothing and leaves the stored
    // version untouched.
    #[test]
    fn a_resumed_session_shows_nothing() {
        let root = scratch("last-version-resumed");
        std::fs::write(root.path().join("last-version"), "0.6.0").expect("seed");
        assert_eq!(startup_notice(root.path(), "0.7.0", true), None);
        assert_eq!(
            std::fs::read_to_string(root.path().join("last-version"))
                .expect("read")
                .trim(),
            "0.6.0"
        );
    }

    // Verifies: gh #400 - an unreadable file produces no line and no error, and
    // recovers by recording the running version.
    #[test]
    fn an_unreadable_file_shows_nothing_and_does_not_error() {
        let root = scratch("last-version-unreadable");
        std::fs::write(root.path().join("last-version"), [0xff, 0xfe, 0xfd]).expect("seed");
        assert_eq!(startup_notice(root.path(), "0.7.0", false), None);
        assert_eq!(
            std::fs::read_to_string(root.path().join("last-version"))
                .expect("read")
                .trim(),
            "0.7.0"
        );
    }
}
