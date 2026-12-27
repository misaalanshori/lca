//! The user grant store: one JSON file outside every project directory
//! (ADR-0006), its session-only counterpart, and the proposal vocabulary the
//! prompt seam and the store share.
//!
//! Split from `lib.rs` for gate 11; the types, their docs, the JSON schema and
//! the atomic-persistence behaviour are unchanged. `lib.rs` re-exports every
//! `pub` item named here.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::action::Action;
use crate::net::parse_net_pattern;
use crate::prompt::PermissionMode;
use crate::rules::RuleMatch;
pub use crate::rules::{RuleDecision, RuleScope, RuleSet, RuleView};
use crate::sensitive;
use crate::shell;

/// A project's proposal set: pattern to human note.
pub type Proposals = BTreeMap<String, String>;

/// Session-only grants. Never serialized: a `GrantStore` lives for the
/// process, so these vanish when it exits.
#[derive(Debug, Default)]
pub(crate) struct SessionGrants {
    /// Canonical project keys with a session trust answer, at most one state
    /// each (gh #630: a trust and a refusal can no longer both stand, so the
    /// later answer wins and a refusal outranks a trust given before it).
    pub(crate) trust: std::collections::BTreeMap<String, crate::trust::ProjectTrust>,
    /// Rules attached for this session.
    rules: RuleSet,
    /// Ad hoc `net` grants for this process only (`--allow-host`), keyed by
    /// project like the persisted set. Never written to `path`, so the flag
    /// dies with the run that set it (gh #29, QA-004).
    pub(crate) net_patterns: BTreeMap<String, BTreeSet<String>>,
    /// Hosts opened for one piece of work after an automatic approval
    /// (gh #717), keyed by project then host with a lease count.
    pub(crate) leased: BTreeMap<String, BTreeMap<String, usize>>,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct StoreData {
    /// The format version this file was written with (gh #415).
    ///
    /// `default = "store_version"` covers a file written before the field
    /// existed; `Default` below covers a store that does not exist yet. Both
    /// answer the same number, so a *new* store is not written as `version: 0`
    /// (which is what the derived `Default` produced, making the field's own
    /// migration key read as "older than any format").
    #[serde(default = "store_version")]
    pub(crate) version: u32,
    /// Global rules, the user's defaults across every project.
    #[serde(default)]
    rules: RuleSet,
    /// Global ad hoc `net` patterns (`public-sites` for "allow all public
    /// sites everywhere", gh #777). Absent in older files; skipped when empty
    /// so a store that never uses it is byte-identical to v0.7.0's.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(crate) net_patterns: BTreeSet<String>,
    #[serde(default)]
    pub(crate) projects: BTreeMap<String, ProjectEntry>,
}

impl Default for StoreData {
    fn default() -> Self {
        StoreData {
            version: store_version(),
            rules: RuleSet::default(),
            net_patterns: BTreeSet::new(),
            projects: BTreeMap::new(),
        }
    }
}

/// The format this build writes.
///
/// Version 2 added the verb to a stored rule (gh #630): `{"verb": "read",
/// "pattern": "*.py"}`. A **version-1** file's bare strings still parse - they
/// load as rules with no verb, which is what they were - so nothing is dropped
/// and nothing is rewritten behind the user's back. An *older* LCA reading a
/// version-2 file cannot parse the objects and refuses the file (fail-closed:
/// no grants), which is why the number moves with the shape.
fn store_version() -> u32 {
    2
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct ProjectEntry {
    #[serde(default)]
    trusted: bool,
    /// Actions approved with "Always", each with its kind (gh #630) and its
    /// exact text. Compared for equality, never as a glob (gh #757). A bare
    /// string from a version-1 store has no verb and admits only reads
    /// ([`crate::rules::ScopedRule::admits`]).
    #[serde(default)]
    patterns: BTreeSet<crate::rules::ScopedRule>,
    /// Patterns copied in from an approved proposal set; replaced wholesale
    /// when the set changes and the user approves the difference.
    ///
    /// The one bucket with no verb, deliberately: the project file proposes
    /// globs with a note each, the user approves the whole set after reading the
    /// difference, and the set is the decision. Giving each proposed glob a kind
    /// would need a syntax the project file does not have, and guessing one
    /// would break every existing proposal set (`cargo *` is a command,
    /// `data/*.csv` is a path, and nothing in the text says which).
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
    pub(crate) net_patterns: BTreeSet<String>,
    /// Ad hoc filesystem path grants attached by the user (gh #5): keyed by
    /// extension name, then by the guest-facing scope name, each naming one
    /// exact canonical path and its mode. Absent in older stores and never
    /// produced from a manifest.
    #[serde(default)]
    fs_paths: BTreeMap<String, BTreeMap<String, StoredFsPathGrant>>,
    /// Project rules (allow/deny globs).
    #[serde(default)]
    rules: RuleSet,
}

/// One persisted ad hoc filesystem path grant (gh #5): the canonical path and
/// its mode as stored in `grants.json`. Read back through
/// [`GrantStore::fs_path_grants`], which parses the mode and skips an entry
/// that no longer parses rather than failing every later call over one corrupt
/// line (the same rule the ad hoc net patterns follow).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct StoredFsPathGrant {
    /// Canonical absolute path of the attached file or directory.
    path: String,
    /// `read` or `read-write`.
    mode: String,
}

/// The user grant store: one JSON file outside every project directory.
pub struct GrantStore {
    /// How prompts are answered this process (ADR-0042). Session state:
    /// the grant *file* never learns it, and losing it cannot loosen the
    /// deny-by-default posture.
    mode: PermissionMode,
    /// Which shell runs commands, when the front end has resolved one
    /// (gh #756). Process state; never saved.
    shell: Option<shell::Reading>,
    path: PathBuf,
    pub(crate) data: StoreData,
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

