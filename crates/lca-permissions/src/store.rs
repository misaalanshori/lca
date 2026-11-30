//! The user grant store: one JSON file outside every project directory
//! (ADR-0006), its session-only counterpart, and the proposal vocabulary the
//! prompt seam and the store share.
//!
//! Split from `lib.rs` for gate 11; the types, their docs, the JSON schema and
//! the atomic-persistence behaviour are unchanged. `lib.rs` re-exports every
//! `pub` item named here.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::action::Action;
use crate::net::parse_net_pattern;
use crate::prompt::PermissionMode;
use crate::rules::RuleMatch;
pub use crate::rules::{RuleDecision, RuleScope, RuleSet, RuleView, wildcard_match};
use crate::sensitive;
use crate::shell;

/// A project's proposal set: pattern to human note.
pub type Proposals = BTreeMap<String, String>;

/// Session-only grants. Never serialized: a `GrantStore` lives for the
/// process, so these vanish when it exits.
#[derive(Debug, Default)]
pub(crate) struct SessionGrants {
    /// Canonical project keys trusted for this session.
    pub(crate) trust: BTreeSet<String>,
    /// Canonical project keys refused for this session (gh #80): the
    /// trust prompt does not fire here. Refusal never overrides trust;
    /// it only suppresses the ask.
    pub(crate) distrust: BTreeSet<String>,
    /// Rules attached for this session.
    rules: RuleSet,
    /// Ad hoc `net` grants for this process only (`--allow-host`), keyed by
    /// project like the persisted set. Never written to `path`, so the flag
    /// dies with the run that set it (gh #29, QA-004).
    net_patterns: BTreeMap<String, BTreeSet<String>>,
}

/// The difference between the approved proposal set and the project's
/// current one (FR-PERM-10).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProposalDiff {
    /// Proposals present now but never approved.
    pub added: Proposals,
    /// Proposals approved earlier but gone from the project now.
    pub removed: Proposals,
}

