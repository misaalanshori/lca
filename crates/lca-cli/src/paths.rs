//! Split from `lib.rs` for the workspace file ceiling (gate 11,
//! #158). Behaviour unchanged.

use std::path::{Path, PathBuf};
/// The user data directory for sessions, grants, and state.
pub fn data_dir() -> PathBuf {
    lca_session::default_data_dir()
}

/// Load the user's key overrides (gh #66): `keybindings.toml` beside the
/// config, action → keys. A missing file is no overrides and no error;
/// anything else loud (returned for the startup notice) with defaults
/// kept by the caller.
pub fn load_user_keybindings(
    dir: &std::path::Path,
) -> (
    std::collections::BTreeMap<String, Vec<String>>,
    Option<String>,
) {
    let path = dir.join("keybindings.toml");
    if !path.is_file() {
        return (std::collections::BTreeMap::new(), None);
    }
    match lca_config::load_keybindings_file(&path) {
        Ok(map) => (map, None),
        Err(err) => (std::collections::BTreeMap::new(), Some(err.to_string())),
    }
}

/// Resolve and create one session's temporary directory (`<data>/tmp/<id>`),
/// gh #160: a passed-through value, never a process global, so in-process
/// session switching resolves a fresh dir per session. Creation failures
/// propagate to the caller (`?`, never a silent `let _`); contexts with
/// no session (extension install, pre-session login) pass the system
/// temp dir explicitly instead.
///
/// Hardened at creation (gh #344 follow-up):
///
/// - A path that already exists and is not a directory is refused, using
///   symlink-aware metadata so a planted symlink fails *here* rather than at
///   the first staging call. Scope resolution already fail-closes at use time
///   (`canonicalize_deepest` + `starts_with(root)`); this closes the window
///   before the first stage, when nothing has resolved the path yet and a
///   link would silently become the session's temp root.
/// - Both `<data>/tmp` and the session directory are set to `0700` on Unix at
///   creation. The scope engine confines resolution to the session root, but
///   the *parent* `<data>/tmp` was created with the ambient umask, so it was
///   world-listable and disclosed the set of live session ids.
pub fn ensure_session_temp(data_dir: &Path, session_id: &str) -> std::io::Result<PathBuf> {
    let root = data_dir.join("tmp");
    let path = root.join(session_id);
    // Refuse a non-directory at either level before creating anything under
    // it. `symlink_metadata` deliberately does not follow: a link is "not a
    // directory here", which is exactly the case that must fail loudly.
    for candidate in [&root, &path] {
        match std::fs::symlink_metadata(candidate) {
            Ok(meta) if !meta.is_dir() => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    format!(
                        "the session temp path {} exists and is not a directory",
                        candidate.display()
                    ),
                ));
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
    }
    std::fs::create_dir_all(&path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Owner-only on both levels: the session dir holds staged payloads,
        // and the parent discloses which sessions exist.
        for dir in [&root, &path] {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(path)
}

/// Remove one session temp directory, best-effort: exit-time cleanup,
/// not a fallible operation the exit path reports.
pub(crate) fn cleanup_session_temp(path: &Path) {
    let _ = std::fs::remove_dir_all(path);
}

/// Removes its session temp directory on drop, so every exit path after
/// the session starts cleans up.
pub(crate) struct SessionTempGuard(pub PathBuf);

impl Drop for SessionTempGuard {
    fn drop(&mut self) {
        cleanup_session_temp(&self.0);
    }
}

/// The **current session's** temp directory, owned for as long as that session
/// is the interface's write target (gh #626 slice 2).
///
/// The directory used to be created at each switch with no owner: the run's one
/// exit guard held only the **first** session's dir, so every session switched to
/// left its temp directory behind until the OS cleaned `/tmp`. Here the lifetime
/// is the session's: [`SessionTemp::swap`] creates the next session's directory
/// first and then removes the previous one, and the owner's drop removes the
/// last. A switch site calls `swap` and cannot forget a cleanup, because there
/// is no separate cleanup to call.
///
/// A clone shares the owner (the interface's `Ui` and the switch closures); the
/// directory is removed exactly once, when the last clone drops.
#[derive(Clone)]
pub(crate) struct SessionTemp {
    state: std::sync::Arc<TempState>,
}

struct TempState {
    path: std::sync::Mutex<PathBuf>,
}

impl Drop for TempState {
    fn drop(&mut self) {
        let path = self
            .path
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        cleanup_session_temp(&path);
    }
}

impl SessionTemp {
    /// Create `session_id`'s directory and own it.
    pub(crate) fn new(data_dir: &Path, session_id: &str) -> std::io::Result<SessionTemp> {
        let path = ensure_session_temp(data_dir, session_id)?;
        Ok(SessionTemp {
            state: std::sync::Arc::new(TempState {
                path: std::sync::Mutex::new(path),
            }),
        })
    }

    /// The directory this owner is responsible for.
    pub(crate) fn path(&self) -> PathBuf {
        self.state
            .path
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Point the owner at `session_id`, removing the previous session's
    /// directory.
    ///
    /// The next directory is created **before** the old one is removed, so a
    /// failed creation leaves the current session with its temp intact.
    /// Switching to the same session is a no-op (it must not delete the
    /// directory tools are using).
    pub(crate) fn swap(&self, data_dir: &Path, session_id: &str) -> std::io::Result<()> {
        let next = ensure_session_temp(data_dir, session_id)?;
        let mut held = self
            .state
            .path
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if *held == next {
            return Ok(());
        }
        let previous = std::mem::replace(&mut *held, next);
        drop(held);
        cleanup_session_temp(&previous);
        Ok(())
    }
}

/// This process's mark on its `acp-<pid>-…` temp folders: a locked
/// `tmp/acp-<pid>.lock`. Dropping it unlocks and removes the lock file.
pub(crate) struct AcpTempOwner {
    file: std::fs::File,
    path: PathBuf,
}

impl Drop for AcpTempOwner {
    fn drop(&mut self) {
        let _ = self.file.unlock();
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Take the mark, and remove the folders of processes that are gone (gh #738).
/// Best effort: no error stops the start.
pub(crate) fn claim_acp_temp(data_dir: &Path) -> Option<AcpTempOwner> {
    let root = data_dir.join("tmp");
    std::fs::create_dir_all(&root).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700));
    }
    let lock_path = root.join(format!("acp-{}.lock", lca_protocol::instance_id()));
    let mut lock_options = std::fs::OpenOptions::new();
    lock_options
        .read(true)
        .write(true)
        .create(true)
        .truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        lock_options.mode(0o600);
    }
    let lock_file = lock_options.open(&lock_path).ok()?;
    if lock_file.try_lock().is_err() {
        return None;
    }
    let owner = AcpTempOwner {
        file: lock_file,
        path: lock_path,
    };
    let our_pid = lca_protocol::instance_id();
    let now = std::time::SystemTime::now();
    let mut stale_locks: Vec<PathBuf> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&root) {
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if !file_type.is_dir() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            let Some((pid, _ms)) = parse_acp_temp_name(&name) else {
                continue;
            };
            let dir = entry.path();
            if pid == our_pid {
                let _ = std::fs::remove_dir_all(&dir);
                continue;
            }
            let lock = root.join(format!("acp-{pid}.lock"));
            match std::fs::symlink_metadata(&lock) {
                Ok(meta) if meta.file_type().is_file() => {
                    let Ok(file) = std::fs::OpenOptions::new()
                        .read(true)
                        .write(true)
                        .open(&lock)
                    else {
                        continue;
                    };
                    let gone = file.try_lock().is_ok();
                    drop(file);
                    if gone {
                        let _ = std::fs::remove_dir_all(&dir);
                        stale_locks.push(lock);
                    }
                }
                Ok(_) => {
                    // A link or another non-file at the lock name is left alone.
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    let old = std::fs::metadata(&dir)
                        .and_then(|meta| meta.modified())
                        .ok()
                        .and_then(|modified| now.duration_since(modified).ok())
                        .is_some_and(|age| age >= std::time::Duration::from_secs(24 * 60 * 60));
                    if old {
                        let _ = std::fs::remove_dir_all(&dir);
                    }
                }
                Err(_) => {}
            }
        }
    }
    stale_locks.sort();
    stale_locks.dedup();
    for lock in stale_locks {
        let _ = std::fs::remove_file(lock);
    }
    Some(owner)
}

