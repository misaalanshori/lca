//! Project trust: **one state per project**, and the process-scoped overrides
//! that outrank it (gh #80 FR-PERM-28, gh #630).
//!
//! Trust used to be four overlapping fields - the persisted `trusted` flag, a
//! session trust set, a session distrust set, and the `-na` process flag -
//! resolved by two functions that each knew about some of them. Two defects
//! fell out of that shape, and both are reachable: `set_trusted(folder, false)`
//! cleared the persisted flag and left the session trust standing, so the
//! folder stayed trusted for the rest of the run; and a session distrust could
//! sit beside a session trust, with the *allowance* winning, which inverts
//! ADR-0039's rule that a refusal outranks an allowance.
//!
//! So a project has one answer, [`ProjectTrust`], and the fields are the states
//! rather than four booleans that can disagree:
//!
//! | state | where it is stored | survives the process |
//! |---|---|---|
//! | [`ProjectTrust::Untrusted`] | nothing (or a cleared flag) | n/a |
//! | [`ProjectTrust::SessionDistrusted`] | session map | no |
//! | [`ProjectTrust::SessionTrusted`] | session map | no |
//! | [`ProjectTrust::PersistedTrusted`] | `grants.json` | yes |
//!
//! Two invariants hold by construction:
//!
//! * **The session map holds at most one state per project**, so a trust and a
//!   refusal cannot both stand: the later answer replaces the earlier one, and
//!   a refusal therefore outranks a trust given before it.
//! * **Revoking trust revokes every layer.** [`GrantStore::set_trusted`] with
//!   `false` drops the session entry as well as the persisted flag, so no field
//!   still says "trusted" after the user revoked it.
//!
//! ## Where `-na`/`--no-approve` composes
//!
//! [`GrantStore::set_force_untrusted`] stays a **resolution input**, not a
//! fifth state: it is a statement about the *configuration* ("never trust a
//! folder in this run"), so it is asked first and answers
//! [`ProjectTrust::Untrusted`] whatever the project's own state says. Folding it
//! into the per-project map would lose that - the map records what the user did
//! about *this* folder, and the flag must not be overwritten by it - and a
//! project-trust row would then have to remember to re-apply the flag on every
//! transition.

use std::path::Path;

use crate::store::{GrantStore, canonical_key};

/// One project's trust, resolved.
///
/// The variants are the states a project can be in, not a set of flags; see the
/// module docs for why the session states cannot coexist.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ProjectTrust {
    /// Not trusted: no persisted grant, no session answer, or `-na` forcing it.
    Untrusted,
    /// The user refused this folder for the session (gh #80): the trust prompt
    /// does not fire again, and nothing is persisted.
    SessionDistrusted,
    /// The user trusted this folder for the session only (never persisted).
    SessionTrusted,
    /// The store records trust for this folder (`grants.json`).
    PersistedTrusted,
}

impl ProjectTrust {
    /// Whether this state trusts the folder (so workspace-scoped actions may
    /// skip the prompt).
    pub fn is_trusted(self) -> bool {
        matches!(
            self,
            ProjectTrust::SessionTrusted | ProjectTrust::PersistedTrusted
        )
    }

    /// Whether this state refuses the folder for the session.
    pub fn is_refused(self) -> bool {
        matches!(self, ProjectTrust::SessionDistrusted)
    }

    /// Whether the state outlives the process.
    pub fn is_persisted(self) -> bool {
        matches!(self, ProjectTrust::PersistedTrusted)
    }

    /// The state in the user's words, for the trust panel and the log: what
    /// happened, not what the subsystem called it.
    pub fn word(self) -> &'static str {
        match self {
            ProjectTrust::Untrusted => "not trusted",
            ProjectTrust::SessionDistrusted => "not trusted (for this session)",
            ProjectTrust::SessionTrusted => "trusted (for this session)",
            ProjectTrust::PersistedTrusted => "trusted",
        }
    }
}

impl GrantStore {
    /// Resolve this project's trust: the `-na` override first, then the one
    /// session answer, then the persisted flag.
    pub fn project_trust(&self, project_dir: &Path) -> ProjectTrust {
        if self.force_untrusted {
            return ProjectTrust::Untrusted;
        }
        let key = canonical_key(project_dir);
        if let Some(session) = self.session.trust.get(&key) {
            return *session;
        }
        match self.persisted_trusted(&key) {
            true => ProjectTrust::PersistedTrusted,
            false => ProjectTrust::Untrusted,
        }
    }

    /// Whether the folder is trusted now: by a stored decision or for this session, with no refusal
    /// and no `-na`. **This is the question to ask before anything of the project is loaded.**
    pub fn is_trusted_here(&self, project_dir: &Path) -> bool {
        self.project_trust(project_dir).is_trusted()
    }

    /// Whether `grants.json` holds the trust, and nothing overrides it in this run. Only for deciding
    /// what to do about the stored decision itself; it is false under `--approve` (gh #716).
    pub fn is_trust_stored(&self, project_dir: &Path) -> bool {
        self.project_trust(project_dir).is_persisted()
    }

    /// Whether the folder is trusted for this session only.
    pub fn is_trusted_for_session(&self, project_dir: &Path) -> bool {
        self.project_trust(project_dir) == ProjectTrust::SessionTrusted
    }

    /// Whether the folder carries a session refusal: the trust prompt does not
    /// fire here, and the folder is not trusted by a session answer. (A
    /// persisted grant is revoked by [`Self::set_trusted`]; a refusal given
    /// after it wins for this run.)
    pub fn is_refused_for_session(&self, project_dir: &Path) -> bool {
        self.project_trust(project_dir).is_refused()
    }

    /// Trust the project folder for this session only, replacing a refusal.
    pub fn trust_for_session(&mut self, project_dir: &Path) {
        self.session
            .trust
            .insert(canonical_key(project_dir), ProjectTrust::SessionTrusted);
    }

    /// Refuse the project folder for this session, replacing a session trust.
    ///
    /// Nothing persists, and the refusal outranks a trust given before it - the
    /// same order ADR-0039 gives a deny rule over an allow rule.
    pub fn distrust_for_session(&mut self, project_dir: &Path) {
        self.session
            .trust
            .insert(canonical_key(project_dir), ProjectTrust::SessionDistrusted);
    }

    /// Treat every project as untrusted for this process (gh #80,
    /// `-na`/`--no-approve`): stored and session trust read back denied until
    /// lifted. Process state, never persisted.
    pub fn set_force_untrusted(&mut self, forced: bool) {
        self.force_untrusted = forced;
    }

    /// Whether forced distrust is active.
    pub fn is_force_untrusted(&self) -> bool {
        self.force_untrusted
    }
}
