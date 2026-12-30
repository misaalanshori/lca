//! Spike for gh #683: one agent thread, one blocking wait (`io.wait`).
//!
//! The executor is the `rt::local` design from gh #688 section 4: per-future
//! wake flags, a task map, a timer map, and a single `io::wait` call as the
//! only blocking point. The interface and turn tasks stand in for the two
//! production tasks that issue #701 will run on this executor.

mod bindings {
    wit_bindgen::generate!({
        path: "../wit",
        world: "spike",
    });
}

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

use bindings::spike::wait::io::{self, Event};

const IDLE_TOTAL: Duration = Duration::from_secs(90);
const STALL_LIMIT: Duration = Duration::from_secs(5);
const SLEEP_MS: u64 = 5;
const YIELD_EVERY_CHUNKS: u32 = 100;
const NESTED_EVERY_CHUNKS: u32 = 1_000;

/// The per-kind totals the component expects for a mode.
#[derive(Clone, Copy, Default)]
struct Totals {
    chunks: u32,
    inputs: u32,
    controls: u32,
}

fn totals_for(mode: &str) -> Totals {
    match mode {
        "latency" => Totals {
            chunks: 10_000,
            inputs: 1_000,
            controls: 0,
        },
        "loss" => Totals {
            chunks: 7_000,
            inputs: 2_500,
            controls: 500,
        },
        _ => Totals::default(),
    }
}

#[derive(Default)]
struct KindStats {
    seen_unique: u32,
    repeated: u32,
    out_of_order: u32,
    next_seq: u32,
    ids: BTreeSet<u32>,
}

impl KindStats {
    fn record(&mut self, id: u32) {
        if !self.ids.insert(id) {
            self.repeated += 1;
            return;
        }
        self.seen_unique += 1;
        if id != self.next_seq {
            self.out_of_order += 1;
        }
        self.next_seq = id + 1;
    }

    fn missing(&self, total: u32) -> u32 {
        total.saturating_sub(self.seen_unique)
    }
}

struct State {
    totals: Totals,
    idle: bool,
    tick: Duration,
    chunks: KindStats,
    inputs: KindStats,
    controls: KindStats,
    pending_chunks: VecDeque<u32>,
    pending_inputs: VecDeque<(u32, f64)>,
    pending_controls: VecDeque<u32>,
    handled_inputs: u32,
    handled_controls: u32,
    processed_chunks: u32,
    chunk_waker: Option<Waker>,
    input_waker: Option<Waker>,
    root_waker: Option<Waker>,
    last_event_at: Instant,
    late_ms: f64,
}

impl State {
    fn new(mode: &str) -> Self {
        let idle = mode.starts_with("idle");
        let tick = if mode == "idle-1000" {
            Duration::from_millis(1_000)
        } else {
            Duration::from_millis(50)
        };
        Self {
            totals: totals_for(mode),
            idle,
            tick,
            chunks: KindStats::default(),
            inputs: KindStats::default(),
            controls: KindStats::default(),
            pending_chunks: VecDeque::new(),
            pending_inputs: VecDeque::new(),
            pending_controls: VecDeque::new(),
            handled_inputs: 0,
            handled_controls: 0,
            processed_chunks: 0,
            chunk_waker: None,
            input_waker: None,
            root_waker: None,
            last_event_at: Instant::now(),
            late_ms: 0.0,
        }
    }

    fn all_arrived(&self) -> bool {
        self.chunks.seen_unique == self.totals.chunks
            && self.inputs.seen_unique == self.totals.inputs
            && self.controls.seen_unique == self.totals.controls
    }

    fn all_processed(&self) -> bool {
        self.processed_chunks == self.totals.chunks
            && self.handled_inputs == self.totals.inputs
            && self.handled_controls == self.totals.controls
    }

    fn is_complete(&self) -> bool {
        self.all_arrived() && self.all_processed()
    }
}

struct Timer {
    deadline: Instant,
    waker: Waker,
}

struct Task {
    future: Option<Pin<Box<dyn Future<Output = ()>>>>,
    flag: Arc<Flag>,
    waker: Waker,
}

struct Flag(AtomicBool);