/// Parse exactly `acp-<pid>-<ms>`; anything else is not an ACP temp folder.
fn parse_acp_temp_name(name: &str) -> Option<(u32, u64)> {
    let rest = name.strip_prefix("acp-")?;
    let (pid, ms) = rest.split_once('-')?;
    if pid.is_empty() || ms.is_empty() || pid.contains('-') || ms.contains('-') {
        return None;
    }
    if !pid.bytes().all(|byte| byte.is_ascii_digit())
        || !ms.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    Some((pid.parse().ok()?, ms.parse().ok()?))
}

/// The platform configuration directory `home-config` resolves to. This is
/// the directory an extension reads *another tool's* saved login from, not
/// the agent's own subdirectory; the state-directory exclusion keeps the
/// agent's own tree (sessions, extensions, credentials) unreadable even on
/// macOS and Windows, where it sits under this directory.
pub fn config_dir() -> PathBuf {
    if cfg!(target_os = "linux") {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| {
                let home = std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| ".".into());
                home.join(".config")
            })
    } else if cfg!(target_os = "macos") {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| ".".into());
        home.join("Library/Application Support")
    } else {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| ".".into())
    }
}

/// The user configuration file: `~/.lca/config.toml` (R7). It lives with
/// the rest of the agent's data, not in the platform config directory -
/// `config_dir` stays what it always was, the `home-config` scope another
/// tool's logins resolve to.
pub fn config_file() -> PathBuf {
    data_dir().join("config.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    // Verifies: gh #626 item 4 - the temp directory's lifetime is the
    // session's. A switch replaces the owner (removing the previous session's
    // directory), and the last owner removes its own on drop; there is no
    // cleanup call at a switch site to forget.
    #[test]
    fn switching_sessions_does_not_leave_the_previous_temp_dir() {
        let data = std::env::temp_dir().join(format!("lca-temp-owner-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let temp = SessionTemp::new(&data, "first").expect("first temp");
        let first = temp.path();
        assert!(first.is_dir(), "the current session's dir exists");

        temp.swap(&data, "second").expect("swap");
        let second = temp.path();
        assert!(second.is_dir(), "the next session's dir exists");
        assert!(
            !first.exists(),
            "the previous session's temp dir is gone after the switch"
        );

        drop(temp);
        assert!(
            !second.exists(),
            "and the owner removes the session it still held"
        );
        let _ = std::fs::remove_dir_all(&data);
    }

    // Verifies: gh #66 - a missing key file is silent defaults; a broken
    // one is a loud string for the startup notice.
    #[test]
    fn a_missing_key_file_is_silent_and_a_broken_one_is_loud() {
        let dir = std::env::temp_dir().join(format!("lca-kb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let (map, err) = load_user_keybindings(&dir);
        assert!(map.is_empty() && err.is_none(), "absent file, absent error");
        std::fs::write(dir.join("keybindings.toml"), "app.clear = [\n").expect("write");
        let (map, err) = load_user_keybindings(&dir);
        assert!(map.is_empty(), "broken file binds nothing");
        assert!(
            err.as_deref().unwrap_or_default().contains("keybindings"),
            "and says so loud: {err:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
    fn open_dir_handle(path: &Path) -> std::fs::File {
        #[cfg(unix)]
        {
            std::fs::File::open(path).expect("open dir handle")
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt as _;
            // FILE_WRITE_ATTRIBUTES (0x0100) with FILE_FLAG_BACKUP_SEMANTICS
            // (0x0200_0000): a directory handle SetFileTime accepts.
            std::fs::OpenOptions::new()
                .access_mode(0x0100)
                .share_mode(0x7)
                .custom_flags(0x0200_0000)
                .open(path)
                .expect("open dir handle")
        }
    }

    fn acp_temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("lca-acp-temp-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("mkdir");
        root
    }

    // Verifies: gh #738 - owned and lockless stale ACP temp folders are removed
    // on the next start, while another process's live lock protects its folder.
    #[test]
    fn folders_of_a_gone_process_are_removed() {
        let root = acp_temp_root("gone");
        let data = root.join("data");
        let tmp = data.join("tmp");
        std::fs::create_dir_all(&tmp).expect("mkdir tmp");
        let gone_pid = std::process::id().saturating_add(7);
        let gone = tmp.join(format!("acp-{gone_pid}-100"));
        std::fs::create_dir_all(&gone).expect("mkdir gone");
        std::fs::write(tmp.join(format!("acp-{gone_pid}.lock")), "").expect("lock file");
        let ours = tmp.join(format!("acp-{}-101", std::process::id()));
        std::fs::create_dir_all(&ours).expect("mkdir ours");
        let keep = tmp.join("acp-not-a-session");
        std::fs::create_dir_all(&keep).expect("mkdir stray");
        let owner = claim_acp_temp(&data).expect("claim");
        assert!(!gone.exists(), "a gone process's folder is removed");
        assert!(!ours.exists(), "our own stale folder is removed");
        assert!(
            keep.exists(),
            "a name that is not an ACP folder is left alone"
        );
        drop(owner);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn folders_of_a_running_process_stay() {
        let root = acp_temp_root("running");
        let data = root.join("data");
        let tmp = data.join("tmp");
        std::fs::create_dir_all(&tmp).expect("mkdir tmp");
        let running_pid = std::process::id().saturating_add(9);
        let running = tmp.join(format!("acp-{running_pid}-100"));
        std::fs::create_dir_all(&running).expect("mkdir running");
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(tmp.join(format!("acp-{running_pid}.lock")))
            .expect("lock file");
        lock.try_lock().expect("hold the running lock");
        let owner = claim_acp_temp(&data).expect("claim");
        assert!(running.exists(), "a running process's folder stays");
        let probe = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(tmp.join(format!("acp-{running_pid}.lock")))
            .expect("probe lock file");
        assert!(matches!(
            probe.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        drop(probe);
        drop(owner);
        drop(lock);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_folder_without_a_lock_goes_after_a_day() {
        let root = acp_temp_root("old");
        let data = root.join("data");
        let tmp = data.join("tmp");
        std::fs::create_dir_all(&tmp).expect("mkdir tmp");
        let old_pid = std::process::id().saturating_add(11);
        let old = tmp.join(format!("acp-{old_pid}-100"));
        std::fs::create_dir_all(&old).expect("mkdir old");
        let file = open_dir_handle(&old);
        file.set_modified(
            std::time::SystemTime::now() - std::time::Duration::from_secs(25 * 60 * 60),
        )
        .expect("age folder");
        let young_pid = std::process::id().saturating_add(13);
        let young = tmp.join(format!("acp-{young_pid}-100"));
        std::fs::create_dir_all(&young).expect("mkdir young");
        let owner = claim_acp_temp(&data).expect("claim");
        assert!(!old.exists(), "a day-old lockless folder is removed");
        assert!(young.exists(), "a fresh lockless folder is left alone");
        drop(owner);
        let _ = std::fs::remove_dir_all(&root);
    }
}
