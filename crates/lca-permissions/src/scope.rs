//! The `fs` capability's scope vocabulary and path resolution (ADR-0005,
//! the capability catalog's `fs` section): what a manifest may name, what
//! the host may grant beyond it, and how a resolved path is checked against
//! a scope - including the symlink and parent-traversal refusals.
//!
//! Split out of `lib.rs`, which held it from the ADR-0005 work onward; the
//! move is structural only, every item keeps its name and path through the
//! crate-root re-export.

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};

/// The fixed scope vocabulary a manifest may name (ADR-0005). The manifest
/// names a scope and a mode; it never carries a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FsMode {
    /// Read-only access to the scope.
    Read,
    /// Read and write access.
    ReadWrite,
}

/// Why a scope resolution was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeViolationKind {
    /// The scope name is not in the vocabulary.
    UnknownScope,
    /// The scope is in the vocabulary but not in the granted set
    /// (deny by default, NFR-13).
    NotGranted,
    /// The grant's mode does not cover this operation.
    ModeRefused,
    /// The resolution left the scope (FR-PERM-12): traversal, absolute
    /// path, or a symlink out.
    Escape,
    /// The resolution would enter the agent's own state directory, where
    /// sessions, the extension tree, and the credential store live
    /// (capability catalog, platform notes).
    StateDirectory,
}

/// The `oauth` capability's manifest parameters (capability catalog:
/// `redirect_path`, and `timeout_seconds` defaulting to300).
#[derive(Debug, Clone)]
pub struct OAuthSettings {
    /// The redirect path the authorization server may use.
    pub redirect_path: String,
    /// Seconds to wait for the loopback callback.
    pub timeout_seconds: u64,
}

/// The `serve-http` capability's manifest parameters (ADR-0049).
///
/// There is no address field, and that is the whole point: the listener
/// binds `127.0.0.1` because the host chose to, never because a manifest
/// asked it to. A manifest that could name a routable address would be a
/// different capability with a different consent.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ServeHttpSettings {
    /// The path prefix the extension answered for, as declared. Phase A
    /// gives every granted extension the whole of its own namespace, so
    /// this is `/` unless a future phase narrows it; it exists now so the
    /// consent line can name what the extension claimed.
    pub path_prefix: String,
    /// Whether the extension asked to receive WebSocket upgrades, which
    /// this phase refuses cleanly rather than bridging (ADR-0049 names the
    /// deferral). Declaring it is honest about intent even while the
    /// answer is "not yet".
    pub websocket: bool,
}

/// Why a `[capabilities.serve-http]` declaration was refused (gh #558).
///
/// A mount point has two rules, and both are checked by
/// [`ServeHttpSettings::parse`]: a prefix is concatenated onto the extension's
/// namespace, so it must start with `/` and must not walk (`..`). The rules
/// live in `parse` and nowhere else, so the error is the type that says which
/// one an author broke - and it is a type rather than a `String` because this
/// is a library API (coding standards).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ServeHttpError {
    /// The prefix does not start with `/`.
    #[error("`{prefix}` must start with `/`")]
    MissingLeadingSlash {
        /// The prefix as declared.
        prefix: String,
    },
    /// The prefix contains `..`, so it is a path rather than a mount point.
    #[error("`{prefix}` may not contain `..`; a prefix is a mount point, not a path")]
    ParentTraversal {
        /// The prefix as declared.
        prefix: String,
    },
}

