//! The plan vocabulary's rows (gh #409 §4.1/§4.1b, slice 3): the badge/HUD
//! projection, the grammar and marker, the phase model and the execute-choice
//! record. Split from `plan.rs` at gate 11's ceiling; the module name stays
//! `tests`, so every row's path (`plan::tests::<row>`) is unchanged.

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
        phase: PlanPhase::Planning,
        plan: None,
        choice: None,
    };
    assert_eq!(planning.badge().as_deref(), Some("⏸ plan"));
    let executing = PlanSnapshot {
        phase: PlanPhase::Planning,
        plan: Some(Arc::new(plan_with(&[1, 3], 5))),
        choice: None,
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
        phase: PlanPhase::Planning,
        plan: Some(Arc::new(plan_with(&[1], 3))),
        choice: None,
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
        phase: PlanPhase::Executing,
        plan: Some(Arc::new(plan_with(&[1, 2, 3], 3))),
        choice: Some(PlanChoice::Track),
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
    let Extract::Malformed { line, text, .. } = extract("Plan:\nThis is prose\n1. a step") else {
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
    assert_eq!(snapshot.phase, PlanPhase::Planning);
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

// Verifies: gh #409 slice 3 - the four answers, in dialog order, with one
// wire spelling each and one row a user reads; only the two that execute
// leave plan mode.
#[test]
fn the_four_answers_have_one_wire_spelling_and_one_label() {
    let names: Vec<&str> = PlanChoice::ALL.iter().map(|c| c.name()).collect();
    assert_eq!(names, vec!["track", "clear", "stay", "refine"]);
    for choice in PlanChoice::ALL {
        assert_eq!(PlanChoice::parse(choice.name()), Some(choice));
        assert!(!choice.label().is_empty(), "{}", choice.name());
        assert!(
            choice.label().to_lowercase().contains(match choice {
                PlanChoice::Track => "track",
                PlanChoice::Clear => "clear",
                PlanChoice::Stay => "stay",
                PlanChoice::Refine => "refine",
            }),
            "the row says what the answer is: {}",
            choice.label()
        );
    }
    assert_eq!(PlanChoice::parse("execute"), None);
    assert!(PlanChoice::Track.executes() && PlanChoice::Clear.executes());
    assert!(!PlanChoice::Stay.executes() && !PlanChoice::Refine.executes());
}

// Verifies: gh #409 slice 3 - `track` leaves the read-only phase but keeps
// the plan, and the tracker keeps folding `[DONE:n]` afterwards; `stay`
// keeps the read-only guard; a choice that would execute with no plan
// stays read-only.
#[test]
fn executing_keeps_the_plan_and_stops_withholding_tools() {
    let mode = PlanMode::default();
    mode.set_enabled(true);
    assert!(mode.observe("Plan:\n1. one\n2. two").is_none());
    mode.choose(PlanChoice::Track);
    assert_eq!(mode.phase(), PlanPhase::Executing);
    assert!(!mode.enabled(), "executing is not read-only");
    assert_eq!(mode.snapshot().badge().as_deref(), Some("[plan: 0/2]"));
    assert_eq!(mode.snapshot().choice, Some(PlanChoice::Track));
    // The HUD is the tracker: markers still land while executing.
    assert!(mode.observe("step one [DONE:1]").is_none());
    assert_eq!(mode.snapshot().progress(), Some((1, 2)));

    // `stay` and `refine` stay read-only, and keep the plan.
    let staying = PlanMode::default();
    staying.set_enabled(true);
    staying.observe("Plan:\n1. one");
    staying.choose(PlanChoice::Stay);
    assert_eq!(staying.phase(), PlanPhase::Planning);
    assert!(staying.enabled(), "stay must keep the read-only guard");
    staying.choose(PlanChoice::Refine);
    assert_eq!(staying.phase(), PlanPhase::Planning);

    // A choice never turns full access on without a plan to track.
    let empty = PlanMode::default();
    empty.set_enabled(true);
    empty.choose(PlanChoice::Track);
    assert_eq!(empty.phase(), PlanPhase::Planning);
    assert!(empty.enabled());
    assert_eq!(empty.snapshot().choice, None);

    // Off beats everything: the same toggle that always cleared the plan.
    mode.set_enabled(false);
    assert!(mode.snapshot().plan.is_none());
    assert_eq!(mode.snapshot().badge(), None);
}

// Verifies: gh #409 slice 3 - the record carries the phase **and** the
// answer, and reading it back restores what a resumed session needs; every
// answer's phase is derived, never passed beside it.
#[test]
fn the_mode_record_carries_the_phase_and_the_answer() {
    for choice in PlanChoice::ALL {
        let change = PlanModeChange::Choice(choice);
        let expected = if choice.executes() {
            PlanPhase::Executing
        } else {
            PlanPhase::Planning
        };
        assert_eq!(change.phase(), expected, "{}", choice.name());
        let data = change.record_data();
        assert_eq!(data["phase"], expected.name());
        assert_eq!(data["choice"], choice.name());
        assert_eq!(
            data["enabled"],
            serde_json::Value::Bool(expected == PlanPhase::Planning),
            "the slice-1 key stays truthful"
        );
    }
    assert_eq!(PlanModeChange::Toggle(true).phase(), PlanPhase::Planning);
    assert_eq!(PlanModeChange::Toggle(false).phase(), PlanPhase::Off);
    assert!(
        PlanModeChange::Toggle(true)
            .record_data()
            .get("choice")
            .is_none()
    );

    // Round trip: the writer's own data through the reader the resume uses.
    let record = |data: serde_json::Value, id: &str| Record::Custom {
        v: crate::FORMAT_VERSION,
        ts: 1,
        id: id.to_string(),
        parent: None,
        custom_type: PLAN_MODE_RECORD.to_string(),
        data,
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
        record(PlanModeChange::Toggle(true).record_data(), "m0"),
        assistant("a1", "Plan:\n1. one\n2. two"),
        record(
            PlanModeChange::Choice(PlanChoice::Clear).record_data(),
            "m1",
        ),
        assistant("a2", "[DONE:1]"),
    ];
    let snapshot = snapshot_from_records(&records);
    assert_eq!(snapshot.phase, PlanPhase::Executing);
    assert_eq!(snapshot.choice, Some(PlanChoice::Clear));
    assert_eq!(snapshot.progress(), Some((1, 2)));
    assert_eq!(snapshot.badge().as_deref(), Some("[plan: 1/2]"));

    // Turning off after a choice still drops the plan entirely.
    let off = [
        record(
            PlanModeChange::Choice(PlanChoice::Track).record_data(),
            "m2",
        ),
        record(PlanModeChange::Toggle(false).record_data(), "m3"),
    ];
    assert_eq!(snapshot_from_records(&off), PlanSnapshot::default());
}

// Verifies: gh #409 slice 3 - a slice-1/2 record (no `phase` key) still
// restores the read-only mode it recorded, so old logs do not lose the
// mode on resume.
#[test]
fn a_slice_two_record_still_restores_the_mode_it_recorded() {
    let legacy = |enabled: bool| Record::Custom {
        v: crate::FORMAT_VERSION,
        ts: 1,
        id: "m".to_string(),
        parent: None,
        custom_type: PLAN_MODE_RECORD.to_string(),
        data: serde_json::json!({ "enabled": enabled }),
    };
    assert_eq!(
        snapshot_from_records(&[legacy(true)]).phase,
        PlanPhase::Planning
    );
    assert_eq!(
        snapshot_from_records(&[legacy(false)]).phase,
        PlanPhase::Off
    );
    // An unreadable phase is treated as absent, never as a guess.
    let unknown = Record::Custom {
        v: crate::FORMAT_VERSION,
        ts: 1,
        id: "u".to_string(),
        parent: None,
        custom_type: PLAN_MODE_RECORD.to_string(),
        data: serde_json::json!({ "enabled": true, "phase": "paused" }),
    };
    assert_eq!(snapshot_from_records(&[unknown]).phase, PlanPhase::Planning);
}
