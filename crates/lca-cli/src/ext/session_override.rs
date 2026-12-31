//! Per-session extension overrides (gh #3): the `extensions` map in a
//! session's `meta.json`, resolved before the project setting and after
//! `--no-extensions` (which already prevents the load).

use std::collections::BTreeMap;
use std::path::Path;

use lca_permissions::GrantStore;
use lca_session::{Session, SessionStore};

/// Resolve one extension's effective enablement for this session:
/// session override, then project setting, then the default (`true`).
pub(crate) fn effective_enabled(
    overrides: &BTreeMap<String, bool>,
    grants: &GrantStore,
    cwd: &Path,
    name: &str,
) -> bool {
    let name = name.strip_prefix("builtin:").unwrap_or(name);
    overrides
        .get(name)
        .copied()
        .unwrap_or_else(|| grants.extension_enabled(cwd, name).unwrap_or(true))
}

/// The next state in the `s` cycle: this session on, this session off, as in
/// the project.
pub(crate) fn next_override(current: Option<bool>) -> Option<bool> {
    match current {
        None => Some(true),
        Some(true) => Some(false),
        Some(false) => None,
    }
}

/// Persist the next override on the session's `meta.json` and return it.
pub(crate) fn cycle_override(
    store: &SessionStore,
    session: &Session,
    name: &str,
    current: Option<bool>,
) -> Result<Option<bool>, String> {
    let plain = name.strip_prefix("builtin:").unwrap_or(name);
    let next = next_override(current);
    store
        .set_extension_override(session, plain, next)
        .map_err(|err| err.to_string())?;
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::{cycle_override, effective_enabled};
    use lca_permissions::GrantStore;
    use lca_session::SessionStore;

    fn scratch(
        name: &str,
    ) -> (
        lca_testkit::ScratchDir,
        std::path::PathBuf,
        std::path::PathBuf,
    ) {
        let root = lca_testkit::ScratchDir::new(name);
        let data = root.path().join("data");
        let project = root.path().join("project");
        std::fs::create_dir_all(&data).expect("mkdir data");
        std::fs::create_dir_all(&project).expect("mkdir project");
        (root, data, project)
    }

    // Verifies: gh #3 - a session override leaves GrantStore::extension_enabled
    // untouched (the project setting stays absent), and only this session sees it.
    #[test]
    fn a_session_override_leaves_the_grant_store_untouched() {
        let (_root, data, project) = scratch("lca-session-override-grants");
        let store = SessionStore::new(data);
        let session = store.create_session(&project, "one").expect("session");
        let grants = GrantStore::open(&_root.path().join("grants.json")).expect("grants");
        let current = store.extension_overrides(&session);
        assert_eq!(
            cycle_override(
                &store,
                &session,
                "webcontrol",
                current.get("webcontrol").copied()
            )
            .expect("cycle"),
            Some(true)
        );
        assert_eq!(grants.extension_enabled(&project, "webcontrol"), None);
        let overrides = store.extension_overrides(&session);
        assert_eq!(overrides.get("webcontrol"), Some(&true));
        assert!(effective_enabled(
            &overrides,
            &grants,
            &project,
            "webcontrol"
        ));
        assert!(
            std::fs::read_to_string(session.meta_path())
                .expect("meta")
                .contains("\"webcontrol\": true"),
            "meta.json carries the override"
        );
    }

    // Verifies: gh #3 - a second session in the same folder does not see the
    // first session's override, and still follows the project setting.
    #[test]
    fn a_second_session_in_the_same_folder_does_not_see_the_override() {
        let (_root, data, project) = scratch("lca-session-override-second");
        let store = SessionStore::new(data);
        let first = store.create_session(&project, "one").expect("first");
        let current = store.extension_overrides(&first);
        assert_eq!(
            cycle_override(
                &store,
                &first,
                "webcontrol",
                current.get("webcontrol").copied()
            )
            .expect("cycle"),
            Some(true)
        );
        let second = store.create_session(&project, "two").expect("second");
        assert!(
            store.extension_overrides(&second).is_empty(),
            "a second session in the same folder starts without the override"
        );
        let mut grants = GrantStore::open(&_root.path().join("grants.json")).expect("grants");
        assert!(effective_enabled(
            &store.extension_overrides(&second),
            &grants,
            &project,
            "webcontrol"
        ));
        grants
            .set_extension_enabled(&project, "webcontrol", false)
            .expect("project setting");
        assert!(
            effective_enabled(
                &store.extension_overrides(&first),
                &grants,
                &project,
                "webcontrol"
            ),
            "the first session's override still wins over the project setting"
        );
        assert!(
            !effective_enabled(
                &store.extension_overrides(&second),
                &grants,
                &project,
                "webcontrol"
            ),
            "the second session follows the project setting"
        );
    }

    // Verifies: gh #3 - an override survives a resume and a `/reload` (a fresh
    // store reads the session's meta.json again).
    #[test]
    fn a_session_override_survives_a_resume() {
        let (_root, data, project) = scratch("lca-session-override-resume");
        let session_id;
        {
            let store = SessionStore::new(data.clone());
            let session = store.create_session(&project, "one").expect("session");
            session_id = session.id().to_string();
            let current = store.extension_overrides(&session);
            assert_eq!(
                cycle_override(
                    &store,
                    &session,
                    "webcontrol",
                    current.get("webcontrol").copied()
                )
                .expect("cycle"),
                Some(true)
            );
            let current = store.extension_overrides(&session);
            assert_eq!(
                cycle_override(
                    &store,
                    &session,
                    "webcontrol",
                    current.get("webcontrol").copied()
                )
                .expect("cycle"),
                Some(false)
            );
        }
        let store = SessionStore::new(data);
        let resumed = store.session(&project, &session_id).expect("resume");
        let grants = GrantStore::open(&_root.path().join("grants.json")).expect("grants");
        let overrides = store.extension_overrides(&resumed);
        assert_eq!(overrides.get("webcontrol"), Some(&false));
        assert!(!effective_enabled(
            &overrides,
            &grants,
            &project,
            "webcontrol"
        ));
    }

    // Verifies: gh #3 - the cycle is this session on, this session off, as in
    // the project, and `/reload` keeps the stored override rather than losing it.
    #[test]
    fn a_reload_keeps_the_session_override() {
        let (_root, data, project) = scratch("lca-session-override-reload");
        let store = SessionStore::new(data.clone());
        let session = store.create_session(&project, "one").expect("session");
        // Simulate a project that enables the extension, then override it off.
        let mut grants = GrantStore::open(&_root.path().join("grants.json")).expect("grants");
        grants
            .set_extension_enabled(&project, "webcontrol", true)
            .expect("project on");
        let current = store.extension_overrides(&session);
        assert_eq!(
            cycle_override(
                &store,
                &session,
                "webcontrol",
                current.get("webcontrol").copied()
            )
            .expect("cycle"),
            Some(true)
        );
        let current = store.extension_overrides(&session);
        assert_eq!(
            cycle_override(
                &store,
                &session,
                "webcontrol",
                current.get("webcontrol").copied()
            )
            .expect("cycle"),
            Some(false)
        );
        // `/reload` re-reads grants and rebuilds from the session meta.
        grants.reload().expect("reload grants");
        let overrides = store.extension_overrides(&session);
        assert_eq!(overrides.get("webcontrol"), Some(&false));
        assert!(!effective_enabled(
            &overrides,
            &grants,
            &project,
            "webcontrol"
        ));
        let current = overrides.get("webcontrol").copied();
        assert_eq!(
            cycle_override(&store, &session, "webcontrol", current).expect("cycle"),
            None,
            "the third press returns to the project setting"
        );
        assert!(effective_enabled(
            &store.extension_overrides(&session),
            &grants,
            &project,
            "webcontrol"
        ));
    }
}
