//! Plan mode's shared vocabulary (gh #409 §4.1/§4.1b): the turn-level
//! read-only mode, the plan's steps, the one badge/HUD projection, and the
//! records a resume replays.
//!
//! # Why the state is shared, not per surface
//!
//! The mode has readers that must never disagree: the turn's system prompt
//! (does the model know), the tool gate (may it run), the badge (the count),
//! and the HUD (the rows). They read one [`PlanMode`] cell, and the badge's
//! `n/m` is computed from the HUD's own steps - not stored beside them - so
//! the two surfaces cannot drift.
//!
//! # Where the plan comes from
//!
//! A plan is **the model's own message**, not a private store: the last
//! `Plan:` block in the assistant records, with `[DONE:n]` markers folded in
//! order. The log is append-only, so a resume re-derives exactly the HUD the
//! session had (over the audit view, where a compaction cannot hide the
//! message). No `plan-steps` record exists; the assistant text already is
//! one, and a second copy could disagree with it.
//!
//! # The grammar, in the author's words
//!
//! A header is a line whose whole content is `Plan:` (case-insensitive,
//! optionally wrapped in Markdown bold). The **last** header wins. Steps are
//! the numbered lines that immediately follow (`1. …`, `2) …`), with blank
//! lines allowed before the first; a blank line or a non-step line after a
//! step ends the block. A header with no numbered step, or a non-blank line
//! before the first step, is **malformed** and produces a notice naming the
//! line - a HUD that is empty because the model's formatting drifted is the
//! failure this grammar exists to make diagnosable.
//!
//! The marker is `[DONE:n]` (case-insensitive, spaces around the colon and
//! number allowed), **1-based over the parsed list's order**, not over the
//! literal number the model wrote. It is the only way a row flips: prose such
//! as "step 2 is done" is not a marker.
//!
//! # Slice 3: three phases, and the choice that moves between them
//!
//! The mode is not a boolean any more. `Planning` is the read-only phase;
//! `Executing` is entered by the execute-choice's `track`/`clear` answers and
//! keeps the plan tracked while the turn's guard stops withholding tools;
//! `Off` drops the plan. A `plan-mode` record carries the phase and the answer,
//! so a resumed session knows both. See [`PlanChoice`] for the four answers and
//! [`PlanModeChange`] for the record's shape.

use std::borrow::Cow;
use std::sync::Arc;

use crate::message::ContentBlock;
use crate::record::Record;

/// The `custom_type` a plan-mode record carries.
pub const PLAN_MODE_RECORD: &str = "plan-mode";

/// What the model is told when the mode is on.
///
/// Appended to the session's own system prompt for the turn, so the stable
/// prefix already changes when the mode does (a mode switch is not a cache
/// hint; it changes what the model may do). It says what the mode means, how
/// the user leaves it, and how to write a plan the HUD can read.
pub const PLAN_MODE_INSTRUCTION: &str = "\
Plan mode is ON. Explore and read only: do not write, edit, or run commands \
that change the workspace or the system. Investigate the problem and answer \
with a concrete plan; the user leaves plan mode with /plan (or Ctrl+Alt+P) \
before anything is executed. Write the plan as a `Plan:` line followed by \
numbered steps (`1. ...`, `2. ...`); when a step is complete, emit \
`[DONE:n]` (1-based) in your message.";

/// The system prompt a turn runs with: the session's own, plus the plan-mode
/// instruction when the mode is on.
#[must_use]
pub fn prompt_for(base: &str, enabled: bool) -> String {
    if enabled {
        format!("{base}\n\n{PLAN_MODE_INSTRUCTION}")
    } else {
        base.to_string()
    }
}

/// One step of a plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanStep {
    /// The step's text, as read from the model's numbered line.
    pub text: String,
    /// Whether `[DONE:n]` named it.
    pub done: bool,
}

/// A plan's steps, in the order the model wrote them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// The steps.
    pub steps: Vec<PlanStep>,
}