impl Flag {
    fn new() -> Arc<Self> {
        Arc::new(Self(AtomicBool::new(true)))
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

struct Rt {
    tasks: RefCell<BTreeMap<u64, Task>>,
    timers: RefCell<BTreeMap<u64, Timer>>,
    next_task: Cell<u64>,
    next_timer: Cell<u64>,
    state: RefCell<State>,
}

impl Rt {
    fn new(mode: &str) -> Self {
        Self {
            tasks: RefCell::new(BTreeMap::new()),
            timers: RefCell::new(BTreeMap::new()),
            next_task: Cell::new(1),
            next_timer: Cell::new(1),
            state: RefCell::new(State::new(mode)),
        }
    }

    fn next_timer_id(&self) -> u64 {
        let id = self.next_timer.get();
        self.next_timer.set(id + 1);
        id
    }
}

thread_local! {
    static RT: RefCell<Option<Rc<Rt>>> = const { RefCell::new(None) };
}

fn current_rt() -> Rc<Rt> {
    RT.with(|cell| {
        let mut slot = cell.borrow_mut();
        if let Some(rt) = slot.as_ref() {
            return rt.clone();
        }
        let rt = Rc::new(Rt::new(""));
        *slot = Some(rt.clone());
        rt
    })
}

fn reset_rt(mode: &str) -> Rc<Rt> {
    let rt = Rc::new(Rt::new(mode));
    RT.with(|cell| {
        *cell.borrow_mut() = Some(rt.clone());
    });
    rt
}

fn spawn_local<F: Future<Output = ()> + 'static>(future: F) {
    let rt = current_rt();
    let id = rt.next_task.get();
    rt.next_task.set(id + 1);
    let flag = Flag::new();
    let waker = Waker::from(flag.clone());
    rt.tasks.borrow_mut().insert(
        id,
        Task {
            future: Some(Box::pin(future)),
            flag,
            waker,
        },
    );
}

struct Sleep {
    deadline: Instant,
    id: u64,
    registered: bool,
}

impl Sleep {
    fn new(duration: Duration) -> Self {
        let rt = current_rt();
        Self {
            deadline: Instant::now() + duration,
            id: rt.next_timer_id(),
            registered: false,
        }
    }

    fn unregister(&mut self, rt: &Rc<Rt>) {
        if self.registered {
            rt.timers.borrow_mut().remove(&self.id);
            self.registered = false;
        }
    }
}

impl Future for Sleep {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let rt = current_rt();
        if Instant::now() >= self.deadline {
            self.unregister(&rt);
            return Poll::Ready(());
        }
        rt.timers.borrow_mut().insert(
            self.id,
            Timer {
                deadline: self.deadline,
                waker: cx.waker().clone(),
            },
        );
        self.registered = true;
        Poll::Pending
    }
}

impl Drop for Sleep {
    fn drop(&mut self) {
        if self.registered {
            RT.with(|cell| {
                if let Some(rt) = cell.borrow().as_ref() {
                    rt.timers.borrow_mut().remove(&self.id);
                }
            });
        }
    }
}

fn sleep(duration: Duration) -> Sleep {
    Sleep::new(duration)
}

fn fire_due_timers(rt: &Rc<Rt>) {
    let due: Vec<Waker> = {
        let mut timers = rt.timers.borrow_mut();
        let now = Instant::now();
        let keys: Vec<u64> = timers
            .iter()
            .filter(|(_, timer)| timer.deadline <= now)
            .map(|(id, _)| *id)
            .collect();
        keys.into_iter()
            .filter_map(|id| timers.remove(&id).map(|timer| timer.waker))
            .collect()
    };
    for waker in due {
        waker.wake();
    }
}

fn next_deadline(rt: &Rc<Rt>) -> Option<Duration> {
    let timers = rt.timers.borrow();
    let now = Instant::now();
    timers
        .values()
        .map(|timer| timer.deadline.saturating_duration_since(now))
        .min()
}

fn run_ready_tasks(rt: &Rc<Rt>) {
    let ready: Vec<(u64, Waker)> = {
        let tasks = rt.tasks.borrow();
        tasks
            .iter()
            .filter(|(_, task)| task.flag.take())
            .map(|(id, task)| (*id, task.waker.clone()))
            .collect()
    };
    for (id, waker) in ready {
        let future = {
            let mut tasks = rt.tasks.borrow_mut();
            tasks.get_mut(&id).and_then(|task| task.future.take())
        };
        let Some(mut future) = future else {
            continue;
        };
        let mut cx = Context::from_waker(&waker);
        let result = future.as_mut().poll(&mut cx);
        let mut tasks = rt.tasks.borrow_mut();
        if let Some(task) = tasks.get_mut(&id) {
            match result {
                Poll::Ready(()) => task.future = None,
                Poll::Pending => task.future = Some(future),
            }
        }
    }
}

fn any_task_ready(rt: &Rc<Rt>) -> bool {
    let tasks = rt.tasks.borrow();
    tasks
        .values()
        .any(|task| task.future.is_some() && task.flag.is_set())
}

fn wake_state_waiters(rt: &Rc<Rt>) {
    let to_wake: Vec<Waker> = {
        let mut state = rt.state.borrow_mut();
        let mut out = Vec::new();
        if state.is_complete() {
            if let Some(waker) = state.root_waker.take() {
                out.push(waker);
            }
        }
        out
    };
    for waker in to_wake {
        waker.wake();
    }
}

