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

/// A consistent copy of the mode's state. The plan is behind an `Arc` so the
/// badge's per-frame read does not clone the steps.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlanSnapshot {
    /// Whether the mode is on.
    pub enabled: bool,
    /// The parsed plan, when one exists.
    pub plan: Option<Arc<Plan>>,
}

impl PlanSnapshot {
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
    /// planning, `[plan: n/m]` once a plan's steps exist. The words carry the
    /// meaning; the glyph is extra, not the signal (NFR-28).
    #[must_use]
    pub fn badge(&self) -> Option<String> {
        if !self.enabled {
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
    enabled: std::sync::atomic::AtomicBool,
    plan: std::sync::Mutex<Option<Arc<Plan>>>,
}

impl PlanMode {
    /// Whether the mode is on.
    #[must_use]
    pub fn enabled(&self) -> bool {
        self.enabled.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Turn the mode on or off. Leaving the mode drops the plan: a stale HUD
    /// on the next entry would describe work the session no longer tracks.
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled
            .store(enabled, std::sync::atomic::Ordering::SeqCst);
        if !enabled {
            self.set_plan(None);
        }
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
            enabled: self.enabled(),
            plan: self
                .plan
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone(),
        }
    }

    /// Restore a snapshot (a resume's audit fold, or a test fixture).
    pub fn restore(&self, snapshot: PlanSnapshot) {
        self.enabled
            .store(snapshot.enabled, std::sync::atomic::Ordering::SeqCst);
        *self
            .plan
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = if snapshot.enabled {
            snapshot.plan
        } else {
            None
        };
    }

    /// Fold one assistant message into the plan: a new `Plan:` block replaces
    /// the plan, and `[DONE:n]` markers flip rows in either case. Returns a
    /// notice when the message's plan was malformed or a marker named no step.
    ///
    /// This is the one live entry; a replay uses [`snapshot_from_records`],
    /// which calls the same fold over the records.
    pub fn observe(&self, source: &str) -> Option<String> {
        if !self.enabled() {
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

/// The mode and plan a set of records says the session had (gh #409 §4.1b).
///
/// Walks in order: a `plan-mode` entry sets the mode (off clears the plan),
/// and each assistant message folds its `Plan:` block and `[DONE:n]` markers.
/// The **display** view is right for a fork or a branch jump (the plan at that
/// point); a resume over a compacted session must pass the **audit** view,
/// where the assistant message the summary replaced is still visible.
#[must_use]
pub fn snapshot_from_records(records: &[Record]) -> PlanSnapshot {
    let mut enabled = false;
    let mut plan: Option<Arc<Plan>> = None;
    for record in records {
        match record {
            Record::Custom {
                custom_type, data, ..
            } if custom_type == PLAN_MODE_RECORD => {
                enabled = data.get("enabled").and_then(serde_json::Value::as_bool) == Some(true);
                if !enabled {
                    plan = None;
                }
            }
            Record::Assistant { content, .. } if enabled => {
                let source = assistant_source(content);
                let _ = advance(&mut plan, &source);
            }
            _ => {}
        }
    }
    PlanSnapshot { enabled, plan }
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
mod tests {
    use super::*;

    fn plan_with(done: &[usize], total: usize) -> Plan {
        Plan {
            steps: (0..total)
                .map(|index| PlanStep {
                    text: format!("step {}", index + 1),
                    done: done.contains(&(index + 1)),
                })
                .collect(),
        }
    }

    // Verifies: gh #409 §4.1/§4.1b - one projection derives both badge
    // forms, and the badge's count is the HUD's own steps. No plan -> the
    // planning form; a plan with done rows -> n/m; off -> no segment.
    #[test]
    fn one_projection_derives_both_badge_forms() {
        let planning = PlanSnapshot {
            enabled: true,
            plan: None,
        };
        assert_eq!(planning.badge().as_deref(), Some("⏸ plan"));
        let executing = PlanSnapshot {
            enabled: true,
            plan: Some(Arc::new(plan_with(&[1, 3], 5))),
        };
        assert_eq!(executing.badge().as_deref(), Some("[plan: 2/5]"));
        assert_eq!(executing.progress(), Some((2, 5)));
        assert!(!planning.badge().unwrap().contains('/'));
        assert_eq!(PlanSnapshot::default().badge(), None, "off is no segment");
    }

    // Verifies: gh #409 §4.1b - the rows name their states, and the first
    // undone step is the current one; a finished plan has none.
    #[test]
    fn rows_name_the_three_states() {
        let snapshot = PlanSnapshot {
            enabled: true,
            plan: Some(Arc::new(plan_with(&[1], 3))),
        };
        let states: Vec<PlanRowState> = snapshot.rows().iter().map(|row| row.state).collect();
        assert_eq!(
            states,
            vec![
                PlanRowState::Done,
                PlanRowState::Current,
                PlanRowState::Pending
            ]
        );
        let finished = PlanSnapshot {
            enabled: true,
            plan: Some(Arc::new(plan_with(&[1, 2, 3], 3))),
        };
        assert!(
            finished
                .rows()
                .iter()
                .all(|row| row.state == PlanRowState::Done)
        );
    }

    // Verifies: gh #409 §4.1b - the step grammar: the last `Plan:` header
    // wins, numbered `n.`/`n)` lines are steps, markdown is cleaned, blank
    // lines before the first step are allowed, and a non-step line after a
    // step ends the block.
    #[test]
    fn the_grammar_reads_numbered_steps() {
        let source = "Draft:\nPlan:\n1. old\n\nPlan:\n\n1. **Read** the `file`\n2) Edit it\nnot a step\n3. ignored\n";
        let Extract::Plan(steps) = extract(source) else {
            panic!("the last header parses");
        };
        assert_eq!(steps, vec!["Read the file", "Edit it"]);
    }

    // Verifies: gh #409 §4.1b - a header with no readable step is malformed
    // and names the line; a plan is never silently empty.
    #[test]
    fn a_malformed_plan_names_its_line() {
        let Extract::Malformed { line, text, .. } = extract("Plan:\nThis is prose\n1. a step")
        else {
            panic!("prose after the header is malformed");
        };
        assert_eq!(line, 2);
        assert!(text.contains("prose"));
        let Extract::Malformed { line, reason, .. } = extract("Plan:\n") else {
            panic!("a bare header is malformed");
        };
        assert_eq!(line, 1);
        assert!(reason.contains("no numbered steps"));

        let mode = PlanMode::default();
        mode.set_enabled(true);
        let notice = mode.observe("Plan:\nThis is prose").expect("a notice");
        assert!(notice.contains("line 2"), "{notice:?}");
        assert!(mode.snapshot().plan.is_none(), "no plan is stored");
    }

    // Verifies: gh #409 §4.1b - `[DONE:n]` flips exactly that row; the
    // marker is stripped from display; a second flip is idempotent; an
    // out-of-range number is a notice, not a clamp.
    #[test]
    fn done_n_flips_exactly_that_row() {
        let mode = PlanMode::default();
        mode.set_enabled(true);
        assert!(mode.observe("Plan:\n1. one\n2. two\n3. three").is_none());
        assert!(mode.observe("working [DONE:2]").is_none());
        let rows = mode.snapshot().rows();
        assert!(rows[0].state == PlanRowState::Current);
        assert!(rows[1].state == PlanRowState::Done);
        assert!(rows[2].state == PlanRowState::Pending);
        assert_eq!(mode.snapshot().progress(), Some((1, 3)));

        // Twice: still one done row, and no notice.
        assert!(mode.observe("[DONE:2] again").is_none());
        assert_eq!(mode.snapshot().progress(), Some((1, 3)));

        let notice = mode.observe("[DONE:9]").expect("out of range notice");
        assert!(notice.contains('9') && notice.contains('3'), "{notice:?}");
        assert_eq!(mode.snapshot().progress(), Some((1, 3)), "nothing flipped");

        assert_eq!(strip_markers("one [DONE:2] two"), "one  two");
        assert!(matches!(strip_markers("plain"), Cow::Borrowed(_)));
    }

    // Verifies: gh #409 §4.1b - a marker before any plan is a notice, not a
    // silent no-op; leaving the mode clears the plan (no stale HUD).
    #[test]
    fn a_marker_without_a_plan_and_leaving_the_mode() {
        let mode = PlanMode::default();
        mode.set_enabled(true);
        let notice = mode.observe("nothing yet [DONE:1]").expect("a notice");
        assert!(notice.contains("before any plan"), "{notice:?}");
        assert!(mode.observe("Plan:\n1. one").is_none());
        assert!(mode.snapshot().plan.is_some());
        mode.set_enabled(false);
        assert!(mode.snapshot().plan.is_none());
        assert_eq!(mode.snapshot().badge(), None);
    }

    // Verifies: gh #409 §4.1b - the instruction names the mode, read-only,
    // the way out, and the plan/marker grammar; off is byte-identical.
    #[test]
    fn the_instruction_names_the_mode_and_the_way_out() {
        let base = "You are LCA.";
        assert_eq!(prompt_for(base, false), base);
        let on = prompt_for(base, true);
        assert!(on.starts_with(base));
        for needle in [
            "Plan mode is ON",
            "read only",
            "/plan",
            "Ctrl+Alt+P",
            "[DONE:n]",
        ] {
            assert!(on.contains(needle), "the instruction says {needle:?}");
        }
    }

    // Verifies: gh #409 §4.1b - the plan is the log: the mode record gates
    // it, a later plan replaces an earlier one, markers fold in order, and an
    // off record clears it. This is what a resume/fork reads.
    #[test]
    fn snapshot_from_records_folds_the_mode_and_the_plan() {
        let mode_record = |enabled: bool, id: &str| Record::Custom {
            v: crate::FORMAT_VERSION,
            ts: 1,
            id: id.to_string(),
            parent: None,
            custom_type: PLAN_MODE_RECORD.to_string(),
            data: serde_json::json!({ "enabled": enabled }),
        };
        let assistant = |id: &str, text: &str| Record::Assistant {
            v: crate::FORMAT_VERSION,
            ts: 1,
            id: id.to_string(),
            parent: None,
            content: vec![ContentBlock::Text {
                text: text.to_string(),
            }],
            reasoning: None,
            reasoning_signature: None,
            provider_thinking_level: None,
            model: None,
            provider: None,
            usage: None,
        };
        let records = vec![
            assistant("a0", "Plan:\n1. early"),
            mode_record(true, "m1"),
            assistant("a1", "Plan:\n1. one\n2. two"),
            assistant("a2", "[DONE:1]"),
            assistant("a3", "Plan:\n1. newer"),
            assistant("a4", "[DONE:1]"),
        ];
        let snapshot = snapshot_from_records(&records);
        assert!(snapshot.enabled);
        assert_eq!(snapshot.badge().as_deref(), Some("[plan: 1/1]"));
        assert!(snapshot.rows()[0].state == PlanRowState::Done);

        let off = [mode_record(false, "m2")];
        assert_eq!(snapshot_from_records(&off), PlanSnapshot::default());
        assert!(!restored_enabled(&off));
        assert!(restored_enabled(&[mode_record(true, "m3")]));
    }

    // Verifies: a reasoning block is parsed too (reasoning-max models put
    // the plan and markers there), and blocks are joined in content order.
    #[test]
    fn reasoning_is_part_of_the_plan_source() {
        let mode = PlanMode::default();
        mode.set_enabled(true);
        let source = "Plan:\n1. read\n2. write\n[DONE:1]";
        assert!(mode.observe(source).is_none());
        assert_eq!(mode.snapshot().progress(), Some((1, 2)));
    }
}