/// How one HUD row should read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanRowState {
    /// `✓`: `[DONE:n]` named it.
    Done,
    /// `•`: the first step not done.
    Current,
    /// `○`: later, waiting.
    Pending,
}

/// One HUD row: the step's text and its state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanRow {
    /// The step text.
    pub text: String,
    /// What the row is saying.
    pub state: PlanRowState,
}

/// The mode's three phases (gh #409 slice 3).
///
/// `Planning` is the read-only phase. `Executing` is the one a choice enters:
/// the plan is still tracked - the badge keeps `[plan: n/m]` and the HUD keeps
/// its rows - but the turn's guard stops withholding tools, because the choice
/// *was* the permission. Keeping the phase separate from "is there a plan" is
/// what lets the tracker outlive the read-only mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum PlanPhase {
    /// No plan mode at all; no badge, no HUD, and a plan is dropped.
    #[default]
    Off = 0,
    /// Read-only exploration: mutating tools are refused and the badge says
    /// `⏸ plan` until a plan parses.
    Planning = 1,
    /// The user chose to execute: writes are allowed again and the badge/HUD
    /// track the plan's steps.
    Executing = 2,
}

impl PlanPhase {
    /// The wire spelling, used by the `plan-mode` record.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            PlanPhase::Off => "off",
            PlanPhase::Planning => "planning",
            PlanPhase::Executing => "executing",
        }
    }

    /// Parse the wire spelling; `None` for anything else, so an unknown phase
    /// in a log is treated as absent rather than as a guess.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "off" => Some(PlanPhase::Off),
            "planning" => Some(PlanPhase::Planning),
            "executing" => Some(PlanPhase::Executing),
            _ => None,
        }
    }
}

/// The four answers to the execute-choice (gh #409 §4.1 slice 3).
///
/// The dialog is offered when a plan exists and the mode is on, and every
/// answer has one observable effect - see [`PlanChoice::executes`] and the
/// interface's `apply_plan_choice`, which is the one owner of the effects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanChoice {
    /// `track progress`: leave plan mode, keep the plan and the HUD, execute,
    /// and let `[DONE:n]` keep flipping rows.
    Track,
    /// `clear context first`: the same, but the conversation is compacted
    /// before the execution turn starts - the plan survives it.
    Clear,
    /// `stay`: stay read-only; nothing executes.
    Stay,
    /// `refine`: stay read-only and hand the editor back, submitting nothing.
    Refine,
}

impl PlanChoice {
    /// The answers in dialog order. One list, so the picker, the tests, and
    /// the docs cannot disagree about what the four answers are.
    pub const ALL: [PlanChoice; 4] = [
        PlanChoice::Track,
        PlanChoice::Clear,
        PlanChoice::Stay,
        PlanChoice::Refine,
    ];

    /// The wire spelling, used by the `plan-mode` record.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            PlanChoice::Track => "track",
            PlanChoice::Clear => "clear",
            PlanChoice::Stay => "stay",
            PlanChoice::Refine => "refine",
        }
    }

    /// Parse the wire spelling; `None` for anything else.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        PlanChoice::ALL
            .into_iter()
            .find(|choice| choice.name() == raw)
    }

    /// The row a user reads in the dialog, in the user's words rather than
    /// the option's internal name.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            PlanChoice::Track => "Track progress as it executes",
            PlanChoice::Clear => "Clear context first, then execute",
            PlanChoice::Stay => "Stay in plan mode",
            PlanChoice::Refine => "Refine the plan",
        }
    }

    /// Whether this answer leaves plan mode to execute. The other two stay
    /// read-only: `stay` deliberately, `refine` because the plan is not
    /// finished yet.
    #[must_use]
    pub fn executes(self) -> bool {
        matches!(self, PlanChoice::Track | PlanChoice::Clear)
    }
}

