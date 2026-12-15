//! The `ui` capability's branch-scoped state (gh #407 §4.7): what the engine
//! accepts and what it refuses, and the no-source answer a host without a
//! session gives.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::Arc;

use lca_permissions::{Decision, PermissionPrompt, ProposalDiff, ScopeRoots};

use super::{Capabilities, CapabilityGrants, UiStateSource};

struct Allow;
impl PermissionPrompt for Allow {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

fn engine(name: &str) -> Capabilities {
    let root = lca_testkit::scratch_path(&format!("lca-ui-state-{name}"));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["project", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).expect("mkdir");
    }
    Capabilities::new(
        "todo",
        CapabilityGrants::default(),
        ScopeRoots {
            workspace: root.join("project"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        Arc::new(std::sync::Mutex::new(Allow)),
        Arc::new(std::sync::Mutex::new(
            lca_permissions::GrantStore::open(&root.join("grants.json")).expect("store"),
        )),
        root.join("project"),
        None,
    )
}

/// A source that keeps one value per `(extension, key)` in memory and records
/// who wrote what.
#[derive(Default)]
struct Memo {
    writes: std::sync::Mutex<Vec<(String, String, Option<String>)>>,
    values: std::sync::Mutex<std::collections::BTreeMap<(String, String), String>>,
}

impl UiStateSource for Memo {
    fn read(&self, extension: &str, key: &str) -> Option<String> {
        self.values
            .lock()
            .unwrap()
            .get(&(extension.to_string(), key.to_string()))
            .cloned()
    }
    fn write(&self, extension: &str, key: &str, value: Option<&str>) -> Result<(), String> {
        self.writes.lock().unwrap().push((
            extension.to_string(),
            key.to_string(),
            value.map(str::to_string),
        ));
        match value {
            Some(value) => {
                self.values
                    .lock()
                    .unwrap()
                    .insert((extension.to_string(), key.to_string()), value.to_string());
            }
            None => {
                self.values
                    .lock()
                    .unwrap()
                    .remove(&(extension.to_string(), key.to_string()));
            }
        }
        Ok(())
    }
}

// Verifies: gh #407 §4.7 - a widget with no record and no host source starts
// **empty, not failed**: reading an unset key answers `None`, a write with no
// session installed refuses with an io-style error naming the reason, and no
// source is never a panic.
#[test]
fn a_widget_with_no_record_starts_empty_not_failed() {
    let cap = engine("unset");
    assert_eq!(cap.read_ui_state("todos"), None, "no source, no state");
    let refused = cap
        .write_ui_state("todos", Some("[]"))
        .expect_err("no session to write to");
    assert!(
        refused.to_string().contains("no session"),
        "the refusal says why: {refused}"
    );

    // With a source installed, a key nobody wrote still reads as absent.
    let memo = Arc::new(Memo::default());
    cap.set_ui_state_source(memo.clone());
    assert_eq!(cap.read_ui_state("todos"), None, "a fresh key is empty");
}

// Verifies: gh #407 §4.7 - key and value are checked at the boundary: a key that
// is not an identifier and a value past the cap are both `Invalid`, never
// written; a good write lands with the engine's own extension identity and reads
// back; `None` is a tombstone that clears it.
#[test]
fn a_bad_key_is_refused_and_a_good_write_round_trips() {
    let cap = engine("roundtrip");
    let memo = Arc::new(Memo::default());
    cap.set_ui_state_source(memo.clone());

    for bad in ["", ".hidden", "has space", "a/b"] {
        let refused = cap
            .write_ui_state(bad, Some("x"))
            .expect_err("a bad key is refused");
        assert!(
            refused.to_string().contains("safe identifier"),
            "the refusal names the rule: {refused}"
        );
    }
    let huge = "x".repeat(lca_protocol::ui_state::UI_STATE_VALUE_MAX + 1);
    let refused = cap
        .write_ui_state("todos", Some(&huge))
        .expect_err("an oversized value is refused");
    assert!(
        refused.to_string().contains("the cap is"),
        "the refusal names the cap: {refused}"
    );
    assert!(
        memo.writes.lock().unwrap().is_empty(),
        "nothing was written"
    );

    cap.write_ui_state("todos", Some("[1,2]"))
        .expect("a good write lands");
    assert_eq!(cap.read_ui_state("todos").as_deref(), Some("[1,2]"));
    assert_eq!(
        memo.writes.lock().unwrap().clone(),
        vec![(
            "todo".to_string(),
            "todos".to_string(),
            Some("[1,2]".to_string())
        )],
        "the write carries the engine's own extension identity"
    );
    cap.write_ui_state("todos", None).expect("a clear lands");
    assert_eq!(
        cap.read_ui_state("todos"),
        None,
        "a tombstone clears the key"
    );
}
