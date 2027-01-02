//! The single-thread executor (gh #688): thread-local task map, per-future
//! wake flags, a `BTreeMap` of timers and nested `block_on`.
//!
//! Compiled on every target with no wasm-only code so its unit tests run
//! natively. On `wasm32-wasip2` `rt` re-exports this module; natively the
//! binary does not call it and the linker drops it.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

pub use super::IdleWait;
use super::{Blocking, BlockingInner, Elapsed, MAX_IDLE};

struct Flag(AtomicBool);

impl Flag {
    fn new(set: bool) -> Arc<Flag> {
        Arc::new(Flag(AtomicBool::new(set)))
    }

    fn take(&self) -> bool {
        self.0.swap(false, Ordering::SeqCst)
    }

    fn is_set(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

impl Wake for Flag {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::SeqCst);
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.0.store(true, Ordering::SeqCst);
    }
}

struct Task {
    wake: Arc<Flag>,
    future: Option<Pin<Box<dyn Future<Output = ()>>>>,
}

#[derive(Default)]
struct ExecutorState {
    next_task: u64,
    next_timer: u64,
    tasks: BTreeMap<u64, Task>,
    timers: BTreeMap<(Instant, u64), Waker>,
}

struct SleepIdle;

impl IdleWait for SleepIdle {
    fn idle(&self, max: Duration) {
        if !max.is_zero() {
            std::thread::sleep(max);
        }
    }

    fn has_sources(&self) -> bool {
        false
    }
}

thread_local! {
    static STATE: RefCell<ExecutorState> = RefCell::new(ExecutorState::default());
    static IDLE: RefCell<Rc<dyn IdleWait>> = RefCell::new(Rc::new(SleepIdle));
}

/// Replace the wait installed before, if any.
pub fn install_idle(wait: Rc<dyn IdleWait>) {
    IDLE.with(|idle| {
        *idle.borrow_mut() = wait;
    });
}

fn current_idle() -> Rc<dyn IdleWait> {
    IDLE.with(|idle| idle.borrow().clone())
}

/// Run blocking work inline at the first poll; no thread and no pool exist
/// on this target.
pub fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Blocking<T> {
    Blocking {
        inner: BlockingInner::Local(Some(Box::new(work))),
    }
}

/// Sleep until `duration` has passed. Dropping the future removes its timer.
pub fn sleep(duration: Duration) -> impl Future<Output = ()> + Send {
    Sleep {
        deadline: Instant::now() + duration,
        key: None,
    }
}

struct Sleep {
    deadline: Instant,
    key: Option<(Instant, u64)>,
}

impl Sleep {
    fn remove_timer(key: (Instant, u64)) {
        let _ = STATE.try_with(|state| {
            state.borrow_mut().timers.remove(&key);
        });
    }
}

impl Future for Sleep {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let this = self.as_mut().get_mut();
        let now = Instant::now();
        if now >= this.deadline {
            if let Some(key) = this.key.take() {
                Self::remove_timer(key);
            }
            return Poll::Ready(());
        }
        let key = match this.key {
            Some(key) => key,
            None => {
                let id = STATE.with(|state| {
                    let mut state = state.borrow_mut();
                    let id = state.next_timer;
                    state.next_timer += 1;
                    id
                });
                let key = (this.deadline, id);
                this.key = Some(key);
                key
            }
        };
        STATE.with(|state| {
            state.borrow_mut().timers.insert(key, cx.waker().clone());
        });
        Poll::Pending
    }
}

impl Drop for Sleep {
    fn drop(&mut self) {
        if let Some(key) = self.key.take() {
            Self::remove_timer(key);
        }
    }
}

/// Run `future` with a time limit.
pub async fn timeout<F: Future>(limit: Duration, future: F) -> Result<F::Output, Elapsed> {
    let mut future = std::pin::pin!(future);
    let mut timer = std::pin::pin!(sleep(limit));
    std::future::poll_fn(|cx| {
        if let Poll::Ready(value) = future.as_mut().poll(cx) {
            return Poll::Ready(Ok(value));
        }
        match timer.as_mut().poll(cx) {
            Poll::Ready(()) => Poll::Ready(Err(Elapsed)),
            Poll::Pending => Poll::Pending,
        }
    })
    .await
}

/// Let pending events in between two pieces of synchronous work: one zero
/// wait through the installed [`IdleWait`].
pub fn checkpoint() {
    current_idle().idle(Duration::ZERO);
}

