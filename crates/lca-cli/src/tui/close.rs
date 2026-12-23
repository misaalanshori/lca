//! The interface close-out: flush hooks, close sessions. Split from
//! `mod.rs` for the workspace file ceiling (gate 11). Behaviour
//! unchanged.

use super::Ui;

impl Ui {
    /// This session's temp dir (gh #160), resolved and validated at
    /// construction; the session's owner in `Ui` owns it (gh #626).
    pub(super) fn temp_dir(&self) -> std::path::PathBuf {
        self.temp.path()
    }

    /// The resume command for the session this run ended in (gh #403 gap 2).
    ///
    /// `None` unless all three honesty gates hold: stdout is a TTY, some session
    /// this run touched was written, and the terminal is still there. The
    /// command string itself comes from `lca_ui::resume_command`, the same
    /// formatter the fullscreen-exit hint uses.
    ///
    /// **Which session.** The one the run *ended* in, not the one it launched
    /// with: a `/tree` jump or an in-session `/resume` switches
    /// `current_session`, and naming the launch argument would point the user at a
    /// transcript they had already left. The one exception is a session that was
    /// never written - a tab the user opened and did not type into is *pending*
    /// (gh #122) - and then the newest tab this run opened that *was* written is
    /// named instead, because naming nothing while a session sits on disk breaks
    /// the promise exactly when the user has work to get back to.
    pub(super) fn exit_resume_hint(&self) -> Option<String> {
        use std::io::IsTerminal as _;
        // Gate 0, ahead of the other two: **nobody is there to read it.** A hint
        // printed into a terminal that has gone away is not just useless - on macOS
        // the write fails and `println!` panics, turning a clean dead-tty exit (129)
        // into a crash-shaped 101. The loop records the hangup process-wide for
        // exactly this caller, which holds no terminal of its own.
        if lca_tui::engine::signals::requested() {
            return None;
        }
        // Gh #675: a volatile (`--no-session`) store is deleted when `Ui`
        // drops `_volatile`, so no resume command could work. Gate it before
        // any session lookup or path check - the hint must stay honest.
        if self._volatile.is_some() {
            return None;
        }
        let ended = self
            .current_session
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let opened: Vec<String> = self
            .opened_sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        // Newest first: `opened_sessions` pushes in open order, and the most
        // recent tab is the one a user means when they say "the session".
        let opened = opened
            .iter()
            .rev()
            .filter_map(|id| self.store.session(&self.cwd, id).ok());
        let session = exit_session(ended, opened, self._volatile.is_some())?;
        let id = session.id().to_string();
        let dir = session.dir().to_path_buf();
        // A session under the default data home needs only `--resume <id>`;
        // anywhere else needs the path too, because `--resume` resolves against
        // the current home.
        let relocated = !dir.starts_with(crate::data_dir());
        let session_dir = relocated.then_some(dir.as_path());
        lca_ui::resume_command::exit_resume_hint(&id, session_dir, std::io::stdout().is_terminal())
    }

    /// The close-out: stop this session's inbound HTTP listener, let hooks
    /// flush state, then close every session this run opened (gh #209 -
    /// background tabs end cleanly too, never crash-shaped).
    ///
    /// The listener stops **first** (gh #363, ADR-0049): a request arriving
    /// while hooks flush would be answered by an extension whose session is
    /// already closing, and the port must be free before this returns so a
    /// restarted session can take the same one.
    /// Close out, then say how to come back (gh #403 gap 2).
    ///
    /// The print lives here rather than at the call site so no exit path can
    /// close a session and forget the hint - the same "one seam" rule the
    /// fullscreen notice and #403 gap 1's selection reset follow.
    pub(super) fn close(&self) {
        // Gh #635: nothing is listening any more, so a seam that starts waiting
        // during the close-out must answer itself. Set before the hooks below,
        // which may ask.
        self.shutdown.cancel();
        crate::lock(&self.session_http).stop();
        let registry = self.registry();
        lca_core::drive_blocking(async move {
            registry.on_session_close().await;
        });
        let opened = self
            .opened_sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        for id in opened {
            if let Ok(session) = self.store.session(&self.cwd, &id) {
                let _ = self.store.close(&session);
            }
        }
        // Every session is closed, so the hint's second gate is now answerable.
        if let Some(hint) = self.exit_resume_hint() {
            println!("{hint}");
        }
    }
}

