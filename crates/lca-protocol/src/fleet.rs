//! The live fleet state one delegate tool writes and the interface's footer
//! reads (gh #409 §4.2). It is deliberately plain data: the delegate worker
//! updates it from the child's JSONL events, the transcript's footer renders a
//! snapshot, and nothing in between holds a lock across an await.
//!
//! The shape holds a list of workers in start order, so parallel and chained
//! fleets share one snapshot with the single-worker form (gh #409 §4.2).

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

/// One child tool call in a worker's history (gh #409 §4.2): the name, a
/// one-line argument peek, and the JSONL result status once it settles.
#[derive(Debug, Clone, PartialEq)]
pub struct FleetToolCall {
    /// The child's JSONL call id (`call_id`/`id`).
    pub call_id: String,
    /// The tool name.
    pub name: String,
    /// One-line argument peek (no name prefix; empty when the call had none).
    pub args: String,
    /// `running` until the matching `tool-result`, then its status word
    /// (`ok`, `error`, `denied`, `timeout`).
    pub status: String,
}

/// One delegated worker's live row data.
#[derive(Debug, Clone, PartialEq)]
pub struct FleetWorker {
    /// The parent tool call id that started this worker.
    pub id: String,
    /// The short role/name shown in the row (default `worker`).
    pub name: String,
    /// The built-in role preset that governed this worker's tools and prompt
    /// (gh #409 §4.2): `scout`, `planner`, `reviewer` or `worker`.
    pub role: String,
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
    /// The worker's bounded final summary, once it has emitted text.
    pub summary: Option<String>,
    /// Top-level calls the worker made, in arrival order (`tool-call` /
    /// `tool-result` records from its `--mode json` stream).
    pub tool_history: Vec<FleetToolCall>,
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
            role: "worker".to_string(),
            task: task.into(),
            status: FleetStatus::Running,
            turns: 0,
            usage: Usage::default(),
            current_tool: None,
            session_id,
            pid,
            error: None,
            summary: None,
            tool_history: Vec::new(),
        }
    }

    /// Attach the role preset's name so the footer row and the `Ctrl+O`
    /// report say what the worker was allowed to do (gh #409 §4.2).
    #[must_use]
    pub fn with_role(mut self, role: impl Into<String>) -> Self {
        self.role = role.into();
        self
    }

    /// Record a top-level tool call (`tool-call`), marking it `running`.
    /// A repeated id updates that call in place rather than adding a second
    /// row.
    pub fn note_tool_call(&mut self, call_id: String, name: String, args: String) {
        if let Some(existing) = self
            .tool_history
            .iter_mut()
            .find(|call| call.call_id == call_id)
        {
            existing.name = name;
            existing.args = args;
            existing.status = "running".to_string();
            return;
        }
        self.tool_history.push(FleetToolCall {
            call_id,
            name,
            args,
            status: "running".to_string(),
        });
    }

    /// Settle the matching history entry with the result's status word; a
    /// result whose call was never seen still lands, so the report cannot
    /// silently drop work.
    pub fn note_tool_result(&mut self, call_id: &str, status: &str) {
        if let Some(existing) = self
            .tool_history
            .iter_mut()
            .find(|call| call.call_id == call_id)
        {
            existing.status = status.to_string();
        } else {
            self.tool_history.push(FleetToolCall {
                call_id: call_id.to_string(),
                name: String::new(),
                args: String::new(),
                status: status.to_string(),
            });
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
