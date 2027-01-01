//! Error digest cards (gh #390): a long provider or tool error collapses to
//! its human core plus a remediation hint, and expands to the numbered raw
//! text. The error card lives beside its own rows (gate 11's ceiling).

use lca_tui::engine::keybindings::KeybindingsManager;
use lca_tui::engine::text::{truncate_to_width, wrap_text_with_ansi};

use super::{Entry, Transcript};
use crate::theme::{Role, Theme};

/// The maximum number of raw lines an expanded error shows.
pub(super) const EXPANDED_LIMIT: usize = 200;

/// The longest raw error shown whole while collapsed; anything longer is
/// digested so a 40-line provider blob cannot flood the transcript.
pub(super) const WHOLE_LINES: usize = 3;

/// The remediation hint for a turn's error class (gh #390). Classes the
/// vocabulary does not name carry no hint rather than a guess.
pub(super) fn hint_for(class: &str) -> Option<String> {
    let hint = match class {
        "auth" => "run /login NAME",
        "rate_limit" => "wait, or choose another model with /model",
        "context" => "run /compact",
        "permission" => "see /permissions",
        "network" => "check the connection or the proxy (lca doctor)",
        _ => return None,
    };
    Some(hint.to_string())
}

/// The one-line human core of an error payload: a JSON body's
/// `error.message` when present, otherwise the first line that is not a JSON
/// brace. The raw text stays beside it for the expanded view.
#[must_use]
pub(super) fn digest(raw: &str) -> String {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(raw.trim())
        && let Some(message) = value
            .get("error")
            .and_then(|error| error.get("message"))
            .and_then(|message| message.as_str())
            .filter(|message| !message.trim().is_empty())
    {
        return message.trim().to_string();
    }
    raw.lines()
        .map(str::trim)
        .find(|line| {
            !line.is_empty()
                && !line.starts_with('{')
                && !line.starts_with('}')
                && !line.starts_with('[')
                && !line.starts_with(']')
        })
        .or_else(|| raw.lines().map(str::trim).find(|line| !line.is_empty()))
        .unwrap_or_default()
        .to_string()
}

/// Render one digest entry. Up to three raw lines keep the pre-digest shape
/// (the whole error in the error colour); longer payloads collapse to at most
/// three rows and open to the numbered raw text.
#[allow(clippy::too_many_arguments)] // digest/hint/raw + the render context the other entries share
pub(super) fn render_error(
    digest: &str,
    hint: Option<&str>,
    raw: &str,
    width: u16,
    theme: &Theme,
    keybindings: &KeybindingsManager,
    expanded: bool,
    out: &mut Vec<String>,
) {
    let lines: Vec<&str> = raw.lines().collect();
    if lines.len() <= WHOLE_LINES {
        out.extend(wrap_text_with_ansi(&(theme.error)(raw), width as usize));
        return;
    }
    if expanded {
        for (index, line) in lines.iter().take(EXPANDED_LIMIT).enumerate() {
            let numbered = format!("{:>3} {}", index + 1, line);
            out.extend(wrap_text_with_ansi(
                &(theme.error)(&numbered),
                width as usize,
            ));
        }
        return;
    }
    let w = width as usize;
    let digest_row = truncate_to_width(digest, w.saturating_sub(2).max(1), "…", false);
    out.extend(wrap_text_with_ansi(
        &(theme.error)(&format!("✗ {digest_row}")),
        w,
    ));
    if let Some(hint) = hint {
        out.extend(wrap_text_with_ansi(&(theme.role(Role::Muted))(hint), w));
    }
    let more = lines.len().saturating_sub(1);
    let keys = keybindings.display_keys("app.tools.expand");
    let marker = if keys.is_empty() {
        format!("… {more} more lines")
    } else {
        format!("… {more} more lines, {}", keys.to_lowercase())
    };
    out.extend(wrap_text_with_ansi(&(theme.role(Role::Muted))(&marker), w));
}

impl Transcript {
    /// Append an error. This is the channel a terminal turn failure belongs
    /// on (gh #590): the turn's own event paints it once, as a digest entry
    /// that expands to the numbered raw text (gh #390).
    pub fn push_error(&mut self, text: impl Into<String>) {
        self.push_error_with_class(text, None);
    }

    /// Append an error with the turn's error class, so the collapsed card
    /// names the remediation (gh #390).
    pub fn push_error_with_class(&mut self, text: impl Into<String>, class: Option<&str>) {
        let raw = text.into();
        let digest = super::error_card::digest(&raw);
        let hint = class.and_then(super::error_card::hint_for);
        self.entries.push(Entry::Error { digest, hint, raw });
    }

    /// Append a cancelled turn's muted line (gh #390): cancellation is not a
    /// failure and must never paint in the error colour.
    pub fn push_cancelled(&mut self) {
        self.entries.push(Entry::Muted("Cancelled by user".into()));
    }
}
