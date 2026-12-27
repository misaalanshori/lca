//! The store's ad hoc `net` grants (FR-PERM-16, ADR-0022; split from
//! `store.rs` for the file ceiling): host patterns, the `--allow-host`
//! session set, leases, and the `public-sites` word that shares the sets.
//!
//! Inherent `impl GrantStore`, so every path a caller names
//! (`lca_permissions::GrantStore::net_patterns`, …) is unchanged.

use std::path::Path;

use crate::net::parse_net_pattern;
use crate::store::canonical_key;
use crate::{Error, GrantStore};

impl GrantStore {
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
}
