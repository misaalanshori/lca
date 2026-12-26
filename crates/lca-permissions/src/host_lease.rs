//! A host opened for one piece of work after an automatic approval (gh #717).
//! Dropping it closes the host again.

use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::{Error, GrantStore};

/// A host opened for one piece of work after an automatic approval. Dropping it
/// closes the host again.
pub struct HostLease {
    store: Arc<Mutex<GrantStore>>,
    project: String,
    host: String,
}

impl HostLease {
    /// # Errors
    ///
    /// [`Error::Pattern`] when `host` is not a host pattern.
    pub fn open(
        store: &Arc<Mutex<GrantStore>>,
        project_dir: &Path,
        host: &str,
    ) -> Result<HostLease, Error> {
        crate::parse_net_pattern(host).map_err(|err| Error::Pattern(err.to_string()))?;
        let project = crate::canonical_key(project_dir);
        let host_owned = host.to_string();
        {
            let mut guard = store.lock().unwrap_or_else(|p| p.into_inner());
            *guard
                .session
                .leased
                .entry(project.clone())
                .or_default()
                .entry(host_owned.clone())
                .or_insert(0) += 1;
        }
        Ok(HostLease {
            store: Arc::clone(store),
            project,
            host: host_owned,
        })
    }
}

impl Drop for HostLease {
    fn drop(&mut self) {
        let mut guard = self
            .store
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let empty = {
            let Some(hosts) = guard.session.leased.get_mut(&self.project) else {
                return;
            };
            if let Some(count) = hosts.get_mut(&self.host) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    hosts.remove(&self.host);
                }
            }
            hosts.is_empty()
        };
        if empty {
            guard.session.leased.remove(&self.project);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GrantStore;

    fn scratch(
        name: &str,
    ) -> (
        std::path::PathBuf,
        std::path::PathBuf,
        Arc<Mutex<GrantStore>>,
    ) {
        let root = lca_testkit::scratch_path(&format!("lca-host-lease-{name}"));
        let _ = std::fs::remove_dir_all(&root);
        let project = root.join("project");
        std::fs::create_dir_all(&project).expect("mkdir");
        let store = Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("open"),
        ));
        (root, project, store)
    }

    // Verifies: gh #717 - a lease opens a host and closes it on drop.
    #[test]
    fn a_lease_opens_a_host_and_closes_it_on_drop() {
        let (root, project, store) = scratch("open");
        let lease = HostLease::open(&store, &project, "127.0.0.1").expect("lease");
        {
            let guard = store.lock().unwrap();
            assert_eq!(guard.net_patterns(&project), vec!["127.0.0.1".to_string()]);
            assert!(!guard.net_host_granted(&project, "127.0.0.1"));
        }
        drop(lease);
        assert!(
            store.lock().unwrap().net_patterns(&project).is_empty(),
            "the host closes with the lease"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    // Verifies: gh #717 - two leases keep the host until both end.
    #[test]
    fn two_leases_keep_the_host_until_both_end() {
        let (root, project, store) = scratch("two");
        let first = HostLease::open(&store, &project, "lease.example").expect("first");
        let second = HostLease::open(&store, &project, "lease.example").expect("second");
        drop(first);
        assert_eq!(
            store.lock().unwrap().net_patterns(&project),
            vec!["lease.example".to_string()],
            "the second lease keeps the host open"
        );
        drop(second);
        assert!(store.lock().unwrap().net_patterns(&project).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
}
