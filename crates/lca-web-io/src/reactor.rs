//! The event reactor every embedding component shares (gh #690, ADR-0061):
//! one blocking `io.wait`, routed in two steps so no handler runs while the
//! reactor state is borrowed.
//!
//! State is thread-local and reached only through functions, so [`Completion`]
//! is `Send` and fits a `DispatchFuture`. Everything here calls the single
//! thread executor in `lca_tools::rt::local` directly; natively that is the
//! executor the tests need instead of Tokio.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use lca_tools::rt::local::{self, IdleWait};

use crate::types::{Event, Op, Outcome};

/// One operation submitted through [`submit`], polled to its [`Outcome`].
pub struct Completion {
    id: u64,
    finished: bool,
}

impl std::fmt::Debug for Completion {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Completion")
            .field("id", &self.id)
            .field("finished", &self.finished)
            .finish()
    }
}

impl Future for Completion {
    type Output = Outcome;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Outcome> {
        let this = self.get_mut();
        if this.finished {
            return Poll::Pending;
        }
        let id = this.id;
        let outcome = STATE.with(|state| {
            let mut state = state.borrow_mut();
            let request = state.requests.get_mut(&id)?;
            if let Some(outcome) = request.outcome.take() {
                Some(outcome)
            } else {
                request.waker = Some(cx.waker().clone());
                None
            }
        });
        match outcome {
            Some(outcome) => {
                this.finished = true;
                STATE.with(|state| {
                    state.borrow_mut().requests.remove(&id);
                });
                Poll::Ready(outcome)
            }
            None => Poll::Pending,
        }
    }
}

impl Drop for Completion {
    fn drop(&mut self) {
        if !self.finished {
            abort(self.id);
        }
    }
}

impl Completion {
    /// The request id the host assigned (the HTTP body is named by it).
    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    /// Hand the id to a streaming caller (the command adapter) that polls the
    /// request itself; disarms this completion's abort-on-drop.
    pub(crate) fn into_id(mut self) -> u64 {
        self.finished = true;
        self.id
    }
}

/// The host side of the reactor: submit an operation, abort one, wait for
/// events. Only [`HostIo::wait`] blocks.
pub trait HostIo {
    /// Start one operation and return its request id. Never blocks.
    fn submit(&self, op: Op) -> u64;
    /// Abort one request; no outcome follows and unknown ids are ignored.
    fn abort(&self, id: u64);
    /// Wait for events, at most 256, returning when one arrives or the timeout
    /// passes.
    fn wait(&self, timeout_ms: Option<u32>) -> Vec<Event>;
}

/// A sibling module's frame handler; neither call may wait.
pub trait SiblingHandler {
    /// One frame arrived from the sibling.
    fn on_message(&self, frame: Vec<u8>);
    /// The sibling exited with this reason.
    fn on_exit(&self, reason: String);
}

/// The turn was cancelled while something waited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("the turn was cancelled")
    }
}

impl std::error::Error for Cancelled {}

/// Guards one numbered turn: its drop ends it, so a later cancel for the same
/// number is ignored.
pub struct TurnGuard {
    turn: u32,
}

impl Drop for TurnGuard {
    fn drop(&mut self) {
        STATE.with(|state| {
            let mut state = state.borrow_mut();
            if state
                .current
                .as_ref()
                .is_some_and(|current| current.turn == self.turn)
            {
                state.current = None;
            }
        });
    }
}

struct Request {
    outcome: Option<Outcome>,
    waker: Option<Waker>,
    output: Vec<u8>,
}

impl Request {
    fn new() -> Request {
        Request {
            outcome: None,
            waker: None,
            output: Vec::new(),
        }
    }
}

struct TurnState {
    turn: u32,
    on_cancel: Rc<dyn Fn()>,
    cancelled: bool,
}

struct ReactorState {
    host: Option<Rc<dyn HostIo>>,
    requests: BTreeMap<u64, Request>,
    current: Option<TurnState>,
    next_key: u64,
    cancel_wakers: BTreeMap<u64, Waker>,
    siblings: BTreeMap<u32, Rc<dyn SiblingHandler>>,
    terminal: Option<Rc<dyn Fn(Event)>>,
    synthetic_next: u64,
}