/// One change to the mode, as the interface asks the host to record it.
///
/// The host writes one `plan-mode` record per change, so a resumed session
/// knows both the phase and (for a choice) which answer was given. The phase
/// is derived here, not passed beside the choice, so the record and the live
/// cell cannot disagree about what a choice did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanModeChange {
    /// `/plan` or `Ctrl+Alt+P`: the old boolean toggle.
    Toggle(bool),
    /// One execute-choice answer.
    Choice(PlanChoice),
}

impl PlanModeChange {
    /// The phase this change leaves the mode in.
    #[must_use]
    pub fn phase(self) -> PlanPhase {
        match self {
            PlanModeChange::Toggle(true) => PlanPhase::Planning,
            PlanModeChange::Toggle(false) => PlanPhase::Off,
            PlanModeChange::Choice(choice) if choice.executes() => PlanPhase::Executing,
            PlanModeChange::Choice(_) => PlanPhase::Planning,
        }
    }

    /// The `plan-mode` record's `data` object. One owner for the shape, so the
    /// writer and [`snapshot_from_records`] are read together.
    ///
    /// `enabled` is kept as "is the read-only mode on" for a reader of the
    /// slice-1/2 shape; `phase` is the field that can express executing.
    #[must_use]
    pub fn record_data(self) -> serde_json::Value {
        let phase = self.phase();
        let mut data = serde_json::json!({
            "enabled": phase == PlanPhase::Planning,
            "phase": phase.name(),
        });
        if let PlanModeChange::Choice(choice) = self {
            data["choice"] = serde_json::Value::String(choice.name().to_string());
        }
        data
    }
}

/// A consistent copy of the mode's state. The plan is behind an `Arc` so the
/// badge's per-frame read does not clone the steps.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlanSnapshot {
    /// Which phase the mode is in.
    pub phase: PlanPhase,
    /// The parsed plan, when one exists.
    pub plan: Option<Arc<Plan>>,
    /// The last execute-choice answer, when one was given. A resumed session
    /// reads it from the same record the live one wrote.
    pub choice: Option<PlanChoice>,
}

impl PlanSnapshot {
    /// Whether the **read-only** mode is on. This is the turn's guard: a phase
    /// that is executing is not read-only, so writes are allowed again.
    #[must_use]
    pub fn enabled(&self) -> bool {
        self.phase == PlanPhase::Planning
    }

    /// `(done, total)` when a plan exists; `None` while the mode has no plan
    /// yet, or the plan has no steps (which is malformed, never stored).
    #[must_use]
    pub fn progress(&self) -> Option<(u32, u32)> {
        let plan = self.plan.as_ref()?;
        let total = plan.steps.len();
        if total == 0 {
            return None;
        }
        let done = plan.steps.iter().filter(|step| step.done).count();
        Some((done as u32, total as u32))
    }

    /// The one badge projection: `None` when the mode is off, `⏸ plan` while
    /// planning with no plan yet, `[plan: n/m]` once a plan's steps exist.
    ///
    /// The form follows the **plan**, not the phase: an executing mode keeps
    /// the progress form, which is the whole point of choosing `track`.
    #[must_use]
    pub fn badge(&self) -> Option<String> {
        if self.phase == PlanPhase::Off {
            return None;
        }
        Some(match self.progress() {
            Some((done, total)) => format!("[plan: {done}/{total}]"),
            None => "⏸ plan".to_string(),
        })
    }

    /// Every row, in plan order. The first step not done is the current one;
    /// after it everything is pending. A finished plan has no current row.
    #[must_use]
    pub fn rows(&self) -> Vec<PlanRow> {
        let Some(plan) = self.plan.as_ref() else {
            return Vec::new();
        };
        let current = plan.steps.iter().position(|step| !step.done);
        plan.steps
            .iter()
            .enumerate()
            .map(|(index, step)| PlanRow {
                text: step.text.clone(),
                state: if step.done {
                    PlanRowState::Done
                } else if Some(index) == current {
                    PlanRowState::Current
                } else {
                    PlanRowState::Pending
                },
            })
            .collect()
    }
}

