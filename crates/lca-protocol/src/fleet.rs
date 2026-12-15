//! The live fleet state one delegate tool writes and the interface's footer
//! reads (gh #409 §4.2). It is deliberately plain data: the delegate worker
//! updates it from the child's JSONL events, the transcript's footer renders a
//! snapshot, and nothing in between holds a lock across an await.
//!
//! One worker per delegated call for this slice; the shape already holds a list
//! so parallel/chained modes can add rows without changing the footer contract.

use std::sync::{Arc, Mutex};

use crate::Usage;

/// Where one delegated worker got to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FleetStatus {
    /// The child is running.
    #[default]
    Running,
    /// The child finished cleanly.
    Completed,
    /// The child failed or could not be started.
    Failed,
    /// The user aborted the fleet; the child tree was killed.
    Aborted,
}

impl FleetStatus {
    /// The status glyph the footer row draws.
    pub fn glyph(self) -> &'static str {
        match self {
            FleetStatus::Running => "⏳",
            FleetStatus::Completed => "✓",
            FleetStatus::Failed => "✗",
            FleetStatus::Aborted => "⏹",
        }
    }

    /// The word a plain/read-aloud row can carry (NFR-28: never colour only).
    pub fn word(self) -> &'static str {
        match self {
            FleetStatus::Running => "running",
            FleetStatus::Completed => "done",
            FleetStatus::Failed => "failed",
            FleetStatus::Aborted => "aborted",
        }
    }
}

/// One delegated worker's live row data.
#[derive(Debug, Clone, PartialEq)]
pub struct FleetWorker {
    /// The parent tool call id that started this worker.
    pub id: String,
    /// The short role/name shown in the row (default `worker`).
    pub name: String,
    /// The task text (one line in the row).
    pub task: String,
    /// Running, done, failed or aborted.
    pub status: FleetStatus,
    /// Turns the child reported (`turn-start` events).
    pub turns: u32,
    /// The child's own summed usage, from its `usage` JSONL events.
    pub usage: Usage,
    /// The call in flight, formatted as `name summary`, while one runs.
    pub current_tool: Option<String>,
    /// The child's fresh session id, so abandoned work is resumable.
    pub session_id: Option<String>,
    /// The child process's pid, for diagnostics/tests.
    pub pid: Option<u32>,
    /// Why the worker failed or was aborted.
    pub error: Option<String>,
}

impl FleetWorker {
    /// A fresh running worker row.
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        task: impl Into<String>,
        session_id: Option<String>,
        pid: Option<u32>,
    ) -> FleetWorker {
        FleetWorker {
            id: id.into(),
            name: name.into(),
            task: task.into(),
            status: FleetStatus::Running,
            turns: 0,
            usage: Usage::default(),
            current_tool: None,
            session_id,
            pid,
            error: None,
        }
    }

    /// Add one child `usage` event to this worker's tally.
    pub fn add_usage(&mut self, add: &Usage) {
        self.usage.input = self.usage.input.saturating_add(add.input);
        self.usage.output = self.usage.output.saturating_add(add.output);
        self.usage.cache_read = self.usage.cache_read.saturating_add(add.cache_read);
        self.usage.cache_write = self.usage.cache_write.saturating_add(add.cache_write);
        self.usage.cache_write_1h = self.usage.cache_write_1h.saturating_add(add.cache_write_1h);
        if add.cost.is_finite() {
            self.usage.cost += add.cost;
        }
        if add.cost_input.is_finite() {
            self.usage.cost_input += add.cost_input;
        }
        if add.cost_cache_read.is_finite() {
            self.usage.cost_cache_read += add.cost_cache_read;
        }
        if add.cost_cache_write.is_finite() {
            self.usage.cost_cache_write += add.cost_cache_write;
        }
        for (key, value) in &add.extras {
            self.usage.extras.insert(key.clone(), value.clone());
        }
    }
}

/// The fleet's rollup: worker count, turns and summed usage.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FleetTotals {
    /// Number of workers in the fleet.
    pub workers: usize,
    /// Summed turns across workers.
    pub turns: u32,
    /// Summed usage across workers.
    pub usage: Usage,
}

/// The live fleet: one entry per delegated call, in start order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Fleet {
    workers: Vec<FleetWorker>,
}

impl Fleet {
    /// An empty fleet.
    pub fn new() -> Fleet {
        Fleet::default()
    }

    /// Add (or replace by id) one worker row.
    pub fn start_worker(&mut self, worker: FleetWorker) {
        if let Some(existing) = self.workers.iter_mut().find(|w| w.id == worker.id) {
            *existing = worker;
        } else {
            self.workers.push(worker);
        }
    }

    /// One worker by id, for an event update.
    pub fn worker_mut(&mut self, id: &str) -> Option<&mut FleetWorker> {
        self.workers.iter_mut().find(|worker| worker.id == id)
    }

    /// One worker by id, for a read.
    pub fn worker(&self, id: &str) -> Option<&FleetWorker> {
        self.workers.iter().find(|worker| worker.id == id)
    }

    /// Every worker row, in start order.
    pub fn workers(&self) -> &[FleetWorker] {
        &self.workers
    }

    /// Whether the fleet has no workers to show.
    pub fn is_empty(&self) -> bool {
        self.workers.is_empty()
    }

    /// Drop every worker row (a new turn or session starts a fresh fleet).
    pub fn clear(&mut self) {
        self.workers.clear();
    }

    /// The fleet's totals: worker count, summed turns and summed usage.
    pub fn totals(&self) -> FleetTotals {
        let mut totals = FleetTotals {
            workers: self.workers.len(),
            turns: 0,
            usage: Usage::default(),
        };
        for worker in &self.workers {
            totals.turns = totals.turns.saturating_add(worker.turns);
            totals.usage.input = totals.usage.input.saturating_add(worker.usage.input);
            totals.usage.output = totals.usage.output.saturating_add(worker.usage.output);
            totals.usage.cache_read = totals
                .usage
                .cache_read
                .saturating_add(worker.usage.cache_read);
            totals.usage.cache_write = totals
                .usage
                .cache_write
                .saturating_add(worker.usage.cache_write);
            totals.usage.cache_write_1h = totals
                .usage
                .cache_write_1h
                .saturating_add(worker.usage.cache_write_1h);
            if worker.usage.cost.is_finite() {
                totals.usage.cost += worker.usage.cost;
            }
            if worker.usage.cost_input.is_finite() {
                totals.usage.cost_input += worker.usage.cost_input;
            }
            if worker.usage.cost_cache_read.is_finite() {
                totals.usage.cost_cache_read += worker.usage.cost_cache_read;
            }
            if worker.usage.cost_cache_write.is_finite() {
                totals.usage.cost_cache_write += worker.usage.cost_cache_write;
            }
        }
        totals
    }
}

/// The one shared cell the delegate tool writes and the interface reads.
pub type SharedFleet = Arc<Mutex<Fleet>>;

/// Lock the fleet, recovering a poisoned guard rather than panicking.
pub fn lock(shared: &SharedFleet) -> std::sync::MutexGuard<'_, Fleet> {
    shared
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