impl ReactorState {
    fn new() -> ReactorState {
        ReactorState {
            host: None,
            requests: BTreeMap::new(),
            current: None,
            next_key: 1,
            cancel_wakers: BTreeMap::new(),
            siblings: BTreeMap::new(),
            terminal: None,
            synthetic_next: 1,
        }
    }
}

thread_local! {
    static STATE: RefCell<ReactorState> = RefCell::new(ReactorState::new());
    static SERVICE_DEPTH: Cell<u32> = const { Cell::new(0) };
}

struct ReactorIdle;

impl IdleWait for ReactorIdle {
    fn idle(&self, max: Duration) {
        pump(Some(ceil_millis(max)));
    }

    fn has_sources(&self) -> bool {
        true
    }
}

fn ceil_millis(max: Duration) -> u32 {
    if max.is_zero() {
        return 0;
    }
    let nanos = max.as_nanos();
    let millis = nanos.div_ceil(1_000_000);
    u32::try_from(millis).unwrap_or(u32::MAX)
}

/// Install the host for this thread (once per instance) and make the local
/// executor wait through its `wait`.
pub fn install(host: Rc<dyn HostIo>) {
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        *state = ReactorState::new();
        state.host = Some(host);
    });
    local::install_idle(Rc::new(ReactorIdle));
}

fn pump(timeout_ms: Option<u32>) {
    let host = STATE.with(|state| state.borrow().host.clone());
    if let Some(host) = host {
        let events = host.wait(timeout_ms);
        for event in events {
            route(event);
        }
    }
}

fn route(event: Event) {
    match event {
        Event::Completed(id, outcome) => {
            let waker = STATE.with(|state| {
                let mut state = state.borrow_mut();
                let request = state.requests.get_mut(&id)?;
                if request.outcome.is_none() {
                    request.outcome = Some(outcome);
                }
                request.waker.take()
            });
            if let Some(waker) = waker {
                waker.wake();
            }
        }
        Event::ExecOutput(id, bytes) => {
            let waker = STATE.with(|state| {
                let mut state = state.borrow_mut();
                let request = state.requests.get_mut(&id)?;
                request.output.extend_from_slice(&bytes);
                request.waker.take()
            });
            if let Some(waker) = waker {
                waker.wake();
            }
        }
        Event::Cancel(turn) => {
            let (callback, wakers) = STATE.with(|state| {
                let mut state = state.borrow_mut();
                let callback = {
                    let Some(current) = state.current.as_mut() else {
                        return (None, Vec::new());
                    };
                    if current.turn != turn {
                        return (None, Vec::new());
                    }
                    current.cancelled = true;
                    current.on_cancel.clone()
                };
                let wakers = state.cancel_wakers.values().cloned().collect();
                (Some(callback), wakers)
            });
            if let Some(callback) = callback {
                callback();
            }
            for waker in wakers {
                waker.wake();
            }
        }
        Event::SiblingMessage(id, frame) => {
            let handler = STATE.with(|state| state.borrow().siblings.get(&id).cloned());
            if let Some(handler) = handler {
                handler.on_message(frame);
            }
        }
        Event::SiblingExited(id, reason) => {
            let handler = STATE.with(|state| state.borrow_mut().siblings.remove(&id));
            if let Some(handler) = handler {
                handler.on_exit(reason);
            }
        }
        Event::Input(_) | Event::Resize(_, _) | Event::Control(_) => {
            let handler = STATE.with(|state| state.borrow().terminal.clone());
            if let Some(handler) = handler {
                handler(event);
            }
        }
    }
}