/// The mode's live state. One per session, shared by the interface, the turn
/// runner, the badge, and the HUD.
#[derive(Debug, Default)]
pub struct PlanMode {
    phase: std::sync::atomic::AtomicU8,
    plan: std::sync::Mutex<Option<Arc<Plan>>>,
    choice: std::sync::Mutex<Option<PlanChoice>>,
}

impl PlanMode {
    /// The current phase.
    #[must_use]
    pub fn phase(&self) -> PlanPhase {
        match self.phase.load(std::sync::atomic::Ordering::SeqCst) {
            1 => PlanPhase::Planning,
            2 => PlanPhase::Executing,
            _ => PlanPhase::Off,
        }
    }

    /// Whether the **read-only** phase is on. The turn's guard asks this, so an
    /// executing plan deliberately answers `false`.
    #[must_use]
    pub fn enabled(&self) -> bool {
        self.phase() == PlanPhase::Planning
    }

    /// Turn the read-only mode on or off. Leaving the mode drops the plan: a
    /// stale HUD on the next entry would describe work the session no longer
    /// tracks.
    pub fn set_enabled(&self, enabled: bool) {
        self.set_phase(if enabled {
            PlanPhase::Planning
        } else {
            PlanPhase::Off
        });
    }

    /// Apply an execute-choice answer: record it and enter the phase it names
    /// (`track`/`clear` -> executing, `stay`/`refine` -> still planning).
    ///
    /// A choice is only meaningful while planning, and executing is a promise
    /// to track something: with no plan stored the mode stays read-only, so a
    /// caller cannot turn a choice into "full access, no tracker".
    pub fn choose(&self, choice: PlanChoice) {
        if self.phase() != PlanPhase::Planning {
            return;
        }
        if choice.executes() && !self.has_plan() {
            return;
        }
        *self
            .choice
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(choice);
        self.set_phase(if choice.executes() {
            PlanPhase::Executing
        } else {
            PlanPhase::Planning
        });
    }

    /// Undo an execute-choice that never started (gh #45): a compaction the
    /// `clear` answer ran was vetoed or failed, so the plan returns to
    /// planning (the plan itself stays) and the choice is forgotten. Returns
    /// whether the mode was executing.
    pub fn revert_execution_choice(&self) -> bool {
        if self.phase() != PlanPhase::Executing {
            return false;
        }
        *self
            .choice
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        self.set_phase(PlanPhase::Planning);
        true
    }

    /// Store a phase directly, clearing the plan when the mode goes off.
    fn set_phase(&self, phase: PlanPhase) {
        self.phase
            .store(phase as u8, std::sync::atomic::Ordering::SeqCst);
        if phase == PlanPhase::Off {
            self.set_plan(None);
        }
    }

    fn has_plan(&self) -> bool {
        self.plan
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_some()
    }

    /// Replace the plan (or clear it). The caller is [`Self::observe`]'s
    /// parser in production and the tests for the badge/HUD forms.
    pub fn set_plan(&self, plan: Option<Plan>) {
        *self
            .plan
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = plan.map(Arc::new);
    }

    /// The state a reader should render or hand to a turn.
    #[must_use]
    pub fn snapshot(&self) -> PlanSnapshot {
        PlanSnapshot {
            phase: self.phase(),
            plan: self
                .plan
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone(),
            choice: *self
                .choice
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        }
    }

    /// Restore a snapshot (a resume's audit fold, or a test fixture).
    pub fn restore(&self, snapshot: PlanSnapshot) {
        self.set_phase(snapshot.phase);
        *self
            .plan
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = if snapshot.phase == PlanPhase::Off
        {
            None
        } else {
            snapshot.plan
        };
        *self
            .choice
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = snapshot.choice;
    }

