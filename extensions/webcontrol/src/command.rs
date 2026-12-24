//! The `/webcontrol.settings` command (gh #168 slice 3): the in-TUI settings
//! path over host dialogs.
//!
//! The command reads the same `state` settings document and credentials
//! namespace the HTTP handler uses, shows a summary, and offers the two
//! non-secret changes a local terminal user can make without typing a
//! password: toggle view-only, or turn authentication off. Passwords are
//! never entered here because dialog input echoes; the web page owns the
//! username/password flow.

use crate::settings::{
    PASSWORD_CREDENTIAL, PasswordRecord, SESSION_CREDENTIAL, SETTINGS_KEY, Settings,
    decode_settings, encode_settings,
};

/// The command leaf name; the host namespaces it as `webcontrol.settings`.
pub const COMMAND_NAME: &str = "settings";
/// The argument hint shown by the interface.
pub const COMMAND_HINT: &str = "";
/// Option offered when view-only is off.
pub const VIEW_ONLY_ON: &str = "Turn view-only on";
/// Option offered when view-only is on.
pub const VIEW_ONLY_OFF: &str = "Turn view-only off";
/// Option offered when authentication is enabled.
pub const AUTH_OFF: &str = "Turn authentication off";
/// Option that leaves the persisted settings unchanged.
pub const KEEP_SETTINGS: &str = "Keep current settings";

/// What the command needs from the extension's own state and credentials.
pub trait CommandHost {
    /// Read one key from the extension's state bag.
    ///
    /// # Errors
    ///
    /// A string naming the state capability failure.
    fn state_read(&self, key: &str) -> Result<Option<Vec<u8>>, String>;
    /// Write one key to the extension's state bag.
    ///
    /// # Errors
    ///
    /// A string naming the state capability failure.
    fn state_write(&self, key: &str, value: &[u8]) -> Result<(), String>;
    /// Read one key from the extension's credentials namespace.
    fn credential_get(&self, key: &str) -> Option<String>;
    /// Delete one key from the extension's credentials namespace.
    ///
    /// # Errors
    ///
    /// A string naming the credentials capability failure.
    fn credential_delete(&self, key: &str) -> Result<(), String>;
}

/// The host dialog surface the command uses; the WASM adapter maps it onto
/// `lca:host/ui-dialogs.select`, and tests script it directly.
pub trait CommandDialogs {
    /// A searchable single-choice picker; `Ok(None)` is a dismissal.
    ///
    /// # Errors
    ///
    /// A string naming the dialog failure.
    fn select(&mut self, title: &str, options: &[String]) -> Result<Option<String>, String>;
}

fn on_off(flag: bool) -> &'static str {
    if flag { "on" } else { "off" }
}

/// One-line summary used in the picker title.
fn summary_line(settings: &Settings, password_stored: bool) -> String {
    format!(
        "view-only {}, auth {}, username {}, password {}",
        on_off(settings.view_only),
        on_off(settings.auth_enabled),
        if settings.username.is_empty() {
            "(none)"
        } else {
            settings.username.as_str()
        },
        if password_stored {
            "stored"
        } else {
            "not stored"
        }
    )
}

/// The full summary shown in the transcript, with honest auth copy.
fn summary_text(settings: &Settings, password_stored: bool) -> String {
    let mut text = format!(
        "webcontrol settings:\n  view-only: {}\n  auth: {}\n  username: {}\n  password: {}",
        on_off(settings.view_only),
        on_off(settings.auth_enabled),
        if settings.username.is_empty() {
            "(none)"
        } else {
            settings.username.as_str()
        },
        if password_stored {
            "stored"
        } else {
            "not stored"
        },
    );
    if settings.auth_enabled && !password_stored {
        text.push_str(
            "\n  auth is on but no password is stored: sign-in cannot succeed until one is set on the web page",
        );
    }
    if !settings.auth_enabled {
        if password_stored {
            text.push_str(
                "\n  auth is managed on the web page; enable it there when you want sign-in required",
            );
        } else {
            text.push_str(
                "\n  auth is managed on the web page; no password is stored yet, so enabling it requires setting a username and password there",
            );
        }
    } else {
        text.push_str(
            "\n  auth is managed on the web page (sign-in and password changes happen there)",
        );
    }
    text.push_str(
        "\n  the TUI never asks for a password because dialog input echoes; set it on the web page",
    );
    text
}

fn persist(host: &dyn CommandHost, settings: &Settings) -> Result<(), String> {
    let bytes = encode_settings(settings)?;
    host.state_write(SETTINGS_KEY, &bytes)
}

/// Run the command and return the text shown in the transcript.
///
/// Unknown arguments are refused by name. A dialog dismissal or `Keep current
/// settings` leaves the persisted document untouched.
pub fn run(host: &dyn CommandHost, dialogs: &mut dyn CommandDialogs, argument: &str) -> String {
    if !argument.trim().is_empty() {
        return "webcontrol: /webcontrol.settings takes no argument".to_string();
    }
    let bytes = match host.state_read(SETTINGS_KEY) {
        Ok(bytes) => bytes,
        Err(err) => return format!("webcontrol: cannot read settings: {err}"),
    };
    let settings = match decode_settings(bytes.as_deref()) {
        Ok(settings) => settings,
        Err(err) => return format!("webcontrol: {err}"),
    };
    let password_stored = host
        .credential_get(PASSWORD_CREDENTIAL)
        .as_deref()
        .and_then(PasswordRecord::parse)
        .is_some();

    let toggle = if settings.view_only {
        VIEW_ONLY_OFF
    } else {
        VIEW_ONLY_ON
    };
    let mut options = vec![toggle.to_string()];
    if settings.auth_enabled {
        options.push(AUTH_OFF.to_string());
    }
    options.push(KEEP_SETTINGS.to_string());
    let title = format!(
        "webcontrol settings — {}",
        summary_line(&settings, password_stored)
    );
    let choice = match dialogs.select(&title, &options) {
        Ok(choice) => choice,
        Err(err) => return format!("webcontrol: settings dialog failed: {err}"),
    };

    let mut next = settings.clone();
    let mut outcome = "no changes".to_string();
    match choice.as_deref() {
        Some(VIEW_ONLY_ON) => {
            next.view_only = true;
            if let Err(err) = persist(host, &next) {
                return format!(
                    "{}\nwebcontrol: could not save settings: {err}",
                    summary_text(&settings, password_stored)
                );
            }
            outcome = "view-only is now on: the server refuses key input".to_string();
        }
        Some(VIEW_ONLY_OFF) => {
            next.view_only = false;
            if let Err(err) = persist(host, &next) {
                return format!(
                    "{}\nwebcontrol: could not save settings: {err}",
                    summary_text(&settings, password_stored)
                );
            }
            outcome = "view-only is now off: keys are enabled".to_string();
        }
        Some(AUTH_OFF) if settings.auth_enabled => {
            next.auth_enabled = false;
            if let Err(err) = host.credential_delete(SESSION_CREDENTIAL) {
                return format!(
                    "{}\nwebcontrol: could not turn auth off: {err}",
                    summary_text(&settings, password_stored)
                );
            }
            if let Err(err) = persist(host, &next) {
                return format!(
                    "{}\nwebcontrol: could not turn auth off: {err}",
                    summary_text(&settings, password_stored)
                );
            }
            outcome =
                "authentication is now off; the browser session token was discarded".to_string();
        }
        _ => {}
    }
    format!("{}\n{outcome}", summary_text(&next, password_stored))
}
