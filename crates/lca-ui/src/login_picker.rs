//! The `/login` option picker's body rows (gh #398 gap 4).
//!
//! Rows carry their credential provenance on the row itself: the source
//! (`✓ env: VAR`, `✓ configured`), the absence (`• not configured`), an
//! unresolved stored key, or the cross-type warning (`• API key configured`)
//! when another credential kind already covers the provider. The auth-type
//! badge is drawn only when the list mixes types, so a uniform list stays
//! quiet. Everything is styled from the live theme here, so a theme change or
//! palette settle re-colours the picker with the rest of the frame.

use crate::state::{CredentialStatus, PickerPrompt};
use crate::theme::{Role, Theme};

/// Build the picker's body for the painted window `start..end` (indices into
/// `picker.options`), including the header, the scroll counter, and one row per
/// option with its badges and provenance.
pub(crate) fn body(picker: &PickerPrompt, theme: &Theme, start: usize, end: usize) -> Vec<String> {
    let mut body = vec!["Sign in with:".to_string(), String::new()];
    let mut types = picker
        .options
        .iter()
        .map(|option| option.auth_type.as_str())
        .filter(|label| !label.is_empty());
    let first = types.next();
    let mixed = types.any(|label| Some(label) != first);
    let badge = theme.role(Role::Muted);
    let dim = theme.role(Role::Dim);
    let success = theme.role(Role::Success);
    let warning = theme.role(Role::Warning);
    let error = theme.role(Role::Error);
    let muted = theme.role(Role::Muted);
    for (index, option) in picker.options.iter().enumerate().take(end).skip(start) {
        let cursor = if index == picker.selected { '>' } else { ' ' };
        let mut row = format!(" {cursor} {}", option.label);
        if mixed && !option.auth_type.is_empty() {
            row.push_str(&badge(&format!(" [{}]", option.auth_type)));
        }
        match &option.credential {
            CredentialStatus::NotConfigured => row.push_str(&muted(" • not configured")),
            CredentialStatus::Configured => row.push_str(&success(" ✓ configured")),
            CredentialStatus::Env(variable) => {
                row.push_str(&success(&format!(" ✓ env: {variable}")));
            }
            CredentialStatus::Unresolved => {
                row.push_str(&format!(
                    "{}{}",
                    muted(" • "),
                    error("stored key did not resolve")
                ));
            }
            CredentialStatus::CoveredBy(label) => {
                row.push_str(&format!(
                    "{}{}",
                    muted(" • "),
                    warning(&format!("{label} configured"))
                ));
            }
            // A local/credential-free choice says nothing: no credential to
            // name and no `not configured` noise.
            CredentialStatus::NotRequired => {}
        }
        if !option.hint.is_empty() {
            row.push_str(&dim(&format!("   {}", option.hint)));
        }
        body.push(row);
    }
    if start > 0 || end < picker.options.len() {
        body.push(format!(
            "   [{}/{}]",
            picker.selected + 1,
            picker.options.len()
        ));
    }
    body
}