    /// Fold one assistant message into the plan: a new `Plan:` block replaces
    /// the plan, and `[DONE:n]` markers flip rows in either case. Returns a
    /// notice when the message's plan was malformed or a marker named no step.
    ///
    /// This is the one live entry; a replay uses [`snapshot_from_records`],
    /// which calls the same fold over the records.
    ///
    /// The fold runs in **planning and executing** alike: executing mode is the
    /// tracker, so refusing markers there would freeze the HUD at the moment
    /// the user asked for it. Only `Off` stops folding.
    pub fn observe(&self, source: &str) -> Option<String> {
        if self.phase() == PlanPhase::Off {
            return None;
        }
        let mut plan = self
            .plan
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        advance(&mut plan, source)
    }
}

/// One parsing result.
enum Extract {
    /// No `Plan:` header in this message.
    None,
    /// The parsed step texts.
    Plan(Vec<String>),
    /// A header whose block could not be read.
    Malformed {
        /// 1-based line in the combined source.
        line: usize,
        /// The line itself (trimmed, truncated by the notice).
        text: String,
        /// What was expected.
        reason: &'static str,
    },
}

/// Fold one message's plan/markers into `plan`. Shared by [`PlanMode::observe`]
/// and [`snapshot_from_records`], so live and resumed cannot disagree.
fn advance(plan: &mut Option<Arc<Plan>>, source: &str) -> Option<String> {
    let markers = done_markers(source);
    match extract(source) {
        Extract::Malformed { line, text, reason } => Some(format!(
            "plan mode: could not read the plan at line {line}: `{}` ({reason})",
            truncate(&text, 80)
        )),
        Extract::Plan(steps) => {
            let mut fresh = Plan {
                steps: steps
                    .into_iter()
                    .map(|text| PlanStep { text, done: false })
                    .collect(),
            };
            let out_of_range = apply_markers(&mut fresh, &markers);
            *plan = Some(Arc::new(fresh));
            out_of_range.notice(markers_total(plan))
        }
        Extract::None => match plan.as_mut() {
            Some(current) => {
                let out_of_range = apply_markers(Arc::make_mut(current), &markers);
                out_of_range.notice(markers_total(plan))
            }
            None if !markers.is_empty() => Some(format!(
                "plan mode: [DONE:{}] arrived before any plan; nothing changed",
                markers[0]
            )),
            None => None,
        },
    }
}

fn markers_total(plan: &Option<Arc<Plan>>) -> usize {
    plan.as_ref().map_or(0, |plan| plan.steps.len())
}

/// The out-of-range step numbers from one message, deduplicated.
struct OutOfRange(Vec<u32>);

impl OutOfRange {
    fn notice(self, total: usize) -> Option<String> {
        if self.0.is_empty() {
            return None;
        }
        let named = self
            .0
            .iter()
            .map(|marker| format!("[DONE:{marker}]"))
            .collect::<Vec<_>>()
            .join(", ");
        Some(format!(
            "plan mode: {named} names no step; the plan has {total} step{}. Nothing changed.",
            if total == 1 { "" } else { "s" }
        ))
    }
}

/// Flip the named steps. Markers are 1-based over the parsed list's order;
/// an out-of-range number is reported, never clamped onto a neighbour. A step
/// already done stays done (idempotent, no notice).
fn apply_markers(plan: &mut Plan, markers: &[u32]) -> OutOfRange {
    let mut out = Vec::new();
    for &marker in markers {
        let index = marker as usize;
        if index == 0 || index > plan.steps.len() {
            if !out.contains(&marker) {
                out.push(marker);
            }
            continue;
        }
        plan.steps[index - 1].done = true;
    }
    OutOfRange(out)
}

