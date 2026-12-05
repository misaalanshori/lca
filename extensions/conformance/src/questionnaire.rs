//! The `ask-questionnaire` probe (gh #407, reshaped by gh #634).
//!
//! Split out of `lib.rs` under gate 11's ceiling. The questionnaire's answers used
//! to cross as one `", "`-joined string; they now cross as `picks`, one piece per
//! toggle or typed line, and this is where the probe renders them so the two
//! delivery modes are diffed on the declared shape.

use lca_protocol::{UiAnswer, UiQuestion};

use crate::{Cap, CapabilityError, ModeOutcome, fail};

/// Ask the host's tabbed questionnaire (or the default two-question ask when the
/// call carries none) and report each answer's pieces as text.
pub(crate) fn ask_questionnaire(cap: &dyn Cap, args: &serde_json::Value) -> ModeOutcome {
    let questions = args
        .get("questions")
        .cloned()
        .and_then(|value| serde_json::from_value::<Vec<UiQuestion>>(value).ok())
        .unwrap_or_else(default_questions);
    let title = args
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("conformance");
    match cap.dialog_questionnaire(title, &questions) {
        Ok(Some(answers)) => ModeOutcome {
            ok: true,
            text: format!("questionnaire: {}", render(&answers)),
            extras: Default::default(),
        },
        Ok(None) => ModeOutcome {
            ok: true,
            text: "questionnaire: dismissed".to_string(),
            extras: Default::default(),
        },
        Err(err) => fail(CapabilityError::Invalid(err)),
    }
}

/// The two-question ask the probe uses when the call names none.
fn default_questions() -> Vec<UiQuestion> {
    vec![
        UiQuestion {
            header: "Scope".to_string(),
            prompt: "Which scope?".to_string(),
            options: vec!["one".to_string(), "two".to_string()],
            multiple: false,
        },
        UiQuestion {
            header: "Extras".to_string(),
            prompt: "Which extras?".to_string(),
            options: vec!["a".to_string(), "b".to_string()],
            multiple: true,
        },
    ]
}

/// The answers as one line: `Header=piece, piece; Header=piece`, each typed piece
/// marked `(wrote)` - one mark per piece, which the old single `custom` flag could
/// not express for a mixed answer.
fn render(answers: &[UiAnswer]) -> String {
    answers
        .iter()
        .map(|answer| {
            let pieces: Vec<String> = answer
                .picks
                .iter()
                .map(|pick| format!("{}{}", pick.text, if pick.custom { " (wrote)" } else { "" }))
                .collect();
            format!("{}={}", answer.header, pieces.join(", "))
        })
        .collect::<Vec<_>>()
        .join("; ")
}