fn route(rt: &Rc<Rt>, event: Event) {
    let mut to_wake: Vec<Waker> = Vec::new();
    {
        let mut state = rt.state.borrow_mut();
        state.last_event_at = Instant::now();
        match event {
            Event::Chunk(id) => {
                state.chunks.record(id);
                state.pending_chunks.push_back(id);
                if let Some(waker) = state.chunk_waker.take() {
                    to_wake.push(waker);
                }
            }
            Event::Input((id, sent_at)) => {
                state.inputs.record(id);
                state.pending_inputs.push_back((id, sent_at));
                if let Some(waker) = state.input_waker.take() {
                    to_wake.push(waker);
                }
            }
            Event::Control(id) => {
                state.controls.record(id);
                state.pending_controls.push_back(id);
                if let Some(waker) = state.input_waker.take() {
                    to_wake.push(waker);
                }
            }
        }
        if state.is_complete() {
            if let Some(waker) = state.root_waker.take() {
                to_wake.push(waker);
            }
        }
    }
    for waker in to_wake {
        waker.wake();
    }
}

fn idle_wait(rt: &Rc<Rt>, max: Duration) {
    // Round up so a fractional millisecond does not wake early and spin
    // through io.wait(0) until the deadline.
    let ms = if max.is_zero() {
        0
    } else {
        max.as_nanos().div_ceil(1_000_000).min(u128::from(u32::MAX)) as u32
    };
    let events = io::wait(Some(ms));
    for event in events {
        route(rt, event);
    }
}

fn block_on<F: Future>(future: F) -> F::Output {
    let rt = current_rt();
    let mut future = std::pin::pin!(future);
    let flag = Flag::new();
    let waker = Waker::from(flag.clone());
    loop {
        if flag.take() {
            let mut cx = Context::from_waker(&waker);
            if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
                return value;
            }
        }
        run_ready_tasks(&rt);
        fire_due_timers(&rt);
        let busy = flag.is_set() || any_task_ready(&rt);
        let tick_cap = rt.state.borrow().tick;
        let max = if busy {
            Duration::ZERO
        } else {
            next_deadline(&rt).map_or(tick_cap, |left| left.min(tick_cap))
        };
        idle_wait(&rt, max);
        fire_due_timers(&rt);
    }
}

struct InterfaceWait {
    deadline: Instant,
    id: u64,
    registered: bool,
}

impl InterfaceWait {
    fn new(tick: Duration) -> Self {
        let rt = current_rt();
        Self {
            deadline: Instant::now() + tick,
            id: rt.next_timer_id(),
            registered: false,
        }
    }

    fn unregister(&mut self, rt: &Rc<Rt>) {
        if self.registered {
            rt.timers.borrow_mut().remove(&self.id);
            self.registered = false;
        }
    }
}

impl Future for InterfaceWait {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let rt = current_rt();
        let ready = {
            let mut state = rt.state.borrow_mut();
            if !state.pending_inputs.is_empty() || !state.pending_controls.is_empty() {
                true
            } else if Instant::now() >= self.deadline {
                true
            } else {
                state.input_waker = Some(cx.waker().clone());
                rt.timers.borrow_mut().insert(
                    self.id,
                    Timer {
                        deadline: self.deadline,
                        waker: cx.waker().clone(),
                    },
                );
                self.registered = true;
                false
            }
        };
        if ready {
            self.unregister(&rt);
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }
}

impl Drop for InterfaceWait {
    fn drop(&mut self) {
        if self.registered {
            RT.with(|cell| {
                if let Some(rt) = cell.borrow().as_ref() {
                    rt.timers.borrow_mut().remove(&self.id);
                }
            });
        }
    }
}

struct NextChunk;