/// Read a `Plan:` block from one message. The last header wins.
fn extract(source: &str) -> Extract {
    let lines: Vec<&str> = source.lines().collect();
    let Some((header, _)) = lines.iter().enumerate().rfind(|(_, line)| is_header(line)) else {
        return Extract::None;
    };
    let mut steps = Vec::new();
    for (index, line) in lines.iter().enumerate().skip(header + 1) {
        if line.trim().is_empty() {
            if steps.is_empty() {
                continue;
            }
            break;
        }
        if let Some(text) = parse_step(line) {
            steps.push(text);
        } else if steps.is_empty() {
            return Extract::Malformed {
                line: index + 1,
                text: line.trim().to_string(),
                reason: "expected a numbered step such as `1. ...`",
            };
        } else {
            break;
        }
    }
    if steps.is_empty() {
        return Extract::Malformed {
            line: header + 1,
            text: lines[header].trim().to_string(),
            reason: "the `Plan:` header has no numbered steps",
        };
    }
    Extract::Plan(steps)
}

/// A header is the whole line: `Plan:`, optionally bold (`**Plan:**`).
fn is_header(line: &str) -> bool {
    line.trim()
        .trim_matches('*')
        .trim()
        .eq_ignore_ascii_case("Plan:")
}

/// One numbered step line -> its cleaned text.
fn parse_step(line: &str) -> Option<String> {
    let trimmed = line.trim_start();
    let digits = trimmed
        .char_indices()
        .take_while(|(_, ch)| ch.is_ascii_digit())
        .last()
        .map(|(index, ch)| index + ch.len_utf8())?;
    if digits == 0 {
        return None;
    }
    let rest = &trimmed[digits..];
    let rest = rest.strip_prefix('.').or_else(|| rest.strip_prefix(')'))?;
    if !rest.starts_with([' ', '\t']) {
        return None;
    }
    let text = clean_step(rest);
    (!text.is_empty()).then_some(text)
}

/// Strip the Markdown a step title commonly wears and collapse its whitespace.
fn clean_step(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    for ch in text.trim().chars() {
        if matches!(ch, '*' | '`') {
            continue;
        }
        if ch.is_whitespace() {
            pending_space = true;
            continue;
        }
        if pending_space && !out.is_empty() {
            out.push(' ');
        }
        pending_space = false;
        out.push(ch);
    }
    out
}

/// Every `[DONE:n]` in `source`, in order (duplicates preserved; the flip is
/// idempotent and the notice deduplicates).
#[must_use]
pub fn done_markers(source: &str) -> Vec<u32> {
    let mut out = Vec::new();
    let bytes = source.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if let Some((end, number)) = marker_at(source, index) {
            out.push(number);
            index = end;
        } else {
            index += source[index..].chars().next().map_or(1, char::len_utf8);
        }
    }
    out
}

/// One marker starting exactly at `start`, if any: `[DONE:3]`, `[DONE 3]`,
/// `[done: 3]` (case-insensitive, spaces allowed).
fn marker_at(source: &str, start: usize) -> Option<(usize, u32)> {
    let rest = source.get(start..)?;
    let lower = rest.get(..5)?;
    if !lower.eq_ignore_ascii_case("[DONE") {
        return None;
    }
    let mut cursor = start + 5;
    let skip_spaces = |cursor: &mut usize| {
        while source
            .get(*cursor..)
            .is_some_and(|tail| tail.starts_with(' '))
        {
            *cursor += 1;
        }
    };
    skip_spaces(&mut cursor);
    if source.get(cursor..)?.starts_with(':') {
        cursor += 1;
        skip_spaces(&mut cursor);
    }
    let digits_start = cursor;
    while source
        .get(cursor..)
        .is_some_and(|tail| tail.starts_with(|ch: char| ch.is_ascii_digit()))
    {
        cursor += 1;
    }
    if cursor == digits_start {
        return None;
    }
    let number = source.get(digits_start..cursor)?.parse::<u32>().ok()?;
    skip_spaces(&mut cursor);
    if !source.get(cursor..)?.starts_with(']') {
        return None;
    }
    Some((cursor + 1, number))
}