    /// Tell the analyzer which shell runs commands (gh #756). Process state;
    /// never saved.
    pub fn set_shell(&mut self, shell: shell::Reading) {
        self.shell = Some(shell);
    }

    /// An empty in-memory store: grants nothing (NFR-13, deny by default).
    /// Used when the store file cannot be read, so the agent starts
    /// fail-closed rather than panicking.
    pub fn empty() -> GrantStore {
        GrantStore {
            mode: PermissionMode::default(),
            shell: None,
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
            shell: None,
            path: path.to_path_buf(),
            data,
            session: SessionGrants::default(),
            force_untrusted: false,
        })
    }

    /// Whether the store records trust for this canonical project key (gh #630).
    ///
    /// The raw flag, for `trust.rs` to resolve into [`crate::ProjectTrust`];
    /// callers ask for the resolved state, never this.
    pub(crate) fn persisted_trusted(&self, key: &str) -> bool {
        self.data
            .projects
            .get(key)
            .is_some_and(|entry| entry.trusted)
    }

    /// The read rules of this project as an owned copy, for a search that
    /// visits many files (gh #759). Trust is left out on purpose: folder trust
    /// never covers a credential file.
    pub fn read_filter(&self, project_dir: &Path) -> crate::ReadFilter {
        let entry = self.data.projects.get(&canonical_key(project_dir));
        crate::ReadFilter {
            session: self.session.rules.clone(),
            project: entry.map(|entry| entry.rules.clone()).unwrap_or_default(),
            global: self.data.rules.clone(),
            patterns: entry
                .map(|entry| entry.patterns.clone())
                .unwrap_or_default(),
            proposals: entry
                .map(|entry| entry.proposal_patterns.clone())
                .unwrap_or_default(),
        }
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
            action.kind(),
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
        rule: impl Into<crate::rules::ScopedRule>,
    ) -> Result<(), Error> {
        let rule = rule.into();
        if rule.pattern.trim().is_empty() {
            return Err(Error::Pattern("empty rule".to_string()));
        }
        if scope == RuleScope::Session {
            let set = &mut self.session.rules;
            match decision {
                RuleDecision::Allow => {
                    set.allow.insert(rule);
                }
                RuleDecision::Deny => {
                    set.deny.insert(rule);
                }
            }
            return Ok(());
        }
        // Gh #630: the change is applied to the file first, and only then to
        // memory - a failed write leaves the store answering what it answered
        // before.
        let key = canonical_key(project_dir);
        self.mutate(move |data| {
            let set = match scope {
                RuleScope::Project => &mut data.projects.entry(key).or_default().rules,
                RuleScope::Session => unreachable!("session rules returned above"),
                RuleScope::Global => &mut data.rules,
            };
            match decision {
                RuleDecision::Allow => {
                    set.allow.insert(rule);
                }
                RuleDecision::Deny => {
                    set.deny.insert(rule);
                }
            }
        })
    }

