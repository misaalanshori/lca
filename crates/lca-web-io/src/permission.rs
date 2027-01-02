//! The host-backed permission adapter (gh #690): one `ask-permission`
//! operation through the reactor, mapped to the permission layer's vocabulary.

use crate::reactor::{submit, wait_for};
use crate::types::{Decision, Op, Outcome};

/// Ask the page for one action's approval.
///
/// `once` maps to [`lca_permissions::Decision::Once`], `always` to `Always`,
/// `deny` to `Denied`; a cancelled or failed question is a denial.
pub fn ask(action: &str) -> lca_permissions::Decision {
    match wait_for(submit(Op::AskPermission(action.to_string()))) {
        Ok(Outcome::Decided(Decision::Once)) => lca_permissions::Decision::Once,
        Ok(Outcome::Decided(Decision::Always)) => lca_permissions::Decision::Always,
        Ok(Outcome::Decided(Decision::Deny)) | Ok(_) | Err(_) => lca_permissions::Decision::Denied,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::reactor::{HostIo, install};
    use crate::types::Event;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;

    struct ScriptHost {
        queued: Rc<RefCell<VecDeque<Vec<Event>>>>,
        next: Rc<RefCell<u64>>,
    }

    impl HostIo for ScriptHost {
        fn submit(&self, _op: Op) -> u64 {
            let mut next = self.next.borrow_mut();
            *next += 1;
            *next
        }

        fn abort(&self, _id: u64) {}

        fn wait(&self, _timeout_ms: Option<u32>) -> Vec<Event> {
            self.queued.borrow_mut().pop_front().unwrap_or_default()
        }
    }

    fn install_with(events: Vec<Event>) -> Rc<RefCell<VecDeque<Vec<Event>>>> {
        let queued = Rc::new(RefCell::new(VecDeque::from([events])));
        install(Rc::new(ScriptHost {
            queued: queued.clone(),
            next: Rc::new(RefCell::new(0)),
        }));
        queued
    }

    // Verifies: gh #690 - once, always and deny map to the permission layer's
    // decisions.
    #[test]
    fn once_always_and_deny_map_to_permission_decisions() {
        for (decision, expected) in [
            (Decision::Once, lca_permissions::Decision::Once),
            (Decision::Always, lca_permissions::Decision::Always),
            (Decision::Deny, lca_permissions::Decision::Denied),
        ] {
            install_with(vec![Event::Completed(1, Outcome::Decided(decision))]);
            assert_eq!(ask("write a file"), expected);
        }
    }

    // Verifies: gh #690 - a failed or cancelled question is a denial.
    #[test]
    fn a_failed_question_is_denied() {
        install_with(vec![Event::Completed(
            1,
            Outcome::Failed("the page went away".to_string()),
        )]);
        assert_eq!(ask("run a command"), lca_permissions::Decision::Denied);
    }
}