impl Future for NextChunk {
    type Output = u32;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<u32> {
        let rt = current_rt();
        let mut state = rt.state.borrow_mut();
        if let Some(chunk) = state.pending_chunks.pop_front() {
            return Poll::Ready(chunk);
        }
        state.chunk_waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

fn paint(step: u32) -> String {
    let mut out = String::with_capacity(128);
    for i in 0..16 {
        out.push_str(&format!("{step:04}:{i:02} "));
    }
    out
}

async fn interface_task() {
    let mut step = 0u32;
    loop {
        let rt = current_rt();
        let (inputs, controls, tick) = {
            let mut state = rt.state.borrow_mut();
            (
                std::mem::take(&mut state.pending_inputs),
                std::mem::take(&mut state.pending_controls),
                state.tick,
            )
        };
        let input_count = inputs.len() as u32;
        let control_count = controls.len() as u32;
        for (id, sent_at) in inputs {
            io::handled(id, sent_at);
        }
        if input_count > 0 || control_count > 0 {
            {
                let mut state = rt.state.borrow_mut();
                state.handled_inputs += input_count;
                state.handled_controls += control_count;
            }
            wake_state_waiters(&rt);
        }
        step = step.wrapping_add(1);
        let painted = paint(step);
        let _ = std::hint::black_box(painted.len());
        InterfaceWait::new(tick).await;
    }
}

fn record_sleep(rt: &Rc<Rt>, elapsed: Duration) {
    let actual_ms = elapsed.as_secs_f64() * 1000.0;
    let late = actual_ms - 5.0;
    let mut state = rt.state.borrow_mut();
    if late > state.late_ms {
        state.late_ms = late;
    }
}

async fn turn_task() {
    let mut processed = 0u32;
    loop {
        let _chunk = NextChunk.await;
        let rt = current_rt();
        processed += 1;
        {
            let mut state = rt.state.borrow_mut();
            state.processed_chunks = processed;
        }
        wake_state_waiters(&rt);
        if processed % YIELD_EVERY_CHUNKS == 0 {
            let start = Instant::now();
            sleep(Duration::from_millis(SLEEP_MS)).await;
            record_sleep(&rt, start.elapsed());
            wake_state_waiters(&rt);
        }
        if processed % NESTED_EVERY_CHUNKS == 0 {
            let start = Instant::now();
            block_on(async {
                sleep(Duration::from_millis(SLEEP_MS)).await;
            });
            record_sleep(&rt, start.elapsed());
            wake_state_waiters(&rt);
        }
    }
}

struct RootWait {
    timer_id: Option<u64>,
}

impl RootWait {
    fn new() -> Self {
        Self { timer_id: None }
    }

    fn unregister(&mut self, rt: &Rc<Rt>) {
        if let Some(id) = self.timer_id.take() {
            rt.timers.borrow_mut().remove(&id);
        }
    }
}

impl Future for RootWait {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let rt = current_rt();
        let mut state = rt.state.borrow_mut();
        if state.is_complete() {
            drop(state);
            self.unregister(&rt);
            return Poll::Ready(());
        }
        let stall_deadline = state.last_event_at + STALL_LIMIT;
        if Instant::now() >= stall_deadline {
            drop(state);
            self.unregister(&rt);
            return Poll::Ready(());
        }
        state.root_waker = Some(cx.waker().clone());
        let id = match self.timer_id {
            Some(id) => id,
            None => {
                let id = rt.next_timer_id();
                self.timer_id = Some(id);
                id
            }
        };
        rt.timers.borrow_mut().insert(
            id,
            Timer {
                deadline: stall_deadline,
                waker: cx.waker().clone(),
            },
        );
        Poll::Pending
    }
}

impl Drop for RootWait {
    fn drop(&mut self) {
        if let Some(id) = self.timer_id.take() {
            RT.with(|cell| {
                if let Some(rt) = cell.borrow().as_ref() {
                    rt.timers.borrow_mut().remove(&id);
                }
            });
        }
    }
}

fn report_json(rt: &Rc<Rt>) -> String {
    let state = rt.state.borrow();
    let late = if state.late_ms.is_finite() {
        state.late_ms
    } else {
        0.0
    };
    format!(
        concat!(
            "{{\"chunks\":{{\"seen\":{},\"missing\":{},\"repeated\":{},\"out_of_order\":{}}},",
            "\"inputs\":{{\"seen\":{},\"missing\":{},\"repeated\":{},\"out_of_order\":{}}},",
            "\"controls\":{{\"seen\":{},\"missing\":{},\"repeated\":{},\"out_of_order\":{}}},",
            "\"late_ms\":{:.3}}}"
        ),
        state.chunks.seen_unique,
        state.chunks.missing(state.totals.chunks),
        state.chunks.repeated,
        state.chunks.out_of_order,
        state.inputs.seen_unique,
        state.inputs.missing(state.totals.inputs),
        state.inputs.repeated,
        state.inputs.out_of_order,
        state.controls.seen_unique,
        state.controls.missing(state.totals.controls),
        state.controls.repeated,
        state.controls.out_of_order,
        late
    )
}

fn run_mode(mode: &str) {
    let rt = reset_rt(mode);
    spawn_local(interface_task());
    spawn_local(turn_task());
    if rt.state.borrow().idle {
        block_on(async {
            sleep(IDLE_TOTAL).await;
        });
    } else {
        block_on(async {
            RootWait::new().await;
        });
    }
    let json = report_json(&rt);
    io::report(&json);
}

struct Component;

impl bindings::Guest for Component {
    fn run(mode: String) {
        run_mode(&mode);
    }
}

bindings::export!(Component with_types_in bindings);