/// A handle to a task started by [`spawn_local`]; awaiting it yields the
/// task's value. Dropping it detaches the task.
pub struct LocalTask<T> {
    state: Rc<RefCell<LocalState<T>>>,
}

struct LocalState<T> {
    value: Option<T>,
    waker: Option<Waker>,
}

impl<T> Unpin for LocalTask<T> {}

impl<T> Future for LocalTask<T> {
    type Output = T;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<T> {
        let this = self.get_mut();
        let ready = {
            let mut state = this.state.borrow_mut();
            if let Some(value) = state.value.take() {
                Some(value)
            } else {
                state.waker = Some(cx.waker().clone());
                None
            }
        };
        match ready {
            Some(value) => Poll::Ready(value),
            None => Poll::Pending,
        }
    }
}

/// Start a task on this thread's executor. Awaiting the handle gives the
/// value; dropping the handle detaches the task.
pub fn spawn_local<T: 'static>(
    name: &'static str,
    task: impl Future<Output = T> + 'static,
) -> LocalTask<T> {
    let state = Rc::new(RefCell::new(LocalState {
        value: None,
        waker: None,
    }));
    let task_state = state.clone();
    let wrapper = async move {
        lca_debug::core::event("rt.task", &format!("name={name} start"));
        let value = task.await;
        let waker = {
            let mut state = task_state.borrow_mut();
            state.value = Some(value);
            state.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
        lca_debug::core::event("rt.task", &format!("name={name} end"));
    };
    let wake = Flag::new(true);
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        let id = state.next_task;
        state.next_task += 1;
        state.tasks.insert(
            id,
            Task {
                wake,
                future: Some(Box::pin(wrapper)),
            },
        );
    });
    LocalTask { state }
}

fn run_ready_tasks() {
    let ids: Vec<u64> = STATE.with(|state| {
        state
            .borrow()
            .tasks
            .iter()
            .filter(|(_, task)| task.future.is_some() && task.wake.is_set())
            .map(|(id, _)| *id)
            .collect()
    });
    for id in ids {
        let taken = STATE.with(|state| {
            let mut state = state.borrow_mut();
            let task = state.tasks.get_mut(&id)?;
            let future = task.future.take()?;
            task.wake.take();
            Some((future, task.wake.clone()))
        });
        let Some((mut future, flag)) = taken else {
            continue;
        };
        let waker = Waker::from(flag);
        let mut cx = Context::from_waker(&waker);
        let ready = future.as_mut().poll(&mut cx).is_ready();
        STATE.with(|state| {
            let mut state = state.borrow_mut();
            if ready {
                state.tasks.remove(&id);
            } else if let Some(task) = state.tasks.get_mut(&id) {
                task.future = Some(future);
            }
        });
    }
}

fn any_task_ready() -> bool {
    STATE.with(|state| {
        state
            .borrow()
            .tasks
            .values()
            .any(|task| task.future.is_some() && task.wake.is_set())
    })
}

fn fire_due_timers() {
    let now = Instant::now();
    let wakers: Vec<Waker> = STATE.with(|state| {
        let mut state = state.borrow_mut();
        let mut wakers = Vec::new();
        while let Some(key) = state.timers.keys().next().copied() {
            if key.0 > now {
                break;
            }
            if let Some(waker) = state.timers.remove(&key) {
                wakers.push(waker);
            }
        }
        wakers
    });
    for waker in wakers {
        waker.wake();
    }
}

fn next_deadline(now: Instant) -> Option<Duration> {
    STATE.with(|state| {
        state
            .borrow()
            .timers
            .keys()
            .next()
            .map(|(at, _)| at.saturating_duration_since(now))
    })
}

