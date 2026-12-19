//! #102 (QA-016): one background identity/discovery step for the
//! login/identity commands. Split from `login.rs` for the workspace file
//! ceiling (gate 11). Behaviour unchanged.

use std::sync::Arc;

use lca_ui::LoginNext;

/// #102 (QA-016): one background identity/discovery step. The interface
/// thread never joins blocking work: it issues a generation, hands the
/// work off, and keeps painting. The result lands in the poll slot for
/// `poll_login` iff no newer step or cancel intervened - the same shape
/// `/compact` and the namespaced `.login` path already use, factored so
/// every writer shares it instead of each writing the slot directly.
///
/// **Every writer carries a ticket** (gh #637): `/login`'s discovery, a
/// `Step::Submit`'s blocking half, a provider's identity `login`, and
/// `/model`'s endpoint consent all run through [`PendingStep::run`]. Before
/// this, three of the four wrote the slot raw, so a cancelled attempt's late
/// error - or its modal - landed on whatever the user had opened since.
///
/// The slot and counter are caller-owned Arcs (the interface passes its
/// own `login_pending` generation pair), so this stays testable without
/// a whole `Ui`.
#[derive(Clone)]
pub(super) struct PendingStep {
    slot: Arc<std::sync::Mutex<Option<LoginNext>>>,
    generation: Arc<std::sync::atomic::AtomicU64>,
}

impl PendingStep {
    /// Wrap a poll slot with its generation counter.
    pub(super) fn wrap(
        slot: Arc<std::sync::Mutex<Option<LoginNext>>>,
        generation: Arc<std::sync::atomic::AtomicU64>,
    ) -> Self {
        PendingStep { slot, generation }
    }

    /// Claim the next generation for a step about to start.
    pub(super) fn issue(&self) -> u64 {
        self.generation
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1
    }

    /// Run `work` for a generation ticket, delivering its answer (when it has
    /// one) unless a newer step or a cancel superseded it meanwhile.
    ///
    /// `work` gets the step so a closure with a **side effect** of its own (the
    /// endpoint consent's discovered model rows) can ask
    /// [`is_current`](Self::is_current) before writing it: a side effect that
    /// outlives its ticket is the same stale-latch class as a late toast.
    pub(super) fn run(
        &self,
        ticket: u64,
        work: impl FnOnce(&PendingStep) -> Option<LoginNext> + Send + 'static,
    ) {
        let step = self.clone();
        // Its own thread: the caller never joins it (QA-016 - a slow
        // provider call must not freeze the interface thread).
        std::thread::spawn(move || {
            if let Some(next) = work(&step) {
                step.deliver(ticket, next);
            }
        });
    }

    /// Deliver a finished step unless it is stale.
    ///
    /// The generation is read **under the slot's lock**, the same lock
    /// [`cancel`](Self::cancel) takes: a delivery that raced a cancel cannot
    /// slip its value in after the cancel cleared the slot.
    pub(super) fn deliver(&self, ticket: u64, next: LoginNext) {
        let mut slot = lock(&self.slot);
        if self.generation.load(std::sync::atomic::Ordering::SeqCst) != ticket {
            return;
        }
        *slot = Some(next);
    }

    /// Whether `ticket` is still the live generation: the guard a work closure
    /// uses before a side effect of its own.
    pub(super) fn is_current(&self, ticket: u64) -> bool {
        let _slot = lock(&self.slot);
        self.generation.load(std::sync::atomic::Ordering::SeqCst) == ticket
    }

    /// Cancel: any in-flight step's delivery is dropped on arrival, and a step
    /// that already landed is cleared - so Escape during a slow discovery
    /// reports the cancel, never a stale picker or a stale error.
    pub(super) fn cancel(&self) {
        let mut slot = lock(&self.slot);
        self.generation
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        *slot = None;
    }

    /// Take a landed step (tests use this; the interface polls the slot
    /// itself through `poll_login`).
    #[cfg(test)]
    pub(super) fn take(&self) -> Option<LoginNext> {
        lock(&self.slot).take()
    }
}