impl ServeHttpSettings {
    /// Parse the manifest's `[capabilities.serve-http]` table.
    ///
    /// `path_prefix` must start with `/` and must not be empty: a prefix is
    /// concatenated onto the namespace, and an empty one would make
    /// `/<session>/<ext>` and `/<session>/<ext>/` two different routes for
    /// the same thing.
    ///
    /// # Errors
    ///
    /// [`ServeHttpError::MissingLeadingSlash`] or
    /// [`ServeHttpError::ParentTraversal`], naming the prefix as declared. The
    /// rendered text is the message this function has always produced - a user
    /// reads it through `LoadError::InvalidManifest`.
    pub fn parse(path_prefix: &str, websocket: bool) -> Result<ServeHttpSettings, ServeHttpError> {
        if !path_prefix.starts_with('/') {
            return Err(ServeHttpError::MissingLeadingSlash {
                prefix: path_prefix.to_string(),
            });
        }
        if path_prefix.contains("..") {
            return Err(ServeHttpError::ParentTraversal {
                prefix: path_prefix.to_string(),
            });
        }
        Ok(ServeHttpSettings {
            path_prefix: path_prefix.to_string(),
            websocket,
        })
    }
}

/// One granted scope: a vocabulary name plus a mode (the manifest's
/// `capabilities.fs` entry, as approved).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeGrant {
    /// Which scope.
    pub scope: &'static str,
    /// What may be done there.
    pub mode: FsMode,
}

impl ScopeGrant {
    /// Parse a manifest entry against the vocabulary.
    pub fn parse(name: &str, mode: FsMode) -> Result<ScopeGrant, ScopeViolationKind> {
        match name {
            "workspace" | "private" | "home-config" | "temp" => Ok(ScopeGrant {
                scope: match name {
                    "workspace" => "workspace",
                    "private" => "private",
                    "home-config" => "home-config",
                    _ => "temp",
                },
                mode,
            }),
            _ => Err(ScopeViolationKind::UnknownScope),
        }
    }

    /// The `workspace` scope (gh #556): a known name in a fixed vocabulary, so
    /// this cannot fail - the parser above exists for names that arrive as data.
    #[must_use]
    pub fn workspace(mode: FsMode) -> ScopeGrant {
        ScopeGrant {
            scope: "workspace",
            mode,
        }
    }

    /// The `temp` scope, for staged payloads (gh #344).
    #[must_use]
    pub fn temp(mode: FsMode) -> ScopeGrant {
        ScopeGrant {
            scope: "temp",
            mode,
        }
    }
}

/// One user-attached path grant (gh #5): an exact file or directory attached
/// to one extension under a scope name of the user's choosing, with a mode.
///
/// Unlike [`ScopeGrant`], whose name comes from the fixed ADR-0005 vocabulary,
/// an ad hoc grant's scope name and host path are both chosen by the user
/// through `lca ext grant-path` and persisted in the per-project grant store.
/// A manifest can never produce one: it can only declare `fs` (possibly with
/// no fixed scopes), and the user decides what path, if any, the extension
/// may reach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsPathGrant {
    /// The scope name the guest passes to `lca:host/fs`.
    pub scope: String,
    /// Canonical absolute path of the attached file or directory.
    pub path: PathBuf,
    /// Read or read-write.
    pub mode: FsMode,
}

/// Whether `name` is one of the four fixed manifest scopes.
#[must_use]
pub fn is_fixed_scope_name(name: &str) -> bool {
    matches!(name, "workspace" | "private" | "home-config" | "temp")
}

/// Whether `name` is a legal ad hoc path-grant scope name (gh #5): 1-32 ASCII
/// letters, digits, `-`, or `_`, starting and ending with a letter or digit,
/// and not one of the four fixed vocabulary names.
#[must_use]
pub fn valid_path_scope_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 32 || is_fixed_scope_name(name) {
        return false;
    }
    let bytes = name.as_bytes();
    let edge = |byte: &u8| byte.is_ascii_alphanumeric();
    edge(&bytes[0])
        && edge(&bytes[bytes.len() - 1])
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// A refused resolution, carrying enough detail to record the attempt
/// (capability catalog: path-escape attempts are recorded separately).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeViolation {
    /// Why it was refused.
    pub kind: ScopeViolationKind,
    /// The scope the guest named.
    pub scope: String,
    /// The path the guest supplied.
    pub path: String,
}