/// Submit one operation; the returned completion is `Send` and aborts the
/// request when dropped before it completes.
pub fn submit(op: Op) -> Completion {
    let host = STATE.with(|state| state.borrow().host.clone());
    match host {
        Some(host) => {
            let id = host.submit(op);
            STATE.with(|state| {
                state.borrow_mut().requests.insert(id, Request::new());
            });
            Completion {
                id,
                finished: false,
            }
        }
        None => {
            let id = STATE.with(|state| {
                let mut state = state.borrow_mut();
                let id = state.synthetic_next;
                state.synthetic_next += 1;
                state.requests.insert(
                    id,
                    Request {
                        outcome: Some(Outcome::Failed("no host is installed".to_string())),
                        waker: None,
                        output: Vec::new(),
                    },
                );
                id
            });
            Completion {
                id,
                finished: false,
            }
        }
    }
}

/// Abort one request: no outcome follows, and unknown ids are ignored.
pub fn abort(id: u64) {
    let host = STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.requests.remove(&id);
        state.host.clone()
    });
    if let Some(host) = host {
        host.abort(id);
    }
}

/// Wait for one completion, racing it with the current turn's cancellation.
pub fn wait_for(completion: Completion) -> Result<Outcome, Cancelled> {
    debug_assert!(
        SERVICE_DEPTH.with(|depth| depth.get()) == 0,
        "wait_for was called while a service task was being polled; await the completion instead"
    );
    let mut completion = std::pin::pin!(completion);
    let mut cancelled_future = std::pin::pin!(cancelled());
    local::block_on(std::future::poll_fn(|cx| {
        if let Poll::Ready(()) = cancelled_future.as_mut().poll(cx) {
            return Poll::Ready(Err(Cancelled));
        }
        match completion.as_mut().poll(cx) {
            Poll::Ready(outcome) => Poll::Ready(Ok(outcome)),
            Poll::Pending => Poll::Pending,
        }
    }))
}

/// Begin one numbered turn; `on_cancel` runs when a cancel names it.
pub fn begin_turn(turn: u32, on_cancel: Rc<dyn Fn()>) -> TurnGuard {
    STATE.with(|state| {
        state.borrow_mut().current = Some(TurnState {
            turn,
            on_cancel,
            cancelled: false,
        });
    });
    TurnGuard { turn }
}

/// Completes when the current turn is cancelled.
pub fn cancelled() -> impl Future<Output = ()> + Send {
    CancelledFuture { key: None }
}

struct CancelledFuture {
    key: Option<u64>,
}

impl Future for CancelledFuture {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let this = self.get_mut();
        let already = STATE.with(|state| {
            state
                .borrow()
                .current
                .as_ref()
                .is_some_and(|current| current.cancelled)
        });
        if already {
            if let Some(key) = this.key.take() {
                STATE.with(|state| {
                    state.borrow_mut().cancel_wakers.remove(&key);
                });
            }
            return Poll::Ready(());
        }
        let key = match this.key {
            Some(key) => key,
            None => {
                let key = STATE.with(|state| {
                    let mut state = state.borrow_mut();
                    let key = state.next_key;
                    state.next_key += 1;
                    state.cancel_wakers.insert(key, cx.waker().clone());
                    key
                });
                this.key = Some(key);
                key
            }
        };
        STATE.with(|state| {
            if let Some(waker) = state.borrow_mut().cancel_wakers.get_mut(&key) {
                *waker = cx.waker().clone();
            }
        });
        Poll::Pending
    }
}

impl Drop for CancelledFuture {
    fn drop(&mut self) {
        if let Some(key) = self.key.take() {
            STATE.with(|state| {
                state.borrow_mut().cancel_wakers.remove(&key);
            });
        }
    }
}

/// Register a sibling's handler; `register` replaces an existing handler for
/// the same id.
pub fn register_sibling(id: u32, handler: Rc<dyn SiblingHandler>) {
    STATE.with(|state| {
        state.borrow_mut().siblings.insert(id, handler);
    });
}

/// Install the terminal event handler (used by #701); a second call replaces
/// the first.
pub fn on_terminal_event(handler: Rc<dyn Fn(Event)>) {
    STATE.with(|state| {
        state.borrow_mut().terminal = Some(handler);
    });
}

struct ServiceDepthGuard;