    /// Remove a rule at one scope. Returns whether it existed.
    ///
    /// The rule is matched **including its verb**: `remove read *.py` and
    /// `remove write *.py` are different rules (gh #630). A bare string names
    /// the verbless rule, which is what a version-1 store holds and what
    /// `add_rule(…, "glob")` writes.
    pub fn remove_rule(
        &mut self,
        project_dir: &Path,
        scope: RuleScope,
        decision: RuleDecision,
        rule: impl Into<crate::rules::ScopedRule>,
    ) -> Result<bool, Error> {
        let rule = rule.into();
        if scope == RuleScope::Session {
            let set = &mut self.session.rules;
            return Ok(match decision {
                RuleDecision::Allow => set.allow.remove(&rule),
                RuleDecision::Deny => set.deny.remove(&rule),
            });
        }
        let key = canonical_key(project_dir);
        // Whether the rule was there is decided against the fresh state, so a
        // "nothing to remove" answer cannot come from a stale snapshot.
        let removed = Rc::new(Cell::new(false));
        let seen = Rc::clone(&removed);
        self.mutate(move |data| {
            let set = match scope {
                RuleScope::Project => match data.projects.get_mut(&key) {
                    Some(entry) => &mut entry.rules,
                    None => return,
                },
                RuleScope::Session => unreachable!("session rules returned above"),
                RuleScope::Global => &mut data.rules,
            };
            let hit = match decision {
                RuleDecision::Allow => set.allow.remove(&rule),
                RuleDecision::Deny => set.deny.remove(&rule),
            };
            seen.set(hit);
        })?;
        Ok(removed.get())
    }