impl std::fmt::Display for ScopeViolation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let why = match self.kind {
            ScopeViolationKind::UnknownScope => "unknown scope name",
            ScopeViolationKind::NotGranted => "scope not granted",
            ScopeViolationKind::ModeRefused => "grant mode refuses this operation",
            ScopeViolationKind::Escape => "resolution left the scope",
            ScopeViolationKind::StateDirectory => "resolution enters the agent state directory",
        };
        write!(
            f,
            "fs scope `{}` refused path `{}`: {why}",
            self.scope, self.path
        )
    }
}

impl std::error::Error for ScopeViolation {}

/// Where each vocabulary scope resolves (capability catalog's `fs` table).
#[derive(Debug, Clone)]
pub struct ScopeRoots {
    /// The project root the agent was opened in.
    pub workspace: PathBuf,
    /// A per-extension directory under the user data directory.
    pub private: PathBuf,
    /// The platform configuration directory.
    pub home_config: PathBuf,
    /// A per-session temporary directory.
    pub temp: PathBuf,
    /// The agent's own state directory: sessions, extension tree,
    /// credential store. Refused under every scope.
    pub state_dir: PathBuf,
}

impl ScopeRoots {
    /// The configured directory a scope resolves against, when the name is
    /// in the vocabulary. Public because a caller that stages a file and
    /// hands the path onward (gh #344) must name the real location; the
    /// root is always the host's own configuration, never guest input.
    pub fn root_for(&self, scope: &str) -> Option<&Path> {
        match scope {
            "workspace" => Some(&self.workspace),
            "private" => Some(&self.private),
            "home-config" => Some(&self.home_config),
            "temp" => Some(&self.temp),
            _ => None,
        }
    }

    /// Resolve a guest-supplied path inside a granted fixed scope.
    ///
    /// `write` requests a write; a `read` grant refuses it. The resolution
    /// is canonical as far as the deepest existing ancestor, so parent
    /// traversal and symlinks (including one created after the grant) are
    /// caught before anything opens (FR-PERM-12), and the state directory
    /// is refused under every fixed scope except `private` and `temp`.
    pub fn resolve(
        &self,
        grants: &[ScopeGrant],
        scope: &str,
        rel: &str,
        write: bool,
    ) -> Result<PathBuf, ScopeViolation> {
        self.resolve_with_adhoc(grants, &[], scope, rel, write)
    }