/// Drive a future to completion on this thread's executor, serving local
/// tasks and timers while it waits. A nested call finishes inside a poll
/// without re-polling any future already on the stack.
///
/// # Panics
///
/// Panics with `nothing can wake this future` when the future is pending, no
/// task is ready, no timer is pending and the installed [`IdleWait`] reports
/// no event sources: waiting could only hang.
#[allow(clippy::panic)] // gh #688 rule 5: a test fails by name instead of hanging.
pub fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = std::pin::pin!(future);
    let flag = Flag::new(true);
    let waker = Waker::from(flag.clone());
    let mut cx = Context::from_waker(&waker);
    loop {
        if flag.take()
            && let Poll::Ready(value) = future.as_mut().poll(&mut cx)
        {
            return value;
        }
        run_ready_tasks();
        fire_due_timers();
        let now = Instant::now();
        let busy = flag.is_set() || any_task_ready();
        let next = next_deadline(now);
        let idle = current_idle();
        if !busy && next.is_none() && !idle.has_sources() {
            panic!("nothing can wake this future");
        }
        let max = if busy {
            Duration::ZERO
        } else {
            next.map_or(MAX_IDLE, |left| left.min(MAX_IDLE))
        };
        idle.idle(max);
        fire_due_timers();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use std::cell::Cell;

    struct Recorder {
        waits: Rc<RefCell<Vec<Duration>>>,
        sources: bool,
    }

    impl IdleWait for Recorder {
        fn idle(&self, max: Duration) {
            self.waits.borrow_mut().push(max);
            if !max.is_zero() {
                std::thread::sleep(max);
            }
        }

        fn has_sources(&self) -> bool {
            self.sources
        }
    }

    fn install_recorder(sources: bool) -> Rc<RefCell<Vec<Duration>>> {
        let waits = Rc::new(RefCell::new(Vec::new()));
        install_idle(Rc::new(Recorder {
            waits: waits.clone(),
            sources,
        }));
        waits
    }

    fn reset_idle() {
        install_idle(Rc::new(SleepIdle));
    }

    // Verifies: gh #688 rule 1 - a nested block_on finishes inside a poll.
    #[test]
    fn a_nested_block_on_finishes_inside_a_poll() {
        reset_idle();
        let value = block_on(async {
            block_on(async {
                sleep(Duration::from_millis(2)).await;
                17
            })
        });
        assert_eq!(value, 17);
    }

    // Verifies: gh #688 rule 1 - a task waiting on the stack is never polled
    // again by the nested loop, even when something wakes it.
    #[test]
    fn a_task_waiting_on_the_stack_is_not_polled_again() {
        reset_idle();
        let polls = Rc::new(Cell::new(0));
        let stored: Rc<RefCell<Option<Waker>>> = Rc::new(RefCell::new(None));
        let polls_in = polls.clone();
        let stored_in = stored.clone();
        let done = spawn_local("stack", async move {
            polls_in.set(polls_in.get() + 1);
            let waker = std::future::poll_fn(|cx| {
                let waker = cx.waker().clone();
                *stored_in.borrow_mut() = Some(waker.clone());
                Poll::Ready(waker)
            })
            .await;
            waker.wake();
            block_on(async {
                if let Some(waker) = stored.borrow().clone() {
                    waker.wake();
                }
                sleep(Duration::from_millis(5)).await;
            });
            polls_in.set(polls_in.get() + 1);
        });
        block_on(done);
        assert_eq!(polls.get(), 2, "the stacked task ran only on its own turns");
    }

    // Verifies: gh #688 rule 1 - another task runs while one waits
    // synchronously through a nested block_on.
    #[test]
    fn other_tasks_run_while_one_waits_synchronously() {
        reset_idle();
        let ran = Rc::new(Cell::new(false));
        let ran_in = ran.clone();
        let value = block_on(async move {
            let task = spawn_local("bg", async move {
                ran_in.set(true);
                9u8
            });
            block_on(task)
        });
        assert_eq!(value, 9);
        assert!(ran.get());
    }

    // Verifies: gh #688 rule 4 - a self-waking future still calls idle, so
    // events can arrive.
    #[test]
    fn a_self_waking_future_still_lets_events_in() {
        let waits = install_recorder(false);
        let mut left = 3u8;
        let value = block_on(std::future::poll_fn(move |cx| {
            if left == 0 {
                Poll::Ready(7)
            } else {
                left -= 1;
                cx.waker().wake_by_ref();
                Poll::Pending
            }
        }));
        reset_idle();
        assert_eq!(value, 7);
        assert!(waits.borrow().len() >= 3, "idle ran on every busy turn");
        assert!(waits.borrow().iter().all(|wait| wait.is_zero()));
    }

    // Verifies: gh #688 - dropping a sleep future removes its timer.
    #[test]
    fn a_dropped_sleep_leaves_no_timer() {
        reset_idle();
        let mut sleep = Box::pin(sleep(Duration::from_secs(60)));
        let waker = Waker::from(Flag::new(false));
        let mut cx = Context::from_waker(&waker);
        assert!(sleep.as_mut().poll(&mut cx).is_pending());
        assert_eq!(
            STATE.with(|state| state.borrow().timers.len()),
            1,
            "polling registers one timer"
        );
        drop(sleep);
        assert_eq!(
            STATE.with(|state| state.borrow().timers.len()),
            0,
            "dropping removes it"
        );
    }

    // Verifies: gh #688 rule 4 - the wait is never longer than the next timer
    // and never longer than MAX_IDLE.
    #[test]
    fn the_wait_is_never_longer_than_the_next_timer() {
        let waits = install_recorder(false);
        block_on(sleep(Duration::from_millis(20)));
        reset_idle();
        let waits = waits.borrow();
        assert!(!waits.is_empty());
        assert!(
            waits.iter().all(|wait| *wait <= Duration::from_millis(20)),
            "waits never exceed the timer: {waits:?}"
        );
        assert!(
            waits.iter().all(|wait| *wait <= MAX_IDLE),
            "waits are capped at MAX_IDLE: {waits:?}"
        );
        assert!(waits.iter().any(|wait| !wait.is_zero()));
    }

    // Verifies: gh #688 rule 5 - a wait nothing can end panics by name.
    #[test]
    fn a_wait_that_nothing_can_end_panics_by_name() {
        reset_idle();
        let outcome = std::panic::catch_unwind(|| {
            block_on(std::future::pending::<()>());
        });
        let error = outcome.expect_err("pending with no source must panic");
        let message = error
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| error.downcast_ref::<&str>().copied())
            .expect("panic carries a message");
        assert!(
            message.contains("nothing can wake this future"),
            "names the rule: {message}"
        );
    }

    // Verifies: gh #688 - a spawned task delivers its value when awaited and
    // stays detached when its handle drops.
    #[test]
    fn a_local_task_delivers_its_value_and_dropping_detaches() {
        reset_idle();
        let value = block_on(async {
            let task = spawn_local("value", async { 42 });
            task.await
        });
        assert_eq!(value, 42);

        let flag = Rc::new(Cell::new(false));
        let flag_in = flag.clone();
        let handle = spawn_local("detached", async move {
            flag_in.set(true);
        });
        drop(handle);
        block_on(async {
            sleep(Duration::from_millis(1)).await;
        });
        assert!(flag.get(), "dropping the handle does not cancel the task");
    }

    // Verifies: gh #688 - `blocking` runs only when polled, not at creation.
    #[test]
    fn blocking_runs_inline_at_the_first_poll() {
        reset_idle();
        let ran = Arc::new(AtomicBool::new(false));
        let ran_in = ran.clone();
        let work = blocking(move || {
            ran_in.store(true, Ordering::SeqCst);
            5u8
        });
        assert!(!ran.load(Ordering::SeqCst), "creating it does nothing");
        let value = block_on(work).expect("work succeeds");
        assert_eq!(value, 5);
        assert!(ran.load(Ordering::SeqCst));
    }

    // Verifies: gh #688 - the local timeout returns the value or Elapsed.
    #[test]
    fn timeout_returns_the_value_or_elapsed() {
        reset_idle();
        let value = block_on(timeout(Duration::from_millis(50), async { 3 }));
        assert_eq!(value, Ok(3));
        let elapsed = block_on(timeout(
            Duration::from_millis(5),
            std::future::pending::<()>(),
        ));
        assert_eq!(elapsed, Err(Elapsed));
    }

    // Verifies: gh #688 - due timers fire in deadline order, deterministic
    // without sleeping (real-time sleeps can make both due in one wake).
    #[test]
    fn timers_fire_in_deadline_order() {
        struct RecordWake {
            label: &'static str,
            order: std::sync::Arc<std::sync::Mutex<Vec<&'static str>>>,
        }
        impl Wake for RecordWake {
            fn wake(self: std::sync::Arc<Self>) {
                self.order
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(self.label);
            }
            fn wake_by_ref(self: &std::sync::Arc<Self>) {
                self.order
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(self.label);
            }
        }
        let order = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let now = Instant::now();
        let early = now
            .checked_sub(Duration::from_millis(10))
            .expect("test process has run over 10 ms");
        let late = now
            .checked_sub(Duration::from_millis(1))
            .expect("test process has run over 1 ms");
        let late_waker = Waker::from(std::sync::Arc::new(RecordWake {
            label: "late",
            order: order.clone(),
        }));
        let early_waker = Waker::from(std::sync::Arc::new(RecordWake {
            label: "early",
            order: order.clone(),
        }));
        STATE.with(|state| {
            let mut state = state.borrow_mut();
            state.timers.clear();
            // Insert the later deadline first with a lower tie-breaker id, so
            // only the deadline itself puts it after the earlier one.
            state.timers.insert((late, 0), late_waker);
            state.timers.insert((early, 1), early_waker);
        });
        fire_due_timers();
        let got = order
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        assert_eq!(got, ["early", "late"]);
    }
}