    /// Every rule visible for this project, session first.
    pub fn rules(&self, project_dir: &Path) -> Vec<RuleView> {
        let mut out = Vec::new();
        let mut push = |scope: RuleScope, set: &RuleSet| {
            for rule in &set.deny {
                out.push(RuleView {
                    scope,
                    decision: RuleDecision::Deny,
                    pattern: rule.pattern.clone(),
                    verb: rule.verb,
                });
            }
            for rule in &set.allow {
                out.push(RuleView {
                    scope,
                    decision: RuleDecision::Allow,
                    pattern: rule.pattern.clone(),
                    verb: rule.verb,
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

    /// Drop every session rule (not trust), including a session
    /// "allow all public sites" choice (gh #777).
    pub fn clear_session_rules(&mut self) {
        self.session.rules = RuleSet::default();
        for patterns in self.session.net_patterns.values_mut() {
            patterns.remove(crate::public_sites::PUBLIC_SITES);
        }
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
                    if shell::workspace_scoped_for(command, cwd, project_dir, self.shell) {
                        return true;
                    }
                }
                Action::WritePath { path } => {
                    // Gh #630: folder trust never covers writing credential
                    // filenames; gh #760 extends it to the project's own
                    // `.lca` folder, which decides what LCA runs.
                    let resolved =
                        std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
                    if inside(path)
                        && !sensitive::is_sensitive(path)
                        && !sensitive::is_project_settings(&resolved, &root)
                    {
                        return true;
                    }
                }
                Action::ReadPath { path } => {
                    // Gh #215: folder trust never covers credential
                    // filenames — a sensitive read falls through to the
                    // prompt (or yolo/log) below, even in-workspace.
                    if inside(path) && !sensitive::is_sensitive(path) {
                        return true;
                    }
                }
                Action::Net { .. } => {}
            }
        }
        let key = canonical_key(project_dir);
        match action {
            // The ad hoc `net` vocabulary is its own, host-shaped set
            // (ADR-0022); it never consults the shell/path wildcards.
            Action::Net { host, public_site } => {
                self.net_host_saved(&key, host)
                    || (*public_site && !self.public_sites(project_dir).is_empty())
            }
            _ => {
                let Some(entry) = self.data.projects.get(&key) else {
                    return false;
                };
                crate::rules::approves(
                    &entry.patterns,
                    &entry.proposal_patterns,
                    action.kind(),
                    &action.match_value(),
                )
            }
        }
    }

    /// Whether a persisted host pattern covers this hostname (the `net` half
    /// of [`Self::is_allowed`], without the public-sites choice).
    pub(crate) fn net_host_saved(&self, key: &str, host: &str) -> bool {
        self.data.projects.get(key).is_some_and(|entry| {
            entry
                .net_patterns
                .iter()
                .filter_map(|pattern| parse_net_pattern(pattern).ok())
                .any(|pattern| pattern.matches_host(host))
        })
    }

    /// Whether a deny rule refuses this action (no prompt).
    pub fn rule_denied(&self, project_dir: &Path, action: &Action) -> bool {
        self.rule_decision(project_dir, action) == RuleMatch::Deny
    }

    /// Persist a directly approved rule for this project (FR-PERM-8).
    ///
    /// The rule carries the verb of the action the user approved it for
    /// (gh #630): `Always` on a read stores `read <path>`, and that approval
    /// never reaches a write or a command. Its text is the exact action
    /// approved and is compared for equality, never as a glob (gh #757).
    pub fn approve_pattern(
        &mut self,
        project_dir: &Path,
        rule: impl Into<crate::rules::ScopedRule>,
    ) -> Result<(), Error> {
        let key = canonical_key(project_dir);
        let rule = rule.into();
        self.mutate(move |data| {
            data.projects.entry(key).or_default().patterns.insert(rule);
        })
    }

    /// Record trust state for this project (FR-PERM-19).
    ///
    /// **Revoking revokes every layer** (gh #630): `trusted == false` also drops
    /// the project's session answer, so no field still says "trusted" after the
    /// user revoked it - which is exactly what the old two-set shape got wrong
    /// (`set_trusted(dir, false)` left the session trust standing, and the
    /// folder stayed trusted for the rest of the run). Trusting explicitly
    /// likewise drops a session refusal, because the answer just given is newer
    /// than the refusal.
    pub fn set_trusted(&mut self, project_dir: &Path, trusted: bool) -> Result<(), Error> {
        let key = canonical_key(project_dir);
        let staged_key = key.clone();
        self.mutate(move |data| {
            data.projects.entry(staged_key).or_default().trusted = trusted;
        })?;
        // Only after the write: a save that failed changed nothing, so the
        // session trust must stay as it was.
        self.session.trust.remove(&key);
        Ok(())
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
        let key = canonical_key(project_dir);
        let name = name.to_string();
        self.mutate(move |data| {
            data.projects
                .entry(key)
                .or_default()
                .extensions
                .insert(name, enabled);
        })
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
                    .filter(|pattern| {
                        *pattern != crate::public_sites::PUBLIC_SITES
                            && parse_net_pattern(pattern).is_ok()
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        if let Some(session) = self.session.net_patterns.get(&key) {
            for pattern in session {
                if *pattern != crate::public_sites::PUBLIC_SITES
                    && parse_net_pattern(pattern).is_ok()
                    && !patterns.contains(pattern)
                {
                    patterns.push(pattern.clone());
                }
            }
        }
        if let Some(leased) = self.session.leased.get(&key) {
            for pattern in leased.keys() {
                if *pattern != crate::public_sites::PUBLIC_SITES
                    && parse_net_pattern(pattern).is_ok()
                    && !patterns.contains(pattern)
                {
                    patterns.push(pattern.clone());
                }
            }
        }
        patterns
    }

    /// Whether a stored or session grant names this host. A lease does not
    /// count.
    pub fn net_host_granted(&self, project_dir: &Path, host: &str) -> bool {
        if host == crate::public_sites::PUBLIC_SITES {
            return false;
        }
        let key = canonical_key(project_dir);
        if let Some(entry) = self.data.projects.get(&key)
            && entry
                .net_patterns
                .iter()
                .any(|pattern| pattern == host && parse_net_pattern(pattern).is_ok())
        {
            return true;
        }
        self.session
            .net_patterns
            .get(&key)
            .is_some_and(|patterns| patterns.contains(host))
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
        if pattern != crate::public_sites::PUBLIC_SITES {
            parse_net_pattern(pattern).map_err(|err| Error::Pattern(err.to_string()))?;
        }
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
        let key = canonical_key(project_dir);
        let pattern = pattern.to_string();
        self.mutate(move |data| {
            data.projects
                .entry(key)
                .or_default()
                .net_patterns
                .insert(pattern);
        })
    }

    // --- the grants view's read/write surface (S8) ------------------------

    /// The ad hoc patterns approved for this project (S8's revocable group).
    pub fn patterns(&self, project_dir: &Path) -> Vec<String> {
        self.data
            .projects
            .get(&canonical_key(project_dir))
            .map(|entry| {
                entry
                    .patterns
                    .iter()
                    .map(|rule| rule.pattern.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The approved rules themselves, verb included (gh #630): the grants view
    /// says which kind each approval is about.
    pub fn approved_rules(&self, project_dir: &Path) -> Vec<crate::rules::ScopedRule> {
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
    ///
    /// By pattern, whatever verb it carries: the view shows and revokes
    /// patterns, and a stale verb must not leave a rule the user can no longer
    /// see.
    pub fn revoke_pattern(&mut self, project_dir: &Path, pattern: &str) -> Result<(), Error> {
        let key = canonical_key(project_dir);
        let pattern = pattern.to_string();
        self.mutate(move |data| {
            data.projects
                .entry(key)
                .or_default()
                .patterns
                .retain(|rule| rule.pattern != pattern);
        })
    }

    /// Remove one ad hoc `net` pattern (the grants view's revoke path, S8),
    /// including a session entry after the file was written (gh #717).
    pub fn revoke_net_pattern(&mut self, project_dir: &Path, pattern: &str) -> Result<(), Error> {
        let key = canonical_key(project_dir);
        let pattern = pattern.to_string();
        let apply_key = key.clone();
        let apply_pattern = pattern.clone();
        self.mutate(move |data| {
            data.projects
                .entry(apply_key)
                .or_default()
                .net_patterns
                .remove(&apply_pattern);
        })?;
        if let Some(session) = self.session.net_patterns.get_mut(&key) {
            session.remove(&pattern);
        }
        Ok(())
    }

    // --- ad hoc filesystem path grants (gh #5) ----------------------------

    /// Persist one ad hoc filesystem path grant for `extension` in this
    /// project (gh #5). The scope name is the user's, validated against the
    /// ad hoc rule (it may not shadow a fixed scope), and the path is
    /// canonicalized now so the grant names the exact existing file or
    /// directory the user approved. Attaching the same scope again replaces
    /// that grant.
    ///
    /// # Errors
    ///
    /// [`Error::FsGrant`] for an invalid or reserved scope name, or a path that
    /// does not exist or cannot be canonicalized.
    pub fn approve_fs_path(
        &mut self,
        project_dir: &Path,
        extension: &str,
        scope: &str,
        path: &Path,
        mode: crate::scope::FsMode,
    ) -> Result<(), Error> {
        if extension.trim().is_empty()
            || extension.len() > 64
            || !extension
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        {
            return Err(Error::FsGrant(format!(
                "`{extension}` is not a valid extension name"
            )));
        }
        if crate::scope::is_fixed_scope_name(scope) {
            return Err(Error::FsGrant(format!(
                "scope `{scope}` is a reserved fixed scope name; choose another name for the attached path"
            )));
        }
        if !crate::scope::valid_path_scope_name(scope) {
            return Err(Error::FsGrant(format!(
                "scope `{scope}` is not a valid path scope name: use 1-32 letters, digits, `-`, or `_`, starting and ending with a letter or digit"
            )));
        }
        let canonical = std::fs::canonicalize(path).map_err(|err| {
            Error::FsGrant(format!(
                "cannot attach `{}`: {err}; the path must exist before it can be attached",
                path.display()
            ))
        })?;
        if !canonical.is_absolute() {
            return Err(Error::FsGrant(format!(
                "`{}` did not resolve to an absolute path",
                path.display()
            )));
        }
        let stored = StoredFsPathGrant {
            path: canonical.to_string_lossy().into_owned(),
            mode: match mode {
                crate::scope::FsMode::Read => "read".to_string(),
                crate::scope::FsMode::ReadWrite => "read-write".to_string(),
            },
        };
        let key = canonical_key(project_dir);
        let extension = extension.to_string();
        let scope = scope.to_string();
        self.mutate(move |data| {
            data.projects
                .entry(key)
                .or_default()
                .fs_paths
                .entry(extension)
                .or_default()
                .insert(scope, stored);
        })
    }

    /// The ad hoc filesystem path grants attached to one extension in this
    /// project (gh #5), in scope-name order. A stored entry whose mode no
    /// longer parses is skipped; a path is returned as stored.
    pub fn fs_path_grants(
        &self,
        project_dir: &Path,
        extension: &str,
    ) -> Vec<crate::scope::FsPathGrant> {
        self.data
            .projects
            .get(&canonical_key(project_dir))
            .and_then(|entry| entry.fs_paths.get(extension))
            .map(|grants| {
                grants
                    .iter()
                    .filter_map(|(scope, stored)| {
                        let mode = match stored.mode.as_str() {
                            "read" => crate::scope::FsMode::Read,
                            "read-write" => crate::scope::FsMode::ReadWrite,
                            _ => return None,
                        };
                        Some(crate::scope::FsPathGrant {
                            scope: scope.clone(),
                            path: PathBuf::from(&stored.path),
                            mode,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Every ad hoc filesystem path grant for this project, as
    /// `(extension, grant)` pairs ordered by extension then scope (the grants
    /// view and `lca ext paths` read this).
    pub fn all_fs_path_grants(
        &self,
        project_dir: &Path,
    ) -> Vec<(String, crate::scope::FsPathGrant)> {
        let Some(entry) = self.data.projects.get(&canonical_key(project_dir)) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (extension, grants) in &entry.fs_paths {
            for (scope, stored) in grants {
                let mode = match stored.mode.as_str() {
                    "read" => crate::scope::FsMode::Read,
                    "read-write" => crate::scope::FsMode::ReadWrite,
                    _ => continue,
                };
                out.push((
                    extension.clone(),
                    crate::scope::FsPathGrant {
                        scope: scope.clone(),
                        path: PathBuf::from(&stored.path),
                        mode,
                    },
                ));
            }
        }
        out
    }

    /// Remove one ad hoc filesystem path grant (the grants view's revoke path
    /// and `lca ext revoke-path`, gh #5). Removing a grant that is absent is
    /// not an error; the caller may check [`Self::fs_path_grants`] first when
    /// it wants to report "not attached".
    pub fn revoke_fs_path(
        &mut self,
        project_dir: &Path,
        extension: &str,
        scope: &str,
    ) -> Result<(), Error> {
        let key = canonical_key(project_dir);
        let extension = extension.to_string();
        let scope = scope.to_string();
        self.mutate(move |data| {
            if let Some(entry) = data.projects.get_mut(&key)
                && let Some(grants) = entry.fs_paths.get_mut(&extension)
            {
                grants.remove(&scope);
                if grants.is_empty() {
                    entry.fs_paths.remove(&extension);
                }
            }
        })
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
        let proposals = proposals.clone();
        self.mutate(move |data| {
            let entry = data.projects.entry(key).or_default();
            entry.approved_hash = Some(proposal_hash(&proposals));
            entry.proposal_patterns = proposals.keys().cloned().collect();
            entry.approved_proposals = proposals;
        })
    }

    /// Apply one change to the store **on disk**, then to memory.
    ///
    /// This is the whole cross-process story (gh #630), and the order is the
    /// point at every step:
    ///
    /// 1. **Take the lock.** A sibling file (`grants.json.lock`) held across
    ///    the read, the change and the write, so two processes cannot
    ///    interleave a read-modify-write. The wait is bounded: a wedged holder
    ///    must not hang the interface, so [`Error::Busy`] after
    ///    [`LOCK_WAIT`] rather than a blocking `lock()`.
    /// 2. **Re-read the file.** Another process may have changed it since this
    ///    handle opened - `lca ext disable` while the TUI is running is the
    ///    everyday case - so the change is applied to what is on disk *now*,
    ///    not to the snapshot this handle started from. That is what makes the
    ///    update not get lost: each mutator expresses one absolute change, and
    ///    applying it to the fresh state keeps every other writer's changes.
    /// 3. **Write atomically**, to a unique temp file, then rename.
    /// 4. **Swap memory in last**, so a save that fails leaves `self.data`
    ///    exactly as it was and `is_allowed` keeps answering what it answered
    ///    before the attempt - a mutation the user was told failed must never
    ///    grant anything.
    pub(crate) fn mutate(&mut self, apply: impl FnOnce(&mut StoreData)) -> Result<(), Error> {
        // A store that started without a file (`GrantStore::empty()`, the
        // fail-closed path) has nothing to write to, and this is the one place
        // that can say so *before* creating anything: a lock file derived from
        // an empty path would land `.json.lock` in the current directory.
        if self.path.as_os_str().is_empty() {
            return Err(Error::Save {
                path: self.path.clone(),
                source: std::io::Error::other(
                    "this run has no grant store file to write (it started without one)",
                ),
            });
        }
        let _lock = self.lock_store()?;
        let mut fresh = self.read_disk()?;
        apply(&mut fresh);
        self.write(&fresh)?;
        self.data = fresh;
        Ok(())
    }

    /// Re-read the store file: what another process may have written since this
    /// handle opened. A file that has gone away inside the lock is an empty
    /// store (the change is all there is); a file that no longer parses is
    /// refused rather than overwritten, because clobbering a store this build
    /// cannot read is how a user loses every grant they ever made.
    fn read_disk(&self) -> Result<StoreData, Error> {
        match std::fs::read_to_string(&self.path) {
            Ok(text) => serde_json::from_str::<StoreData>(&text).map_err(|source| Error::Corrupt {
                path: self.path.clone(),
                source,
            }),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(StoreData::default()),
            // This read happens inside a save, so a failure here is a save that
            // did not happen - the same copy as a failed write, because the
            // user's question is "did my decision land?" either way.
            Err(source) => Err(Error::Save {
                path: self.path.clone(),
                source,
            }),
        }
    }

    /// Take the cross-process lock, waiting at most [`LOCK_WAIT`].
    fn lock_store(&self) -> Result<std::fs::File, Error> {
        let path = self.lock_path();
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&path).map_err(|source| Error::Save {
            path: path.clone(),
            source,
        })?;
        let deadline = std::time::Instant::now() + LOCK_WAIT;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(std::fs::TryLockError::WouldBlock) => {
                    if std::time::Instant::now() >= deadline {
                        return Err(Error::Busy {
                            path: self.path.clone(),
                        });
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                Err(std::fs::TryLockError::Error(source)) => {
                    return Err(Error::Save { path, source });
                }
            }
        }
    }

    /// The lock file's path: the store's, beside it and never renamed.
    fn lock_path(&self) -> PathBuf {
        self.path.with_extension("json.lock")
    }

    /// Write `data` to the store file atomically through the shared
    /// owner-only helper (gh #761): the temp file is private from creation,
    /// synced, then renamed over the target.
    fn write(&self, data: &StoreData) -> Result<(), Error> {
        let save_error = |path: PathBuf, source: std::io::Error| Error::Save { path, source };
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|source| save_error(parent.to_path_buf(), source))?;
        }
        let bytes = serde_json::to_vec_pretty(data).map_err(|err| Error::Save {
            path: self.path.clone(),
            source: std::io::Error::other(err),
        })?;
        crate::replace_private(&self.path, &bytes)
            .map_err(|source| save_error(self.path.clone(), source))
    }
}

/// How long a writer waits for another process's save before giving up (gh
/// #630). A save is a few milliseconds, so two seconds is a hundred saves'
/// worth of room for a loaded machine; past that something is wrong and saying
/// so beats hanging the interface behind a mutex nobody will release.
const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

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
    /// The store could not be written. The copy says what was not done and what
    /// to do about it, because "failed to save" leaves a user with nothing.
    #[error(
        "could not save your permission grants to {path}: {source}. Nothing was \
         changed - the decision you just made was not applied. Check that the \
         folder exists and that you can write to it, then try again."
    )]
    Save {
        /// The store file that could not be written.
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
    /// Another process held the store's lock for longer than the wait.
    ///
    /// A save takes milliseconds; past a couple of seconds something is wrong,
    /// and saying so beats hanging the interface behind a lock nobody will
    /// release. Nothing was changed.
    #[error(
        "another LCA process is saving your permission grants ({path}) and did not          finish in time. Nothing was changed - try again in a moment."
    )]
    Busy {
        /// The store file that could not be locked.
        path: PathBuf,
    },
    /// A pattern value failed validation.
    #[error("invalid pattern: {0}")]
    Pattern(String),
    /// An ad hoc filesystem path grant failed validation (gh #5): an invalid
    /// scope name, a reserved fixed-scope name, or a path that does not exist.
    #[error("invalid path grant: {0}")]
    FsGrant(String),
}