    /// Resolve a guest-supplied path against the fixed scopes plus the
    /// user-attached path grants (gh #5).
    ///
    /// An ad hoc grant resolves against its own attached root with the same
    /// canonicalization, mode check, and root confinement as a fixed scope.
    /// **The state-directory refusal deliberately does not apply to an ad hoc
    /// grant**: an attached path is the user's explicit choice, and an
    /// attachment inside the state directory (for example `<data>/sessions`)
    /// is the only way such content becomes reachable. A path that leaves the
    /// attached root - including through a symlink into the state directory -
    /// still fails the root confinement check. Fixed scopes keep the state
    /// refusal (except `private` and `temp`, whose roots live there and are
    /// confined to themselves).
    pub fn resolve_with_adhoc(
        &self,
        grants: &[ScopeGrant],
        adhoc: &[FsPathGrant],
        scope: &str,
        rel: &str,
        write: bool,
    ) -> Result<PathBuf, ScopeViolation> {
        let violation = |kind: ScopeViolationKind| ScopeViolation {
            kind,
            scope: scope.to_string(),
            path: rel.to_string(),
        };

        let (root, mode, is_adhoc) = if let Some(root) = self.root_for(scope) {
            let grant = grants
                .iter()
                .find(|grant| grant.scope == scope)
                .ok_or_else(|| violation(ScopeViolationKind::NotGranted))?;
            (root.to_path_buf(), grant.mode, false)
        } else if let Some(grant) = adhoc.iter().find(|grant| grant.scope == scope) {
            (grant.path.clone(), grant.mode, true)
        } else {
            return Err(violation(ScopeViolationKind::UnknownScope));
        };
        if write && mode == FsMode::Read {
            return Err(violation(ScopeViolationKind::ModeRefused));
        }
        if rel.contains('\0') || Path::new(rel).is_absolute() {
            return Err(violation(ScopeViolationKind::Escape));
        }

        let joined = root.join(rel);
        let resolved = canonicalize_deepest(&joined);

        let canonical_root = std::fs::canonicalize(&root).unwrap_or_else(|_| root.to_path_buf());
        let canonical_state =
            std::fs::canonicalize(&self.state_dir).unwrap_or_else(|_| self.state_dir.clone());
        // The state-directory exclusion protects the sessions, the extension
        // tree, and the credential store from every fixed scope except the two
        // whose own roots live under the state directory and are confined by
        // the `starts_with(root)` check below:
        //
        // - `private` is `<data>/private/<name>` (ADR-0005). Excluding all of
        //   the state directory made it unusable.
        // - `temp` is `<data>/tmp/<session>` (FR-SESS-8 puts temp under the
        //   data home, and the capability catalog documents it as "a
        //   per-session temporary directory, removed at exit"). Excluding the
        //   state directory made it unusable in the same way - and because the
        //   scope tests used sibling `tmp`/`data` roots, nothing caught it
        //   until gh #344 tried to stage through it.
        //
        // An ad hoc grant is the user's explicit attachment of one exact path;
        // when that path lies inside the state directory the attached root is
        // the grant, and the root check below keeps everything outside it out.
        if !is_adhoc
            && scope != "private"
            && scope != "temp"
            && resolved.starts_with(&canonical_state)
        {
            return Err(violation(ScopeViolationKind::StateDirectory));
        }
        if !resolved.starts_with(&canonical_root) {
            return Err(violation(ScopeViolationKind::Escape));
        }
        Ok(resolved)
    }
}

/// Canonicalize as far as the path exists, expanding every symlink met on
/// the way, then re-append the not-yet-existing tail folded lexically. A
/// dangling link is expanded through `read_link`, so a link planted after
/// the grant still reveals where it points (capability catalog:
/// symlink-after-grant).
///
/// The final fold is what closes the tail-`..` hole (gh #346): the earlier
/// version re-appended the tail verbatim, so `<root>/newdir/../../evil` with
/// `newdir` missing came back as `<root>/newdir/../../evil`, which
/// `Path::starts_with` (component-wise, never folding `..`) read as inside.
/// Folding only affects the non-existent tail - the canonical prefix never
/// contains `..` - and the direction is free: it can over-refuse a `..` that
/// crosses a symlink, which the analyzer's contract accepts ("a false review
/// costs one prompt").
///
/// A fold can uncover a link that nobody has looked at yet:
/// `missing/../link/x` folds to `link/x`, so the resolver runs again after
/// every fold (gh #758).
/// ponytail: symlink expansion is capped at 40 hops; a loop degrades to
/// the pop path below rather than hanging.
pub fn canonicalize_deepest(path: &Path) -> PathBuf {
    let mut expansions = 0usize;
    let mut current = path.to_path_buf();
    loop {
        let (resolved, folded) = resolve_existing(&current, &mut expansions);
        // Folding `missing/../link/x` uncovers `link`, which nobody has looked at yet.
        if !folded {
            return resolved;
        }
        current = resolved;
    }
}

/// The most links one resolution expands by hand. A loop stops here.
const MAX_LINK_EXPANSIONS: usize = 40;