/// The session an exit names (gh #403 gap 2): the one the run **ended** in when
/// it was written, else the newest opened one that was.
///
/// The fallback is for a tab the user opened and did not type into: a fresh
/// session is *pending* (gh #122 writes nothing until the first record), so the
/// ended session fails the "was it written" gate - while the tab they came from
/// is on disk. Naming nothing there would break the promise precisely when the
/// user has work to get back to.
///
/// Pure over session handles so the rule is testable without a terminal: the
/// filesystem question is `log_path().is_file()`, which `SessionStore::close`
/// asks for the same reason, so the hint cannot advertise a session that was
/// never written.
fn exit_session(
    ended: lca_session::Session,
    opened_newest_first: impl Iterator<Item = lca_session::Session>,
    volatile: bool,
) -> Option<lca_session::Session> {
    if volatile {
        return None;
    }
    std::iter::once(ended)
        .chain(opened_newest_first)
        .find(|session| session.log_path().is_file())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

    use super::exit_session;
    use lca_session::SessionStore;

    /// One scratch store plus its project directory.
    fn store(root: &std::path::Path) -> (SessionStore, std::path::PathBuf) {
        let project = root.join("project");
        std::fs::create_dir_all(&project).expect("project dir");
        (SessionStore::new(root.join("data")), project)
    }

    /// A session handle whose log file exists only when `written`: `new_pending`
    /// is the lazy form the interface mints, and `append` is what materializes it.
    fn session(
        store: &SessionStore,
        project: &std::path::Path,
        id: &str,
        written: bool,
    ) -> lca_session::Session {
        let session = store
            .new_pending_with_id(project, id, "test")
            .expect("a pending session");
        if written {
            store
                .append(
                    &session,
                    lca_protocol::Record::SessionStart {
                        v: 1,
                        ts: 0,
                        agent_version: "0.7.0".to_string(),
                        abi_version: "0.7".to_string(),
                        working_dir: project.display().to_string(),
                    },
                )
                .expect("write the first record");
            assert!(session.log_path().is_file(), "the log exists after a write");
        } else {
            assert!(
                !session.log_path().is_file(),
                "a pending session has no log until it is written"
            );
        }
        session
    }

    // Verifies: gh #403 gap 2 - the session the run ended in wins when it was
    // written, even though older tabs are on disk.
    #[test]
    fn the_ended_session_wins_when_it_was_written() {
        let root = lca_testkit::scratch_path("lca-exit-session-ended");
        let _ = std::fs::remove_dir_all(&root);
        let (store, project) = store(&root);
        let ended = session(&store, &project, "ended", true);
        let older = session(&store, &project, "older", true);
        let chosen = exit_session(ended, std::iter::once(older), false).expect("a session");
        assert_eq!(chosen.id(), "ended");
    }

    // Verifies: gh #403 gap 2 - a tab opened and never typed into is pending, so
    // the hint names the newest **written** session instead of going silent. This
    // is the tab-then-quit case, measured on a pane: it used to print nothing at
    // all though a session from that very run was on disk.
    #[test]
    fn a_pending_ended_session_falls_back_to_the_newest_written_tab() {
        let root = lca_testkit::scratch_path("lca-exit-session-fallback");
        let _ = std::fs::remove_dir_all(&root);
        let (store, project) = store(&root);
        let ended = session(&store, &project, "fresh-tab", false);
        let newest = session(&store, &project, "newest-written", true);
        let oldest = session(&store, &project, "oldest-written", true);
        let chosen = exit_session(ended, [newest, oldest].into_iter(), false).expect("a session");
        assert_eq!(chosen.id(), "newest-written", "the newest written tab");
    }

    // Verifies: gh #675 - a volatile store has no durable session to name, so
    // the hint is silent even when a written log exists under a non-data-home
    // temp path.
    #[test]
    fn a_volatile_run_names_no_session_for_the_exit_hint() {
        let root = lca_testkit::scratch_path("lca-exit-session-volatile");
        let _ = std::fs::remove_dir_all(&root);
        let (store, project) = store(&root);
        let ended = session(&store, &project, "temp", true);
        assert!(
            exit_session(ended, std::iter::empty(), true).is_none(),
            "a --no-session run never advertises its deleted temp session"
        );
    }

    // Verifies: gh #403 gap 2's gate 2 - nothing written anywhere means nothing to
    // advertise, whatever the candidate list looks like.
    #[test]
    fn nothing_written_names_nothing() {
        let root = lca_testkit::scratch_path("lca-exit-session-unwritten");
        let _ = std::fs::remove_dir_all(&root);
        let (store, project) = store(&root);
        let ended = session(&store, &project, "ended", false);
        let opened = session(&store, &project, "opened", false);
        assert!(
            exit_session(ended, std::iter::once(opened), false).is_none(),
            "a launch-and-quit run advertises nothing"
        );
    }
}