impl ProposalDiff {
    /// Whether anything changed.
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty()
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct StoreData {
    /// The format version this file was written with (gh #415).
    ///
    /// `default = "store_version"` covers a file written before the field
    /// existed; `Default` below covers a store that does not exist yet. Both
    /// answer the same number, so a *new* store is not written as `version: 0`
    /// (which is what the derived `Default` produced, making the field's own
    /// migration key read as "older than any format").
    #[serde(default = "store_version")]
    version: u32,
    /// Global rules, the user's defaults across every project.
    #[serde(default)]
    rules: RuleSet,
    #[serde(default)]
    projects: BTreeMap<String, ProjectEntry>,
}

impl Default for StoreData {
    fn default() -> Self {
        StoreData {
            version: store_version(),
            rules: RuleSet::default(),
            projects: BTreeMap::new(),
        }
    }
}

fn store_version() -> u32 {
    1
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ProjectEntry {
    #[serde(default)]
    trusted: bool,
    /// Patterns approved directly during sessions (decision: always).
    #[serde(default)]
    patterns: BTreeSet<String>,
    /// Patterns copied in from an approved proposal set; replaced wholesale
    /// when the set changes and the user approves the difference.
    #[serde(default)]
    proposal_patterns: BTreeSet<String>,
    /// The proposal set the user approved, for differencing.
    #[serde(default)]
    approved_proposals: Proposals,
    /// Hash of `approved_proposals` (FR-PERM-10).
    #[serde(default)]
    approved_hash: Option<String>,
    /// Per-project extension enablement (FR-PERM-19).
    #[serde(default)]
    extensions: BTreeMap<String, bool>,
    /// Ad hoc `net` grants attached when the host was named
    /// (FR-PERM-16, ADR-0022): host-pattern vocabulary only, never an
    /// fs path, never a bare wildcard.
    #[serde(default)]
    net_patterns: BTreeSet<String>,
    /// Project rules (allow/deny globs).
    #[serde(default)]
    rules: RuleSet,
}

/// The user grant store: one JSON file outside every project directory.
pub struct GrantStore {
    /// How prompts are answered this process (ADR-0042). Session state:
    /// the grant *file* never learns it, and losing it cannot loosen the
    /// deny-by-default posture.
    mode: PermissionMode,
    path: PathBuf,
    data: StoreData,
    /// Session-only grants (never written to `path`). `pub(crate)` so
    /// `trust.rs` can reach the distrust set and `prompt`-side code cannot;
    /// this is the reach the field had as a private field of the crate root.
    pub(crate) session: SessionGrants,
    /// Process-wide distrust (`-na`); never persisted, like the mode.
    pub(crate) force_untrusted: bool,
}

impl GrantStore {
    /// The mode prompts are answered in for this process (ADR-0042).
    pub fn permission_mode(&self) -> PermissionMode {
        self.mode
    }

    /// Set the mode for this process. Config decides it at startup; nothing
    /// persists it, and the default stays deny-by-default (`Ask`).
    pub fn set_permission_mode(&mut self, mode: PermissionMode) {
        self.mode = mode;
    }

    /// An empty in-memory store: grants nothing (NFR-13, deny by default).
    /// Used when the store file cannot be read, so the agent starts
    /// fail-closed rather than panicking.
    pub fn empty() -> GrantStore {
        GrantStore {
            mode: PermissionMode::default(),
            path: PathBuf::new(),
            data: StoreData::default(),
            session: SessionGrants::default(),
            force_untrusted: false,
        }
    }

    /// Open (or create) a store file.
    pub fn open(path: &Path) -> Result<GrantStore, Error> {
        let data = match std::fs::read_to_string(path) {
            Ok(text) => {
                serde_json::from_str::<StoreData>(&text).map_err(|source| Error::Corrupt {
                    path: path.to_path_buf(),
                    source,
                })?
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => StoreData::default(),
            Err(source) => {
                return Err(Error::Io {
                    path: path.to_path_buf(),
                    source,
                });
            }
        };
        Ok(GrantStore {
            mode: PermissionMode::default(),
            path: path.to_path_buf(),
            data,
            session: SessionGrants::default(),
            force_untrusted: false,
        })
    }

    /// The rule decision for one action: deny first, then allow, across
    /// session, project, and global scopes (ADR-0039).
    pub(crate) fn rule_decision(&self, project_dir: &Path, action: &Action) -> RuleMatch {
        let project_rules = self
            .data
            .projects
            .get(&canonical_key(project_dir))
            .map(|entry| &entry.rules);
        crate::rules::decide(
            &action.match_value(),
            &self.session.rules,
            project_rules,
            &self.data.rules,
        )
    }

    /// Add a rule at one scope (ADR-0039). Global/project rules persist;
    /// session rules do not.
    pub fn add_rule(
        &mut self,
        project_dir: &Path,
        scope: RuleScope,
        decision: RuleDecision,
        pattern: impl Into<String>,
    ) -> Result<(), Error> {
        let pattern = pattern.into();
        if pattern.trim().is_empty() {
            return Err(Error::Pattern("empty rule".to_string()));
        }
        let set = match scope {
            RuleScope::Session => &mut self.session.rules,
            RuleScope::Project => {
                &mut self
                    .data
                    .projects
                    .entry(canonical_key(project_dir))
                    .or_default()
                    .rules
            }
            RuleScope::Global => &mut self.data.rules,
        };
        match decision {
            RuleDecision::Allow => {
                set.allow.insert(pattern);
            }
            RuleDecision::Deny => {
                set.deny.insert(pattern);
            }
        }
        if scope == RuleScope::Session {
            Ok(())
        } else {
            self.save()
        }
    }

    /// Remove a rule at one scope. Returns whether it existed.
    pub fn remove_rule(
        &mut self,
        project_dir: &Path,
        scope: RuleScope,
        decision: RuleDecision,
        pattern: &str,
    ) -> Result<bool, Error> {
        let set = match scope {
            RuleScope::Session => &mut self.session.rules,
            RuleScope::Project => match self.data.projects.get_mut(&canonical_key(project_dir)) {
                Some(entry) => &mut entry.rules,
                None => return Ok(false),
            },
            RuleScope::Global => &mut self.data.rules,
        };
        let removed = match decision {
            RuleDecision::Allow => set.allow.remove(pattern),
            RuleDecision::Deny => set.deny.remove(pattern),
        };
        if !removed {
            return Ok(false);
        }
        if scope == RuleScope::Session {
            Ok(true)
        } else {
            self.save()?;
            Ok(true)
        }
    }

    /// Every rule visible for this project, session first.
    pub fn rules(&self, project_dir: &Path) -> Vec<RuleView> {
        let mut out = Vec::new();
        let mut push = |scope: RuleScope, set: &RuleSet| {
            for pattern in &set.deny {
                out.push(RuleView {
                    scope,
                    decision: RuleDecision::Deny,
                    pattern: pattern.clone(),
                });
            }
            for pattern in &set.allow {
                out.push(RuleView {
                    scope,
                    decision: RuleDecision::Allow,
                    pattern: pattern.clone(),
                });
            }
        };
        push(RuleScope::Session, &self.session.rules);
        if let Some(entry) = self.data.projects.get(&canonical_key(project_dir)) {
            push(RuleScope::Project, &entry.rules);
        }
        push(RuleScope::Global, &self.data.rules);
        out
    }

    /// Drop every session rule (not trust).
    pub fn clear_session_rules(&mut self) {
        self.session.rules = RuleSet::default();
    }

    /// Trust the project folder for this session only (never persisted).
    pub fn trust_for_session(&mut self, project_dir: &Path) {
        self.session.trust.insert(canonical_key(project_dir));
    }

    /// Whether the folder is trusted for this session.
    pub fn is_trusted_for_session(&self, project_dir: &Path) -> bool {
        self.session.trust.contains(&canonical_key(project_dir))
    }

    /// Whether the folder is trusted at all (persisted or session).
    /// Forced distrust (`-na`) denies both reads until lifted.
    pub fn is_trusted_here(&self, project_dir: &Path) -> bool {
        !self.force_untrusted
            && (self.is_trusted(project_dir) || self.is_trusted_for_session(project_dir))
    }

    /// Whether an action is already granted for this project: a rule, the
    /// folder's trust plus the workspace-scoped analyzer, or a stored pattern.
    pub fn is_allowed(&self, project_dir: &Path, action: &Action) -> bool {
        match self.rule_decision(project_dir, action) {
            RuleMatch::Deny => return false,
            RuleMatch::Allow => return true,
            RuleMatch::None => {}
        }
        if self.is_trusted_here(project_dir) {
            let root =
                std::fs::canonicalize(project_dir).unwrap_or_else(|_| project_dir.to_path_buf());
            let inside = |path: &Path| {
                let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
                path == root || path.starts_with(&root)
            };
            match action {
                Action::Shell { command, cwd } => {
                    if shell::workspace_scoped(command, cwd, project_dir) {
                        return true;
                    }
                }
                Action::WritePath { path } | Action::ReadPath { path } => {
                    // Gh #215: folder trust never covers credential
                    // filenames — a sensitive read falls through to the
                    // prompt (or yolo/log) below, even in-workspace.
                    if inside(path)
                        && !matches!(action, Action::ReadPath { .. }
                            if sensitive::is_sensitive(path))
                    {
                        return true;
                    }
                }
                Action::Net { .. } => {}
            }
        }
        let Some(entry) = self.data.projects.get(&canonical_key(project_dir)) else {
            return false;
        };
        match action {
            // The ad hoc `net` vocabulary is its own, host-shaped set
            // (ADR-0022); it never consults the shell/path wildcards.
            Action::Net { host } => entry
                .net_patterns
                .iter()
                .filter_map(|pattern| parse_net_pattern(pattern).ok())
                .any(|pattern| pattern.matches_host(host)),
            _ => {
                let value = action.match_value();
                entry
                    .patterns
                    .iter()
                    .chain(entry.proposal_patterns.iter())
                    .any(|pattern| wildcard_match(pattern, &value))
            }
        }
    }

    /// Whether a deny rule refuses this action (no prompt).
    pub fn rule_denied(&self, project_dir: &Path, action: &Action) -> bool {
        self.rule_decision(project_dir, action) == RuleMatch::Deny
    }

    /// Persist a directly approved pattern for this project (FR-PERM-8).
    pub fn approve_pattern(
        &mut self,
        project_dir: &Path,
        pattern: impl Into<String>,
    ) -> Result<(), Error> {
        let key = canonical_key(project_dir);
        self.data
            .projects
            .entry(key)
            .or_default()
            .patterns
            .insert(pattern.into());
        self.save()
    }

    /// Project trust state, stored here rather than in the project (FR-PERM-19).
    /// Forced distrust (`-na`) reads back denied until lifted.
    pub fn is_trusted(&self, project_dir: &Path) -> bool {
        !self.force_untrusted
            && self
                .data
                .projects
                .get(&canonical_key(project_dir))
                .is_some_and(|entry| entry.trusted)
    }

    /// Record trust state for this project (FR-PERM-19).
    pub fn set_trusted(&mut self, project_dir: &Path, trusted: bool) -> Result<(), Error> {
        self.data
            .projects
            .entry(canonical_key(project_dir))
            .or_default()
            .trusted = trusted;
        self.save()
    }

    /// Per-project extension enablement (FR-PERM-19).
    pub fn extension_enabled(&self, project_dir: &Path, name: &str) -> Option<bool> {
        self.data
            .projects
            .get(&canonical_key(project_dir))
            .and_then(|entry| entry.extensions.get(name).copied())
    }

    /// Record per-project extension enablement (FR-PERM-19).
    pub fn set_extension_enabled(
        &mut self,
        project_dir: &Path,
        name: &str,
        enabled: bool,
    ) -> Result<(), Error> {
        self.data
            .projects
            .entry(canonical_key(project_dir))
            .or_default()
            .extensions
            .insert(name.to_string(), enabled);
        self.save()
    }

    /// The extension names this project has explicitly disabled (FR-PROV-9).
    /// Used by the host-side skills merge so a disabled package's skill pack
    /// falls out with it, the same way its registered handle does.
    pub fn disabled_extensions(&self, project_dir: &Path) -> Vec<String> {
        self.data
            .projects
            .get(&canonical_key(project_dir))
            .map(|entry| {
                entry
                    .extensions
                    .iter()
                    .filter(|(_, enabled)| !**enabled)
                    .map(|(name, _)| name.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The ad hoc `net` patterns approved for this project, in the
    /// order the store lists them (FR-PERM-16's persistence; ADR-0022).
    /// A pattern that no longer parses is skipped rather than failing
    /// every later request over one corrupt line.
    /// The ad hoc `net` grants approved for this project: the persisted
    /// set (FR-PERM-16) plus any granted for this process only, so every
    /// reader - the live ad hoc check, the endpoint host check, the
    /// provider's startup snapshot - sees one truth (`--allow-host`).
    pub fn net_patterns(&self, project_dir: &Path) -> Vec<String> {
        let key = canonical_key(project_dir);
        let mut patterns: Vec<String> = self
            .data
            .projects
            .get(&key)
            .map(|entry| {
                entry
                    .net_patterns
                    .iter()
                    .filter(|pattern| parse_net_pattern(pattern).is_ok())
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        if let Some(session) = self.session.net_patterns.get(&key) {
            for pattern in session {
                if parse_net_pattern(pattern).is_ok() && !patterns.contains(pattern) {
                    patterns.push(pattern.clone());
                }
            }
        }
        patterns
    }

    /// Attach an ad hoc `net` grant for this process only: `--allow-host`
    /// is a one-run grant, so it joins the session set and never reaches
    /// `path` (gh #29, QA-004). The pattern is validated with the same
    /// vocabulary the persisted grant uses.
    pub fn attach_session_net_pattern(
        &mut self,
        project_dir: &Path,
        pattern: &str,
    ) -> Result<(), Error> {
        parse_net_pattern(pattern).map_err(|err| Error::Pattern(err.to_string()))?;
        self.session
            .net_patterns
            .entry(canonical_key(project_dir))
            .or_default()
            .insert(pattern.to_string());
        Ok(())
    }

    /// Whether `pattern` is granted for this process only (`--allow-host`),
    /// which is what the consent check records rather than re-persists.
    pub fn session_net_pattern(&self, project_dir: &Path, pattern: &str) -> bool {
        self.session
            .net_patterns
            .get(&canonical_key(project_dir))
            .is_some_and(|patterns| patterns.contains(pattern))
    }

    /// Record one ad hoc `net` grant for this project (FR-PERM-16).
    pub fn approve_net_pattern(&mut self, project_dir: &Path, pattern: &str) -> Result<(), Error> {
        parse_net_pattern(pattern).map_err(|err| Error::Pattern(err.to_string()))?;
        self.data
            .projects
            .entry(canonical_key(project_dir))
            .or_default()
            .net_patterns
            .insert(pattern.to_string());
        self.save()
    }

    // --- the grants view's read/write surface (S8) ------------------------

    /// The ad hoc patterns approved for this project (S8's revocable group).
    pub fn patterns(&self, project_dir: &Path) -> Vec<String> {
        self.data
            .projects
            .get(&canonical_key(project_dir))
            .map(|entry| entry.patterns.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// The patterns copied in from an approved proposal set (S8): shown as
    /// install consent, edited only by re-approving the whole set.
    pub fn proposal_patterns(&self, project_dir: &Path) -> Vec<String> {
        self.data
            .projects
            .get(&canonical_key(project_dir))
            .map(|entry| entry.proposal_patterns.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// The project's extension enablement as `(name, enabled)` pairs, the
    /// install-consent group's data (S8).
    pub fn extensions(&self, project_dir: &Path) -> Vec<(String, bool)> {
        self.data
            .projects
            .get(&canonical_key(project_dir))
            .map(|entry| {
                entry
                    .extensions
                    .iter()
                    .map(|(name, enabled)| (name.clone(), *enabled))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Remove one ad hoc pattern (the grants view's revoke path, S8).
    pub fn revoke_pattern(&mut self, project_dir: &Path, pattern: &str) -> Result<(), Error> {
        self.data
            .projects
            .entry(canonical_key(project_dir))
            .or_default()
            .patterns
            .remove(pattern);
        self.save()
    }

    /// Remove one ad hoc `net` pattern (the grants view's revoke path, S8).
    pub fn revoke_net_pattern(&mut self, project_dir: &Path, pattern: &str) -> Result<(), Error> {
        self.data
            .projects
            .entry(canonical_key(project_dir))
            .or_default()
            .net_patterns
            .remove(pattern);
        self.save()
    }

    /// Difference between the project's proposals and the approved set
    /// (FR-PERM-10).
    pub fn proposal_diff(&self, project_dir: &Path, proposals: &Proposals) -> ProposalDiff {
        let key = canonical_key(project_dir);
        let entry = self.data.projects.get(&key);
        // ADR-0006: the hash of the approved set is the change detector. A
        // match means nothing changed, so no prompt is needed; only a
        // mismatch computes the difference to show.
        let hash = proposal_hash(proposals);
        if let Some(entry) = entry
            && entry.approved_hash.as_deref() == Some(hash.as_str())
        {
            return ProposalDiff::default();
        }
        let approved = entry
            .map(|entry| entry.approved_proposals.clone())
            .unwrap_or_default();
        ProposalDiff {
            added: proposals
                .iter()
                .filter(|(pattern, note)| approved.get(pattern.as_str()) != Some(*note))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            removed: approved
                .iter()
                .filter(|(pattern, _)| !proposals.contains_key(pattern.as_str()))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        }
    }

    /// Apply an approved proposal set: its patterns become grants and the
    /// snapshot updates so the next change prompts with a fresh difference.
    pub fn apply_proposals(
        &mut self,
        project_dir: &Path,
        proposals: &Proposals,
    ) -> Result<(), Error> {
        let key = canonical_key(project_dir);
        let entry = self.data.projects.entry(key).or_default();
        entry.approved_proposals = proposals.clone();
        entry.approved_hash = Some(proposal_hash(proposals));
        entry.proposal_patterns = proposals.keys().cloned().collect();
        self.save()
    }

    /// Persist an extension's project-specific enablement change.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] naming the path when the directory, the temp file, or the
    /// rename fails, or when the store cannot be serialized (a `serde_json::Value`
    /// serializes infallibly in practice, but reporting it beats a panic).
    pub fn save(&mut self) -> Result<(), Error> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| Error::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let bytes = serde_json::to_vec_pretty(&self.data).map_err(|err| Error::Io {
            path: self.path.clone(),
            source: std::io::Error::other(err),
        })?;
        let temp = self.path.with_extension("json.tmp");
        {
            let mut file = std::fs::File::create(&temp).map_err(|source| Error::Io {
                path: temp.clone(),
                source,
            })?;
            file.write_all(&bytes).map_err(|source| Error::Io {
                path: temp.clone(),
                source,
            })?;
            file.flush().map_err(|source| Error::Io {
                path: temp.clone(),
                source,
            })?;
        }
        std::fs::rename(&temp, &self.path).map_err(|source| Error::Io {
            path: self.path.clone(),
            source,
        })
    }
}

/// Canonical key for a project: the working copy's canonical path
/// (ADR-0006: two checkouts are two projects).
pub fn canonical_key(project_dir: &Path) -> String {
    std::fs::canonicalize(project_dir)
        .unwrap_or_else(|_| project_dir.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

/// Hash of a proposal set: any single-byte change re-prompts (ADR-0006).
pub fn proposal_hash(proposals: &Proposals) -> String {
    let mut hasher = Sha256::new();
    for (pattern, note) in proposals {
        hasher.update(pattern.as_bytes());
        hasher.update([0]);
        hasher.update(note.as_bytes());
        hasher.update([0xff]);
    }
    format!("{:x}", hasher.finalize())
}

/// Errors this crate returns.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Filesystem failure with the path involved.
    #[error("grant store I/O error at {path}: {source}")]
    Io {
        /// The path.
        path: PathBuf,
        /// The underlying error.
        #[source]
        source: std::io::Error,
    },
    /// The store file exists but does not parse; refusing to overwrite it.
    #[error("grant store {path} is corrupt: {source}")]
    Corrupt {
        /// The path.
        path: PathBuf,
        /// The underlying parse error.
        #[source]
        source: serde_json::Error,
    },
    /// A pattern value failed validation.
    #[error("invalid pattern: {0}")]
    Pattern(String),
}
