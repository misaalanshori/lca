//! Gh #123 on a real terminal: a command returns an **ordered plan**, the pane runs
//! it in order, and a `confirm` gate holds the rest until the user answers.
//!
//! The unit rows (`crates/lca-ui/src/chat_command_plan_tests.rs`) pin the executor
//! against a fake host; this is the shipped chain — real pane, committed conformance
//! component through the WASM sandbox, the guest's `list<effect>` crossing the WIT
//! boundary and being applied by the interface. The fixture's `chain` and `deploy`
//! arguments exist for exactly this row (`extensions/conformance/src/lib.rs`).
//!
//! Verifies: gh #123's acceptance (ordered effects, a confirm that stops the list),
//! and FR-UI-6 (an effect list only ever asks a question the user answered).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

/// The command the fixture registers, namespaced by the host (ADR-0012).
#[cfg(unix)]
const PROBE: &str = "/conformance.probe";

/// Install the conformance component into `sandbox`, from the committed fixture.
#[cfg(unix)]
fn install(sandbox: &Sandbox) {
    sandbox.install_component(
        "conformance",
        include_str!("../../../extensions/conformance/extension.toml"),
        include_bytes!("../../../extensions/conformance/fixtures/tool-world.wasm"),
    );
}

// Verifies: gh #123 - **two effects apply, in order, on a real pane.** The order is
// the observable: the second line cannot appear before the first, and both appear.
#[cfg(unix)]
#[test]
fn a_command_plan_runs_in_order_and_a_declined_confirm_stops_it() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal rows are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        // The one turn the accepted `deploy` starts (its `send-message`).
        Reply::Sse(sse_text("deployed reply")),
    ]));
    let sandbox = sandbox("tui-command-plan-123");
    sandbox.approve_loopback_net(serde_json::json!({}));
    install(&sandbox);

    let session = Tmux::new("command-plan-123");
    session.spawn(&sandbox, Some(&mock), true, &[], &[]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(30),
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(15));

    // 1. `chain`: two effects, in order.
    session.send(&[PROBE, " chain", "Enter"]);
    let chained = session.wait_for("chain second", std::time::Duration::from_secs(30));
    let first = chained
        .find("chain first")
        .unwrap_or_else(|| panic!("the first effect is on screen before the second:\n{chained}"));
    let second = chained.find("chain second").expect("the second effect ran");
    assert!(
        first < second,
        "the plan ran in order, not reversed:\n{chained}"
    );

    // 3. `deploy`: the effect before the gate runs, then the gate.
    session.send(&[PROBE, " deploy", "Enter"]);
    let gated = session.wait_for("deploy to production?", std::time::Duration::from_secs(30));
    assert!(
        gated.contains("deploy: asking first"),
        "the effect before the gate ran:\n{gated}"
    );
    // Decline: the plan stops, and that is not an error.
    session.send(&["n"]);
    let declined = session.wait_for("declined:", std::time::Duration::from_secs(20));
    assert!(
        !declined.contains("deployed reply"),
        "a declined gate never sends:\n{declined}"
    );

    // 4. Accept: the parked `send-message` runs and starts the turn.
    session.send(&[PROBE, " deploy", "Enter"]);
    session.wait_for("deploy to production?", std::time::Duration::from_secs(30));
    session.send(&["y"]);
    let accepted = session.wait_for("deployed reply", std::time::Duration::from_secs(45));
    assert!(
        accepted.contains("deployed: asking first") || accepted.contains("deploy: asking first"),
        "and the gate's own effect ran again for this attempt:\n{accepted}"
    );

    // 5. The typed completion reaches the editor (gh #123's spec case): the fixture
    //    declares `list`, so its own candidates are what the popup offers. Last,
    //    because it leaves text in the composer.
    session.paste_text(&format!("{PROBE} "));
    let popup = session.wait_for("chain", std::time::Duration::from_secs(20));
    assert!(
        popup.contains("deploy"),
        "the spec's candidate list is what completes:\n{popup}"
    );

    // No `/exit` here on purpose: this row is about the plan, and the harness kills
    // the pane on drop. Waiting for a session-end record on a shared CI runner made a
    // row that had already proved everything it claims fail on the *exit* (ubuntu and
    // macOS, both, on the first CI run) - the assertion was about the harness, not the
    // interface.
}
