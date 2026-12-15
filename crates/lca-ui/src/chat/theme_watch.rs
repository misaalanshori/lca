//! The custom-theme file watcher (gh #397 slice 2).
//!
//! # What is watched
//!
//! The file the active `ui.theme` setting resolved to (`theme::theme_file`),
//! polled from the loop tick by content rather than mtime: a fast save that
//! lands inside the filesystem's timestamp granularity is still seen, and a
//! deleted file is distinguished from a valid one. The poll reads the file,
//! compares its text, and on a change re-parses it against the same scheme base
//! the loader used.
//!
//! # The lease
//!
//! A watch is stamped with a [`UiLease`] on `Chat`'s private `theme_watch_host`
//! (the gh #407 slice 8 generation shape). Every theme switch, preview move,
//! session switch (`load_records`) and exit calls `begin_session()` through
//! [`Chat::arm_theme_watch_for`] or [`Chat::stop_theme_watch`], which revokes
//! the old lease. [`Chat::poll_theme_watch`] checks `is_live()` at the top of
//! every tick and drops a dead watch instead of applying a stale file's
//! contents.
//!
//! # Invalid and missing files
//!
//! A mid-write invalid file or a deleted file never replaces the palette: the
//! last valid theme stays painted, and a **non-destructive** dock notice names
//! the file and the parse error (or removal). The next valid save replaces the
//! palette and clears the notice.

use std::path::PathBuf;

use lca_protocol::ui::UiLease;
use lca_tui::engine::colors::ColorScheme;

use super::Chat;

/// One armed watch. `state` is the last observed file state, so an unchanged
/// file - including an unchanged invalid save - is silent on later ticks.
pub(crate) struct ThemeWatch {
    pub(crate) lease: UiLease,
    pub(crate) path: PathBuf,
    pub(crate) setting: String,
    pub(crate) base_scheme: Option<ColorScheme>,
    state: WatchState,
}

enum WatchState {
    Text(String),
    Missing(String),
}

enum Watched {
    Unchanged,
    Reloaded(Box<crate::theme::Theme>),
    Notice(String),
}

/// The file's own name, for the leading half of a notice that must stay
/// readable when the dock truncates a long absolute path.
fn file_label(path: &std::path::Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string())
}

fn invalid_notice(setting: &str, path: &std::path::Path, reason: &str) -> String {
    format!(
        "theme `{setting}`: {} is invalid ({reason}); keeping the last valid theme ({})",
        file_label(path),
        path.display()
    )
}

fn removed_notice(setting: &str, path: &std::path::Path) -> String {
    format!(
        "theme `{setting}`: {} was removed; keeping the last valid theme ({})",
        file_label(path),
        path.display()
    )
}

impl Chat {
    /// Arm (or re-arm) the watch for `setting` at `scheme`. Always bumps the
    /// watch generation first, so every previously issued lease dies here.
    pub(crate) fn arm_theme_watch_for(&mut self, setting: &str, scheme: Option<ColorScheme>) {
        self.theme_watch_host.begin_session();
        self.theme_watch = None;
        self.theme_watch_notice = None;
        let Some(path) = crate::theme::theme_file(setting, scheme, &self.theme_extra_dirs) else {
            return;
        };
        let Ok(text) = std::fs::read_to_string(&path) else {
            return;
        };
        let lease = self.theme_watch_host.lease();
        self.theme_watch = Some(ThemeWatch {
            lease,
            path,
            setting: setting.to_string(),
            base_scheme: scheme,
            state: WatchState::Text(text),
        });
    }

    /// Re-arm for the committed setting (session switch, startup).
    pub(crate) fn rearm_theme_watch(&mut self) {
        let setting = self.theme_setting.clone();
        self.arm_theme_watch_for(&setting, crate::theme::detect_scheme());
    }

    /// Revoke the watch at exit (gh #407 slice 8's exit arm).
    pub(crate) fn stop_theme_watch(&mut self) {
        self.theme_watch_host.begin_session();
        self.theme_watch = None;
        self.theme_watch_notice = None;
    }

    /// The current watch lease, for the lifecycle row (gh #397 slice 2).
    #[must_use]
    pub fn theme_watch_lease(&self) -> Option<UiLease> {
        self.theme_watch.as_ref().map(|watch| watch.lease.clone())
    }

    /// The sticky non-destructive notice for the active theme file, if any.
    #[must_use]
    pub fn theme_watch_notice(&self) -> Option<&str> {
        self.theme_watch_notice.as_deref()
    }

    /// Check the watched file once. `true` means the frame changed (a valid
    /// save repainted, a new notice appears, or a valid save cleared one).
    pub(crate) fn poll_theme_watch(&mut self) -> bool {
        let Some(mut watch) = self.theme_watch.take() else {
            return false;
        };
        if !watch.lease.is_live() {
            return false;
        }
        let outcome = match std::fs::read_to_string(&watch.path) {
            Ok(text) => {
                if matches!(&watch.state, WatchState::Text(previous) if *previous == text) {
                    Watched::Unchanged
                } else {
                    watch.state = WatchState::Text(text.clone());
                    let support = self.color_support;
                    match crate::theme::apply_file_at(
                        &watch.setting,
                        &text,
                        watch.base_scheme,
                        support,
                    ) {
                        Ok((theme, _applied)) => Watched::Reloaded(Box::new(theme)),
                        Err(reason) => Watched::Notice(invalid_notice(
                            &watch.setting,
                            &watch.path,
                            &reason.to_string(),
                        )),
                    }
                }
            }
            Err(err) => {
                let message = if err.kind() == std::io::ErrorKind::NotFound {
                    removed_notice(&watch.setting, &watch.path)
                } else {
                    format!(
                        "theme `{}`: {} could not be read ({err}); keeping the last valid theme ({})",
                        watch.setting,
                        file_label(&watch.path),
                        watch.path.display()
                    )
                };
                if matches!(&watch.state, WatchState::Missing(previous) if *previous == message) {
                    Watched::Unchanged
                } else {
                    watch.state = WatchState::Missing(message.clone());
                    Watched::Notice(message)
                }
            }
        };
        self.theme_watch = Some(watch);
        match outcome {
            Watched::Unchanged => false,
            Watched::Reloaded(theme) => {
                self.theme = *theme;
                self.transcript.note_theme_change();
                self.theme_watch_notice = None;
                true
            }
            Watched::Notice(message) => {
                if self.theme_watch_notice.as_deref() == Some(message.as_str()) {
                    false
                } else {
                    self.theme_watch_notice = Some(message);
                    true
                }
            }
        }
    }
}