/// One pass. The flag is true when the part that does not exist held a `..`.
fn resolve_existing(path: &Path, expansions: &mut usize) -> (PathBuf, bool) {
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut current = path.to_path_buf();
    loop {
        if let Ok(canonical) = std::fs::canonicalize(&current) {
            let mut out = canonical;
            for part in tail.iter().rev() {
                out.push(part);
            }
            let folded = tail.iter().any(|part| part.as_os_str() == "..");
            return (lexical_normalize(&out), folded);
        }
        let is_symlink = std::fs::symlink_metadata(&current)
            .map(|meta| meta.file_type().is_symlink())
            .unwrap_or(false);
        if is_symlink
            && *expansions < MAX_LINK_EXPANSIONS
            && let Ok(link) = std::fs::read_link(&current)
        {
            let mut expanded = if link.is_absolute() {
                link.clone()
            } else {
                current
                    .parent()
                    .map(|parent| parent.join(&link))
                    .unwrap_or_else(|| link.clone())
            };
            for part in tail.iter().rev() {
                expanded.push(part);
            }
            current = expanded;
            tail.clear();
            *expansions += 1;
            continue;
        }
        // `Path::file_name` is `None` for a trailing `..`/`.` component, so
        // take the last component from `components()` instead: the walk must
        // keep popping past `..` to reach an ancestor it can canonicalize
        // (gh #346 review: with `file_name` the walk stopped at `..` and
        // returned a path still under the un-canonical, possibly symlinked
        // root).
        match (current.components().next_back(), current.parent()) {
            (Some(component), Some(parent)) => {
                tail.push(component.as_os_str().to_os_string());
                current = parent.to_path_buf();
            }
            _ => {
                let mut out = current;
                for part in tail.iter().rev() {
                    out.push(part);
                }
                let folded = tail.iter().any(|part| part.as_os_str() == "..");
                return (lexical_normalize(&out), folded);
            }
        }
    }
}

/// Normalize `.`/`..` lexically (a non-existent path cannot be canonicalized).
/// Shared with `shell::path_ok` (gh #346): one implementation, no duplication.
pub(crate) fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

impl From<ScopeViolation> for lca_protocol::CapabilityError {
    fn from(violation: ScopeViolation) -> lca_protocol::CapabilityError {
        match violation.kind {
            ScopeViolationKind::NotGranted | ScopeViolationKind::UnknownScope => {
                lca_protocol::CapabilityError::NotGranted(violation.to_string())
            }
            _ => lca_protocol::CapabilityError::Permission(violation.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    // The tail-`..` fold is exercised through `ScopeRoots::resolve` in
    // `tests/scopes.rs`; this pins the helper's own contract on a
    // symlinked root, which is exactly where the walk used to stop early
    // (CI caught it on macOS, whose `/tmp` is a symlink).
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_folded_parent_dir_that_uncovers_a_link_is_resolved_again() {
        let root = lca_testkit::scratch_path("lca-scope-fold-link");
        let _ = std::fs::remove_dir_all(&root);
        let ws = root.join("ws");
        let outside = root.join("outside");
        std::fs::create_dir_all(&ws).expect("mkdir");
        std::fs::create_dir_all(&outside).expect("mkdir");
        std::os::unix::fs::symlink(&outside, ws.join("link")).expect("symlink");
        let canonical_outside = std::fs::canonicalize(&outside).expect("canonical");
        assert_eq!(
            canonicalize_deepest(&ws.join("missing/../link/x")),
            canonical_outside.join("x")
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_trailing_parent_dir_in_a_missing_tail_folds_to_the_canonical_base() {
        let root = lca_testkit::scratch_path("lca-scope-helper");
        let _ = std::fs::remove_dir_all(&root);
        let ws = root.join("ws");
        std::fs::create_dir_all(&ws).expect("mkdir");
        let canonical_ws = std::fs::canonicalize(&ws).expect("canonical ws");

        // `.`/`..` round-trips to the canonical base: before the fix the
        // walk stopped at the `..` (its `file_name()` is `None`) and never
        // canonicalized the base itself.
        let folded = canonicalize_deepest(&ws.join("src/../src/main.rs"));
        assert_eq!(folded, canonical_ws.join("src/main.rs"));

        // A `..` that escapes the base still lands outside it.
        let escaped = canonicalize_deepest(&ws.join("newdir/../../evil"));
        assert!(!escaped.starts_with(&canonical_ws), "got {escaped:?}");

        let _ = std::fs::remove_dir_all(&root);
    }
}