impl ServiceDepthGuard {
    fn enter() -> ServiceDepthGuard {
        SERVICE_DEPTH.with(|depth| depth.set(depth.get().saturating_add(1)));
        ServiceDepthGuard
    }
}

impl Drop for ServiceDepthGuard {
    fn drop(&mut self) {
        SERVICE_DEPTH.with(|depth| depth.set(depth.get().saturating_sub(1)));
    }
}

struct ServiceTask<F: Future> {
    inner: Pin<Box<F>>,
}

impl<F: Future> Future for ServiceTask<F> {
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        let _guard = ServiceDepthGuard::enter();
        self.get_mut().inner.as_mut().poll(cx)
    }
}

/// Mark a future as a service task: while it is polled, [`wait_for`] fails its
/// debug assertion (rule 2).
pub fn service_task<F: Future>(task: F) -> impl Future<Output = F::Output> {
    ServiceTask {
        inner: Box::pin(task),
    }
}

/// What one poll of a streaming command request produced.
pub(crate) enum ExecPoll {
    /// The next buffered output bytes.
    Output(Vec<u8>),
    /// The request ended.
    Done(Outcome),
}

/// Poll one command request for output or its end (used by `exec.rs`).
pub(crate) fn poll_exec(id: u64, cx: &mut Context<'_>) -> Poll<ExecPoll> {
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        let outcome = {
            let Some(request) = state.requests.get_mut(&id) else {
                return Poll::Pending;
            };
            if !request.output.is_empty() {
                return Poll::Ready(ExecPoll::Output(std::mem::take(&mut request.output)));
            }
            if let Some(outcome) = request.outcome.take() {
                outcome
            } else {
                request.waker = Some(cx.waker().clone());
                return Poll::Pending;
            }
        };
        state.requests.remove(&id);
        Poll::Ready(ExecPoll::Done(outcome))
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::types::Decision;
    use std::collections::VecDeque;

    #[derive(Default)]
    struct ScriptState {
        next: u64,
        aborted: Vec<u64>,
        waits: Vec<Option<u32>>,
        queued: VecDeque<Vec<Event>>,
    }

    struct ScriptHost {
        state: Rc<RefCell<ScriptState>>,
    }

    impl HostIo for ScriptHost {
        fn submit(&self, _op: Op) -> u64 {
            let mut state = self.state.borrow_mut();
            state.next += 1;
            state.next
        }

        fn abort(&self, id: u64) {
            self.state.borrow_mut().aborted.push(id);
        }

        fn wait(&self, timeout_ms: Option<u32>) -> Vec<Event> {
            let mut state = self.state.borrow_mut();
            state.waits.push(timeout_ms);
            state.queued.pop_front().unwrap_or_default()
        }
    }

    fn install_script() -> (Rc<RefCell<ScriptState>>, Rc<dyn HostIo>) {
        let state = Rc::new(RefCell::new(ScriptState::default()));
        let host: Rc<dyn HostIo> = Rc::new(ScriptHost {
            state: state.clone(),
        });
        install(host.clone());
        (state, host)
    }

    // Verifies: gh #690 - a synchronous wait still serves another request's
    // completion through the same reactor.
    #[test]
    fn a_nested_wait_still_delivers_another_requests_completion() {
        let (state, _host) = install_script();
        state.borrow_mut().queued.push_back(vec![
            Event::Completed(2, Outcome::Decided(Decision::Deny)),
            Event::Completed(1, Outcome::Decided(Decision::Always)),
        ]);
        let first = submit(Op::AskPermission("one".to_string()));
        let second = submit(Op::AskPermission("two".to_string()));
        let got_second = Rc::new(RefCell::new(None));
        let got_second_in = got_second.clone();
        let task = local::spawn_local("second", async move {
            let outcome = second.await;
            *got_second_in.borrow_mut() = Some(outcome);
        });
        let outcome = wait_for(first).expect("first completes");
        local::block_on(task);
        assert_eq!(outcome, Outcome::Decided(Decision::Always));
        assert_eq!(
            got_second.borrow().clone(),
            Some(Outcome::Decided(Decision::Deny))
        );
    }

    // Verifies: gh #690 - a cancel naming another turn neither fires the
    // current turn's callback nor releases its waiters.
    #[test]
    fn a_cancel_for_another_turn_is_ignored() {
        let (state, _host) = install_script();
        let fired = Rc::new(Cell::new(false));
        let fired_in = fired.clone();
        let _guard = begin_turn(5, Rc::new(move || fired_in.set(true)));
        state.borrow_mut().queued.push_back(vec![Event::Cancel(6)]);
        local::checkpoint();
        assert!(!fired.get(), "cancel for turn 6 left turn 5 alone");
        assert!(
            local::block_on(local::timeout(Duration::from_millis(5), cancelled())).is_err(),
            "turn 5 is still waiting after a cancel for another turn"
        );
        state.borrow_mut().queued.push_back(vec![Event::Cancel(5)]);
        local::checkpoint();
        assert!(fired.get(), "cancel for turn 5 fired its callback");
        assert!(
            local::block_on(local::timeout(Duration::from_millis(5), cancelled())).is_ok(),
            "turn 5's waiter completes after its cancel"
        );
    }

    // Verifies: gh #690 - dropping a completion aborts its request, and a
    // late outcome for the unknown id is dropped silently.
    #[test]
    fn a_dropped_completion_aborts_and_its_late_outcome_is_ignored() {
        let (state, _host) = install_script();
        let dropped = submit(Op::AskPermission("dropped".to_string()));
        drop(dropped);
        assert_eq!(state.borrow().aborted, vec![1]);
        state
            .borrow_mut()
            .queued
            .push_back(vec![Event::Completed(1, Outcome::Decided(Decision::Once))]);
        local::checkpoint();
        let kept = submit(Op::AskPermission("kept".to_string()));
        state.borrow_mut().queued.push_back(vec![Event::Completed(
            2,
            Outcome::Decided(Decision::Always),
        )]);
        let outcome = wait_for(kept).expect("kept completes");
        assert_eq!(outcome, Outcome::Decided(Decision::Always));
    }

    // Verifies: gh #690 - a sub-millisecond wait is rounded up to whole
    // milliseconds instead of rounding down to a spin.
    #[test]
    fn a_sub_millisecond_wait_is_rounded_up() {
        let (state, _host) = install_script();
        local::block_on(local::sleep(Duration::from_micros(400)));
        let waits = state.borrow().waits.clone();
        assert!(
            waits.contains(&Some(1)),
            "a 0.4 ms wait asked the host for 1 ms: {waits:?}"
        );
        assert!(
            waits
                .iter()
                .all(|wait| wait.is_none_or(|ms| ms == 0 || ms >= 1)),
            "no wait rounded down to zero: {waits:?}"
        );
    }

    // Verifies: gh #690 - two permission questions can complete in either
    // order and each waiter gets its own answer.
    #[test]
    fn two_permission_questions_can_be_answered_in_either_order() {
        let (state, _host) = install_script();
        let first = submit(Op::AskPermission("first".to_string()));
        let second = submit(Op::AskPermission("second".to_string()));
        state.borrow_mut().queued.push_back(vec![
            Event::Completed(2, Outcome::Decided(Decision::Deny)),
            Event::Completed(1, Outcome::Decided(Decision::Always)),
        ]);
        assert_eq!(
            wait_for(first).expect("first completes"),
            Outcome::Decided(Decision::Always)
        );
        assert_eq!(
            wait_for(second).expect("second completes"),
            Outcome::Decided(Decision::Deny)
        );
    }

    // Verifies: gh #690 - a synchronous wait inside a polled service task
    // fails the debug assertion rule 2 is.
    #[test]
    fn a_synchronous_wait_inside_a_service_task_fails_the_debug_assertion() {
        let (_state, _host) = install_script();
        let completion = submit(Op::AskPermission("blocked".to_string()));
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            local::block_on(service_task(async move {
                let _ = wait_for(completion);
            }));
        }));
        assert!(
            outcome.is_err(),
            "wait_for inside a service task must fail the debug assertion"
        );
    }
}
