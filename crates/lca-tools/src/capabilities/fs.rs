//! The `fs` capability: scoped reads, writes, listing, and stats
//! (capability catalog, ADR-0005). Split from `mod.rs` for the workspace
//! file ceiling (gate 11).

use super::*;

/// Split a guest path into its parent text and final component, refusing an
/// empty last component, `.` and `..` (gh #791).
fn split_last_component(path: &str) -> Option<(&str, &str)> {
    let split = path.rfind(std::path::is_separator);
    let (parent, name) = match split {
        Some(at) => (&path[..at], &path[at + 1..]),
        None => ("", path),
    };
    if name.is_empty() || name == "." || name == ".." {
        return None;
    }
    Some((parent, name))
}

impl Capabilities {
    /// Read a file inside a granted scope.
    pub fn fs_read(&self, scope: &str, path: &str) -> Result<Vec<u8>, CapabilityError> {
        if !self.grants.fs_declared {
            return Err(self.undeclared("fs"));
        }
        let resolved = self.resolve(scope, path, false)?;
        crate::ops::refuse_special(&resolved)?;
        let bytes = std::fs::read(&resolved)?;
        // Gh #628: an extension's read is an observation like any other. It was
        // recorded in **neither** table before, so `fs_read` then `fs_write` on
        // the same file always failed as "never read".
        self.inner_freshness().observe(&resolved, &bytes);
        Ok(bytes)
    }

    /// The user's own say over a file an extension is about to change (gh #764).
    ///
    /// The grant covers the scope. It does not cover what the user forbade with a
    /// rule, a credential file, or a file that decides what LCA runs here. The
    /// extension's own folders (`private`, `temp`, `home-config`) are not asked about.
    fn admit_change(
        &self,
        scope: &str,
        path: &str,
        resolved: &Path,
    ) -> Result<(), CapabilityError> {
        if matches!(scope, "private" | "temp" | "home-config") {
            return Ok(());
        }
        let action = Action::WritePath {
            path: resolved.to_path_buf(),
        };
        let parameter = format!("{scope}:{path}");
        let refuse = |detail: String| {
            Err(self.refused("fs", &parameter, CapabilityError::Permission(detail)))
        };
        let root = std::fs::canonicalize(&self.project).unwrap_or_else(|_| self.project.clone());
        let asks = scope == "workspace"
            && (lca_permissions::sensitive::is_sensitive(resolved)
                || lca_permissions::sensitive::is_project_control_file(resolved, &root));
        if !asks {
            if lock(&self.store).rule_denied(&self.project, &action) {
                return refuse(format!("a permission rule denies writing {path}"));
            }
            return Ok(());
        }
        // The same gate a program start passes: the interface's own thread must not
        // wait for a question the interface has to show (gh #627).
        if crate::dialogs::dialogs_forbidden() {
            return refuse(crate::dialogs::LOOP_THREAD_DENIAL.to_string());
        }
        let mut prompt = lock(&self.prompt);
        match authorize(
            &self.store,
            &self.project,
            &action,
            self.proposals.as_ref(),
            &mut *prompt,
            None,
        ) {
            Ok(outcome) if outcome.allowed => Ok(()),
            Ok(outcome) if outcome.denied_by_rule => {
                refuse(format!("a permission rule denies writing {path}"))
            }
            Ok(_) => refuse(format!("the user declined writing {path}")),
            Err(err) => refuse(err.to_string()),
        }
    }

    /// Write a file inside a granted scope, creating its parent.
    ///
    /// **FR-TOOL-2 applies here too** (gh #436): when the operator turned on
    /// `tool.edit_requires_read`, an extension that overwrites an existing
    /// file must have seen its current contents this session - the same rule
    /// the built-in `edit` enforces. Without this, the staleness guard had a
    /// hole exactly one extension wide (`hash_edit`).
    pub fn fs_write(&self, scope: &str, path: &str, bytes: &[u8]) -> Result<(), CapabilityError> {
        if !self.grants.fs_declared {
            return Err(self.undeclared("fs"));
        }
        let resolved = self.resolve(scope, path, true)?;
        crate::paths::refuse_missing_colon(&resolved, cfg!(windows))
            .map_err(|err| CapabilityError::Invalid(err.to_string()))?;
        crate::ops::refuse_special(&resolved)?;
        self.admit_change(scope, path, &resolved)?;
        // A new file has nothing to be stale against, so only an overwrite is
        // gated; reading the target first also gives the check the bytes it
        // compares. Gh #628: the rule is the session tracker's, shared with the
        // built-in tools - this used to consult a process-global table the
        // built-in `edit` never wrote.
        let existing = std::fs::read(&resolved).ok();
        self.inner_freshness()
            .check(&resolved, existing.as_deref())
            .map_err(|_| CapabilityError::Permission(crate::freshness::stale_read_refusal(path)))?;
        if let Some(refusal) = crate::write::masked_overwrite(path, existing.as_deref(), bytes) {
            return Err(CapabilityError::Permission(refusal));
        }
        if let Some(parent) = resolved.parent() {
            std::fs::create_dir_all(parent)?;
        }
        crate::nofollow::write_no_follow(&resolved, bytes)?;
        // The write is itself an observation of the new contents, so a following
        // edit (built-in or extension) sees a fresh record (gh #628).
        self.inner_freshness().observe(&resolved, bytes);
        Ok(())
    }

