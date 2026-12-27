//! "Allow all public sites" (gh #777, ADR-0063): where the choice is kept,
//! per scope, and how it is turned on and off.
//!
//! The choice lives in the same `net_patterns` sets as the ad hoc host grants,
//! under the word [`PUBLIC_SITES`]. It is not a host (no dotted name can ever
//! match it), so every host-shaped reader filters it out; only
//! [`GrantStore::public_sites`] and the `Action::Net` arm of
//! [`GrantStore::is_allowed`] read it.
//!
//! Global and project choices persist in `grants.json`; the session choice is
//! the same set held in `SessionGrants`, so `--allow-host public-sites` and
//! delegated workers carry it through one path. There is no configuration key
//! for it: a project's files can never switch the question off (FR-PERM-34).

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;

use crate::store::canonical_key;
use crate::{Error, GrantStore, RuleScope};

/// The word for "all public websites" in the store, in `--allow-host` and in
/// `/permissions`.
pub const PUBLIC_SITES: &str = "public-sites";

impl GrantStore {
    /// Where the choice is on for this project, narrowest first.
    #[must_use]
    pub fn public_sites(&self, project_dir: &Path) -> Vec<RuleScope> {
        let key = canonical_key(project_dir);
        let mut scopes = Vec::new();
        if self
            .session
            .net_patterns
            .get(&key)
            .is_some_and(|patterns| patterns.contains(PUBLIC_SITES))
        {
            scopes.push(RuleScope::Session);
        }
        if self
            .data
            .projects
            .get(&key)
            .is_some_and(|entry| entry.net_patterns.contains(PUBLIC_SITES))
        {
            scopes.push(RuleScope::Project);
        }
        if self.data.net_patterns.contains(PUBLIC_SITES) {
            scopes.push(RuleScope::Global);
        }
        scopes
    }

    /// Turn the choice on in one scope.
    pub fn allow_public_sites(
        &mut self,
        project_dir: &Path,
        scope: RuleScope,
    ) -> Result<(), Error> {
        let key = canonical_key(project_dir);
        if scope == RuleScope::Session {
            self.session
                .net_patterns
                .entry(key)
                .or_default()
                .insert(PUBLIC_SITES.to_string());
            return Ok(());
        }
        self.mutate(move |data| {
            let set = match scope {
                RuleScope::Project => &mut data.projects.entry(key).or_default().net_patterns,
                RuleScope::Global => &mut data.net_patterns,
                RuleScope::Session => unreachable!("session returned above"),
            };
            set.insert(PUBLIC_SITES.to_string());
        })
    }

    /// Turn the choice off in one scope. `Ok(false)` when it was not on there.
    pub fn remove_public_sites(
        &mut self,
        project_dir: &Path,
        scope: RuleScope,
    ) -> Result<bool, Error> {
        let key = canonical_key(project_dir);
        if scope == RuleScope::Session {
            let removed = self
                .session
                .net_patterns
                .get_mut(&key)
                .is_some_and(|patterns| patterns.remove(PUBLIC_SITES));
            return Ok(removed);
        }
        let removed = Rc::new(Cell::new(false));
        let seen = Rc::clone(&removed);
        self.mutate(move |data| {
            let hit = match scope {
                RuleScope::Project => data
                    .projects
                    .get_mut(&key)
                    .is_some_and(|entry| entry.net_patterns.remove(PUBLIC_SITES)),
                RuleScope::Global => data.net_patterns.remove(PUBLIC_SITES),
                RuleScope::Session => unreachable!("session returned above"),
            };
            seen.set(hit);
        })?;
        Ok(removed.get())
    }
}