/// The transcript text with every `[DONE:n]` removed. The log keeps the
/// markers (they are the plan's history); only the display is stripped.
#[must_use]
pub fn strip_markers(source: &str) -> Cow<'_, str> {
    let mut out: Option<String> = None;
    let mut cursor = 0;
    let mut index = 0;
    while index < source.len() {
        if let Some((end, _)) = marker_at(source, index) {
            let buffer = out.get_or_insert_with(String::new);
            buffer.push_str(&source[cursor..index]);
            cursor = end;
            index = end;
        } else {
            index += source[index..].chars().next().map_or(1, char::len_utf8);
        }
    }
    match out {
        Some(mut buffer) => {
            buffer.push_str(&source[cursor..]);
            // A marker alone on its line should not leave a ragged trailing
            // space; the Markdown renderer trims the blank anyway.
            Cow::Owned(buffer)
        }
        None => Cow::Borrowed(source),
    }
}

/// The mode and plan a set of records says the session had (gh #409 §4.1b,
/// slice 3's phase).
///
/// Walks in order: a `plan-mode` entry sets the phase (off clears the plan;
/// executing keeps it), and each assistant message folds its `Plan:` block and
/// `[DONE:n]` markers while the mode is not off. The **display** view is right
/// for a fork or a branch jump (the plan at that point); a resume over a
/// compacted session must pass the **audit** view, where the assistant message
/// the summary replaced is still visible.
///
/// A slice-1/2 record has no `phase` field: it reads as planning when
/// `enabled` is true, so an old log still restores the mode it recorded.
#[must_use]
pub fn snapshot_from_records(records: &[Record]) -> PlanSnapshot {
    let mut phase = PlanPhase::Off;
    let mut plan: Option<Arc<Plan>> = None;
    let mut choice: Option<PlanChoice> = None;
    for record in records {
        match record {
            Record::Custom {
                custom_type, data, ..
            } if custom_type == PLAN_MODE_RECORD => {
                phase = data
                    .get("phase")
                    .and_then(serde_json::Value::as_str)
                    .and_then(PlanPhase::parse)
                    .unwrap_or_else(|| {
                        if data.get("enabled").and_then(serde_json::Value::as_bool) == Some(true) {
                            PlanPhase::Planning
                        } else {
                            PlanPhase::Off
                        }
                    });
                choice = data
                    .get("choice")
                    .and_then(serde_json::Value::as_str)
                    .and_then(PlanChoice::parse);
                if phase == PlanPhase::Off {
                    plan = None;
                }
            }
            Record::Assistant { content, .. } if phase != PlanPhase::Off => {
                let source = assistant_source(content);
                let _ = advance(&mut plan, &source);
            }
            _ => {}
        }
    }
    PlanSnapshot {
        phase,
        plan,
        choice,
    }
}

/// The mode's enabled bit alone, as a cheap read (slice 1's helper; the plan
/// fold is [`snapshot_from_records`]).
#[must_use]
pub fn restored_enabled(records: &[Record]) -> bool {
    records
        .iter()
        .rev()
        .find_map(|record| match record {
            Record::Custom {
                custom_type, data, ..
            } if custom_type == PLAN_MODE_RECORD => {
                data.get("enabled").and_then(serde_json::Value::as_bool)
            }
            _ => None,
        })
        .unwrap_or(false)
}

/// An assistant record's text and reasoning, in content order, for the parser.
fn assistant_source(content: &[ContentBlock]) -> String {
    let mut source = String::new();
    for block in content {
        let text = match block {
            ContentBlock::Text { text } => text,
            ContentBlock::Reasoning { reasoning, .. } => reasoning,
            _ => continue,
        };
        if !source.is_empty() {
            source.push('\n');
        }
        source.push_str(text);
    }
    source
}

fn truncate(text: &str, max: usize) -> String {
    let mut out = String::new();
    for (count, ch) in text.chars().enumerate() {
        if count >= max {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
#[path = "plan_tests.rs"]
mod tests;