/// Lock a mutex, recovering a poisoned guard rather than panicking.
fn lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU64;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use lca_ext_abi::ExtensionDispatch as _;

    use super::PendingStep;

    /// #102's slow fake provider: `login_options` answers after `delay`,
    /// like a model discovery stalled on the network.
    struct SlowFake {
        delay: Duration,
    }

    impl lca_ext_abi::ExtensionDispatch for SlowFake {
        fn name(&self) -> &str {
            "slow-fake"
        }

        fn delivery(&self) -> lca_ext_abi::DeliveryMode {
            lca_ext_abi::DeliveryMode::Native
        }

        fn worlds(&self) -> Vec<lca_ext_abi::World> {
            vec![lca_ext_abi::World::Provider]
        }

        fn tool_specs(&self) -> Result<Vec<lca_protocol::ToolSpec>, lca_protocol::DispatchError> {
            Ok(Vec::new())
        }

        fn execute_tool<'a>(
            &'a self,
            _call: &'a lca_protocol::ToolCall,
        ) -> lca_ext_abi::DispatchFuture<
            'a,
            Result<lca_protocol::ToolResult, lca_protocol::DispatchError>,
        > {
            Box::pin(std::future::ready(Err(
                lca_protocol::DispatchError::Failed("no tools".to_string()),
            )))
        }

        fn command_specs(
            &self,
        ) -> Result<Vec<lca_protocol::CommandSpec>, lca_protocol::DispatchError> {
            Ok(Vec::new())
        }

        fn invoke_command(
            &self,
            _name: &str,
            _argument: &str,
        ) -> Result<Vec<lca_protocol::CommandEffect>, lca_protocol::DispatchError> {
            Ok(vec![lca_protocol::CommandEffect::None])
        }

        fn on_pre_tool_use<'a>(
            &'a self,
            _call: &'a lca_protocol::ToolCall,
        ) -> lca_ext_abi::DispatchFuture<
            'a,
            Result<lca_protocol::HookAction, lca_protocol::DispatchError>,
        > {
            Box::pin(std::future::ready(Ok(lca_protocol::HookAction::Allow)))
        }

        fn on_post_tool_use<'a>(
            &'a self,
            _observation: &'a lca_protocol::PostToolObservation,
        ) -> lca_ext_abi::DispatchFuture<'static, Result<(), lca_protocol::DispatchError>> {
            Box::pin(std::future::ready(Ok(())))
        }

        fn on_post_turn_end(
            &self,
            _status: lca_protocol::TurnStatus,
        ) -> lca_ext_abi::DispatchFuture<'static, Result<(), lca_protocol::DispatchError>> {
            Box::pin(std::future::ready(Ok(())))
        }

        fn on_attention_required<'a>(
            &'a self,
            _reason: &'a str,
        ) -> lca_ext_abi::DispatchFuture<'static, Result<(), lca_protocol::DispatchError>> {
            Box::pin(std::future::ready(Ok(())))
        }

        fn on_session_close(
            &self,
        ) -> lca_ext_abi::DispatchFuture<'static, Result<(), lca_protocol::DispatchError>> {
            Box::pin(std::future::ready(Ok(())))
        }

        fn login_options(
            &self,
        ) -> lca_ext_abi::DispatchFuture<
            'static,
            Result<Vec<lca_protocol::LoginOption>, lca_protocol::DispatchError>,
        > {
            let delay = self.delay;
            Box::pin(async move {
                std::thread::sleep(delay);
                Ok(vec![lca_protocol::LoginOption {
                    id: "key".to_string(),
                    name: "Slow".to_string(),
                    kind: "api-key".to_string(),
                    host: "slow.example.com".to_string(),
                    fields: vec!["api-key".to_string()],
                    extras: Default::default(),
                }])
            })
        }
    }

    fn step() -> PendingStep {
        PendingStep::wrap(Arc::new(Mutex::new(None)), Arc::new(AtomicU64::new(0)))
    }

    /// The discovery work the `/login` step runs: gather the fake's
    /// options off-thread (a `drive_blocking` bridge like [`Ui::gather`]
    /// uses) and open the picker over them.
    fn discovery(
        fake: Arc<SlowFake>,
    ) -> impl FnOnce(&PendingStep) -> Option<lca_ui::LoginNext> + Send + 'static {
        move |_| {
            let options = lca_core::drive_blocking(async move { fake.login_options().await })
                .unwrap_or_default();
            if options.is_empty() {
                return Some(lca_ui::LoginNext::Message(
                    "nothing to sign in to".to_string(),
                ));
            }
            Some(lca_ui::LoginNext::Picker {
                options: options
                    .into_iter()
                    .map(|option| lca_ui::PickerOption {
                        provider: "slow-fake".to_string(),
                        id: option.id,
                        label: option.name,
                        hint: option.host,
                        auth_type: crate::login_status::auth_type_label(&option.kind).to_string(),
                        credential: lca_ui::CredentialStatus::NotConfigured,
                    })
                    .collect(),
            })
        }
    }

    // Verifies: #102 (QA-016) - a slow discovery never blocks the
    // caller: `run` returns within 500 ms, and a cancel in between
    // drops the late arrival instead of popping a stale picker.
    #[test]
    fn a_slow_login_does_not_freeze_input() {
        let step = step();
        let fake = Arc::new(SlowFake {
            delay: Duration::from_millis(1500),
        });
        let ticket = step.issue();
        let start = Instant::now();
        step.run(ticket, discovery(fake));
        assert!(
            start.elapsed() < Duration::from_millis(500),
            "the interface thread must not join a 1.5 s discovery: took {:?}",
            start.elapsed()
        );
        step.cancel();
        std::thread::sleep(Duration::from_millis(2000));
        assert!(step.take().is_none(), "a cancelled step delivers nothing");
    }

    // Verifies: #102 (QA-016) - the finished discovery opens the picker
    // carrying the discovered options (progress shown, then the rows).
    #[test]
    fn a_finished_discovery_opens_the_picker() {
        let step = step();
        let fake = Arc::new(SlowFake {
            delay: Duration::from_millis(100),
        });
        let ticket = step.issue();
        step.run(ticket, discovery(fake));
        let deadline = Instant::now() + Duration::from_secs(5);
        let landed = loop {
            if let Some(next) = step.take() {
                break next;
            }
            assert!(Instant::now() < deadline, "the picker never landed");
            std::thread::sleep(Duration::from_millis(10));
        };
        match landed {
            lca_ui::LoginNext::Picker { options } => {
                assert_eq!(options.len(), 1, "one discovered option");
                assert_eq!(options[0].id, "key");
                assert_eq!(options[0].provider, "slow-fake");
            }
            other => panic!("discovery must open the picker, got {other:?}"),
        }
    }

    // Verifies: #102 - a cancel drops even an already-finished step:
    // Escape during the wait reports the cancel, never the stale row.
    #[test]
    fn cancel_drops_a_landed_step() {
        let step = step();
        let ticket = step.issue();
        step.cancel();
        step.deliver(ticket, lca_ui::LoginNext::Message("stale".to_string()));
        assert!(step.take().is_none(), "stale delivery is dropped");
    }

    // Verifies: gh #637 item 2 - **a cancelled attempt's late error cannot pop
    // over the live one.** The reachable sequence: `/codex.login`, `Esc`,
    // `/login`; the first attempt's worker finishes after the second started,
    // and before gh #637 it wrote the slot directly (no generation), so its
    // error became a toast over the new picker.
    //
    // Mutation: dropping the generation check from `deliver` (or writing the
    // slot directly from a writer) reddens this row.
    #[test]
    fn a_cancelled_login_attempt_cannot_pop_its_error() {
        let step = step();
        let abandoned = step.issue();
        step.cancel(); // Esc: supersede the attempt and clear what it landed.
        let live = step.issue(); // `/login` again: a new ticket.
        step.deliver(
            abandoned,
            lca_ui::LoginNext::Message("login failed: 401 unauthorized".to_string()),
        );
        assert!(
            step.take().is_none(),
            "the abandoned attempt's error must not answer the live one"
        );
        step.deliver(live, lca_ui::LoginNext::Message("picker".to_string()));
        match step.take() {
            Some(lca_ui::LoginNext::Message(text)) => assert_eq!(text, "picker"),
            other => panic!("the live attempt still answers, got {other:?}"),
        }
    }

    // Verifies: gh #637 item 2 - **a cancel clears a step that already landed.**
    // The other half of the race: the worker finished and wrote the slot before
    // the Escape arrived, but the interface had not polled it yet. Without the
    // clear, the cancelled flow's modal pops on the next tick.
    //
    // Mutation: `cancel` bumping the generation without clearing the slot
    // reddens this row.
    #[test]
    fn cancel_clears_a_step_that_already_landed() {
        let step = step();
        let ticket = step.issue();
        step.deliver(
            ticket,
            lca_ui::LoginNext::Message("landed, not polled".to_string()),
        );
        step.cancel();
        assert!(
            step.take().is_none(),
            "a cancel clears a landed step, so it cannot pop after Escape"
        );
    }

    // Verifies: gh #637 item 2 - a writer's own side effect is gated by the same
    // ticket. `/model`'s endpoint consent writes the discovered rows beside its
    // step; rows that outlived their attempt would pop the model picker later.
    #[test]
    fn a_side_effect_is_gated_by_its_ticket_too() {
        let step = step();
        let abandoned = step.issue();
        step.cancel();
        assert!(
            !step.is_current(abandoned),
            "a cancelled ticket is not current, so a side effect is skipped"
        );
        let live = step.issue();
        assert!(step.is_current(live), "and a fresh ticket is");
    }

    // Verifies: #102 - generations order overlapping steps: only the
    // latest lands, and a superseded delivery never overwrites it.
    #[test]
    fn only_the_latest_generation_lands() {
        let step = step();
        let first = step.issue();
        let second = step.issue();
        step.deliver(first, lca_ui::LoginNext::Message("first".to_string()));
        assert!(step.take().is_none(), "the older step is dropped");
        step.deliver(second, lca_ui::LoginNext::Message("second".to_string()));
        match step.take() {
            Some(lca_ui::LoginNext::Message(text)) => assert_eq!(text, "second"),
            other => panic!("the latest step must land, got {other:?}"),
        }
        step.deliver(first, lca_ui::LoginNext::Message("first again".to_string()));
        assert!(step.take().is_none(), "a replay never overwrites");
    }
}
