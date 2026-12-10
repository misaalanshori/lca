//! The one-question dialog probes (gh #407 §4.8): `ask-select` and `ask-input`
//! ask the host's own picker and text field, and report the answer as data.
//!
//! They exist because the RPC wire is only proven by a **real turn** asking a
//! real question: the receipt for the headless bridge is one `--mode rpc` run
//! whose model calls this probe, whose client answers the record, and whose tool
//! result carries the text the client chose. `ask-confirm` and
//! `ask-questionnaire` already cover the other two; this fills the ladder.
//!
//! A dismissal is `ok` too, exactly as in the two before it: the question was
//! asked and answered (with nothing), which is what the probe reports.

use crate::{Cap, CapabilityError, ModeOutcome, fail};

/// Ask the host's picker over `options` and report the pick (or the dismissal).
pub(crate) fn ask_select(cap: &dyn Cap, args: &serde_json::Value) -> ModeOutcome {
    let title = args
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("Pick one");
    let options: Vec<String> = args
        .get("options")
        .cloned()
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_else(|| vec!["alpha".to_string(), "beta".to_string(), "gamma".to_string()]);
    match cap.dialog_select(title, &options) {
        Ok(Some(pick)) => ModeOutcome {
            ok: true,
            text: format!("select: {pick}"),
            extras: Default::default(),
        },
        Ok(None) => ModeOutcome {
            ok: true,
            text: "select: dismissed".to_string(),
            extras: Default::default(),
        },
        Err(err) => fail(CapabilityError::Invalid(err)),
    }
}

/// Ask the host's single-line field and report what came back (or the
/// dismissal, which an empty submit is too).
pub(crate) fn ask_input(cap: &dyn Cap, args: &serde_json::Value) -> ModeOutcome {
    let label = args
        .get("label")
        .and_then(|v| v.as_str())
        .unwrap_or("Enter a value");
    let placeholder = args.get("placeholder").and_then(|v| v.as_str());
    match cap.dialog_input(label, placeholder) {
        Ok(Some(text)) => ModeOutcome {
            ok: true,
            text: format!("input: {text}"),
            extras: Default::default(),
        },
        Ok(None) => ModeOutcome {
            ok: true,
            text: "input: dismissed".to_string(),
            extras: Default::default(),
        },
        Err(err) => fail(CapabilityError::Invalid(err)),
    }
}

/// Ask the host's multi-line editor and report what came back.
///
/// The answer is one string that may hold newlines, so the probe renders them
/// escaped (`\n`): a test that diffed two delivery modes on a raw multi-line
/// value would be diffing the harness's line splitting instead of the answer.
pub(crate) fn ask_editor(cap: &dyn Cap, args: &serde_json::Value) -> ModeOutcome {
    let title = args
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("Edit the text");
    let prefill = args.get("prefill").and_then(|v| v.as_str());
    match cap.dialog_editor(title, prefill) {
        Ok(Some(text)) => ModeOutcome {
            ok: true,
            text: format!("editor: {}", text.replace('\n', "\\n")),
            extras: Default::default(),
        },
        Ok(None) => ModeOutcome {
            ok: true,
            text: "editor: dismissed".to_string(),
            extras: Default::default(),
        },
        Err(err) => fail(CapabilityError::Invalid(err)),
    }
}