    /// Delete one file or symbolic link inside a scope granted read-write
    /// (gh #223, gh #791).
    ///
    /// Same resolution and confinement as [`Self::fs_read`] and
    /// [`Self::fs_write`]: the state-directory exclusion, the root
    /// confinement and the deny-recording all apply, and a read-only grant
    /// refuses the write-shaped operation. The last component is not
    /// resolved: a link is removed itself, never its target. Directories are
    /// not removed; the OS refusal is returned as an `io` error. A missing
    /// path is `NotFound`.
    pub fn fs_delete(&self, scope: &str, path: &str) -> Result<(), CapabilityError> {
        if !self.grants.fs_declared {
            return Err(self.undeclared("fs"));
        }
        let (parent, name) = split_last_component(path).ok_or_else(|| {
            CapabilityError::Invalid(format!(
                "`{path}` does not name a file to delete (empty, `.` or `..`)"
            ))
        })?;
        let resolved_parent = self.resolve(scope, parent, true)?;
        let joined = resolved_parent.join(name);
        self.admit_change(scope, path, &joined)?;
        let meta = std::fs::symlink_metadata(&joined).map_err(CapabilityError::from)?;
        if meta.is_dir() {
            return Err(CapabilityError::Invalid(format!(
                "`{path}` is a directory; delete removes files only"
            )));
        }
        if let Ok(target) = std::fs::canonicalize(&joined)
            && target != joined
        {
            self.admit_change(scope, path, &target)?;
        }
        #[cfg(windows)]
        if meta.file_type().is_symlink()
            && std::os::windows::fs::FileTypeExt::is_symlink_dir(&meta.file_type())
        {
            return std::fs::remove_dir(&joined).map_err(CapabilityError::from);
        }
        std::fs::remove_file(&joined).map_err(CapabilityError::from)
    }

    /// Write a **new** file inside a granted scope, refusing to clobber
    /// (gh #344).
    ///
    /// [`Self::fs_write`] truncates whatever file is at the resolved path.
    /// That is right for a caller overwriting its own file and wrong for
    /// staging fresh content, where the resolved path could be a link
    /// planted inside the scope.
    /// This creates with `create_new` (a planted link is an error, never
    /// followed), owner-only `0600` on Unix, and non-executable.
    ///
    /// The scope check runs first and identically: this is the same
    /// `resolve` call, so the state-directory exclusion, the root
    /// confinement, and the deny-recording all apply.
    pub fn fs_write_new(
        &self,
        scope: &str,
        path: &str,
        bytes: &[u8],
    ) -> Result<(), CapabilityError> {
        if !self.grants.fs_declared {
            return Err(self.undeclared("fs"));
        }
        let resolved = self.resolve(scope, path, true)?;
        if let Some(parent) = resolved.parent() {
            std::fs::create_dir_all(parent)?;
            // Owner-only directory too (gh #344): the staged bytes are 0600,
            // but a group- or world-writable parent still lets a local user
            // create entries beside them (and the default umask gives 0775).
            // Tightening the directory this call created is the difference
            // between "the file is private" and "the staging area is private".
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
        }
        // Owner-only on Unix; `create_new` refuses an existing entry of any
        // kind, including a symlink, so nothing planted is ever written
        // through.
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&resolved).map_err(|err| {
            self.record(
                "fs",
                &format!("{scope}:{path}"),
                &format!("cannot stage: {err}"),
            );
            CapabilityError::Io(err.to_string())
        })?;
        std::io::Write::write_all(&mut file, bytes).map_err(|err| {
            self.record(
                "fs",
                &format!("{scope}:{path}"),
                &format!("cannot stage: {err}"),
            );
            CapabilityError::Io(err.to_string())
        })?;
        Ok(())
    }

    /// A granted scope's own root directory, when the scope is granted.
    ///
    /// A scope resolves *relative* guest paths, so a caller that needs to
    /// hand a real path back to the model (a staged file, gh #344) has to
    /// know where the scope actually points. The root is returned only for
    /// a scope in the granted set, and it is the host's configured root -
    /// never guest input.
    pub fn scope_root(&self, scope: &str) -> Option<PathBuf> {
        if !self.grants.fs_declared {
            return None;
        }
        self.grants
            .fs
            .iter()
            .any(|grant| grant.scope == scope)
            .then(|| self.roots.root_for(scope).map(Path::to_path_buf))
            .flatten()
    }

    /// List a directory inside a granted scope; sorted for determinism.
    pub fn fs_list(&self, scope: &str, path: &str) -> Result<Vec<String>, CapabilityError> {
        if !self.grants.fs_declared {
            return Err(self.undeclared("fs"));
        }
        let resolved = self.resolve(scope, path, false)?;
        let mut names: Vec<String> = std::fs::read_dir(resolved)?
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        Ok(names)
    }

    /// Stat a path inside a granted scope.
    pub fn fs_stat(&self, scope: &str, path: &str) -> Result<(bool, u64), CapabilityError> {
        if !self.grants.fs_declared {
            return Err(self.undeclared("fs"));
        }
        let resolved = self.resolve(scope, path, false)?;
        let meta = std::fs::metadata(resolved)?;
        Ok((meta.is_dir(), meta.len()))
    }

    /// Resolve a granted scope's own directory: the working directory for
    /// spawned programs must be a scope the extension can already see
    /// (capability catalog).
    pub(super) fn scope_dir(&self, scope: &str) -> Result<PathBuf, CapabilityError> {
        if !self.grants.fs_declared {
            return Err(self.undeclared("fs"));
        }
        self.resolve(scope, ".", false)
    }
}
