//! The `screen` capability (gh #168): the host's rendered-screen snapshot and
//! key-injection seam.
//!
//! Split out of `capabilities/mod.rs` at the workspace file ceiling. The
//! capability engine owns the grant gate, the recorded refusal and the bounds;
//! the live interface installs a [`ScreenSource`] the way it installs a
//! session-control source. A host with no interface has no source and therefore
//! answers `snapshot = None` / `send-keys = io`, never stale data.

use std::sync::Arc;

use lca_protocol::CapabilityError;

use super::Capabilities;

/// The most rows one snapshot may carry.
pub const MAX_SCREEN_ROWS: usize = 512;
/// The most bytes one rendered row may carry.
pub const MAX_SCREEN_LINE_BYTES: usize = 16 * 1024;
/// The most bytes one snapshot's lines may total.
pub const MAX_SCREEN_TOTAL_BYTES: usize = 512 * 1024;
/// The most bytes one `send-keys` call may inject.
pub const MAX_KEY_BYTES: usize = 16 * 1024;

/// One rendered frame as the interface painted it: terminal dimensions plus the
/// visible rows in top-to-bottom order, ANSI SGR kept.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScreenSnapshot {
    /// Terminal columns.
    pub cols: u16,
    /// Terminal rows.
    pub rows: u16,
    /// Visible rows, already composed by the interface.
    pub lines: Vec<String>,
}

/// The live interface's screen/keys seam (gh #168): the host implements it over
/// the interface loop's latest frame and its input queue.
///
/// `snapshot` reads the last painted frame (or `None` when no interface is
/// attached); `send_keys` queues raw terminal input for the loop and returns
/// once queued, never blocking on the loop.
pub trait ScreenSource: Send + Sync {
    /// The latest painted frame, if an interface has painted one.
    fn snapshot(&self) -> Option<ScreenSnapshot>;
    /// Queue raw terminal input into the live interface's input path.
    ///
    /// # Errors
    ///
    /// [`CapabilityError::Invalid`] for unusable input, [`CapabilityError::Io`]
    /// when the queue is full or the interface is gone.
    fn send_keys(&self, data: &str) -> Result<(), CapabilityError>;
}

/// A [`ScreenSource`] behind the type-free dispatch boundary (see
/// [`SharedSessionControl`](super::SharedSessionControl)).
#[derive(Clone)]
pub struct SharedScreen(pub Arc<dyn ScreenSource>);

impl Capabilities {
    /// Install the screen/keys source (gh #168): the interface's live frame and
    /// input queue. Not grant-gated here - the manifest grant decides whether a
    /// guest may call the import, and no source is the honest headless state.
    pub fn set_screen_source(&self, source: Arc<dyn ScreenSource>) {
        *super::lock(&self.screen) = Some(source);
    }

    fn screen_source(&self) -> Option<Arc<dyn ScreenSource>> {
        super::lock(&self.screen).clone()
    }

    /// `lca:host/screen.snapshot` (gh #168): the rendered screen, or `None` when
    /// no live interface is attached.
    ///
    /// # Errors
    ///
    /// [`CapabilityError::NotGranted`] when the manifest does not hold the
    /// `screen` grant; the refusal is recorded.
    pub fn screen_snapshot(&self) -> Result<Option<ScreenSnapshot>, CapabilityError> {
        if !self.grants.screen {
            return Err(self.refused(
                "screen",
                "snapshot",
                CapabilityError::NotGranted(
                    "the manifest does not declare the screen capability".to_string(),
                ),
            ));
        }
        let Some(source) = self.screen_source() else {
            return Ok(None);
        };
        Ok(source.snapshot().map(bounded_snapshot))
    }

    /// `lca:host/screen.send-keys` (gh #168): queue raw terminal input into the
    /// live interface's input path.
    ///
    /// # Errors
    ///
    /// [`CapabilityError::NotGranted`] without the `screen` grant,
    /// [`CapabilityError::Invalid`] for empty or oversized data, and
    /// [`CapabilityError::Io`] when no live interface is attached or its queue
    /// refused the input; every refusal is recorded.
    pub fn screen_send_keys(&self, data: &str) -> Result<(), CapabilityError> {
        if !self.grants.screen {
            return Err(self.refused(
                "screen",
                "send-keys",
                CapabilityError::NotGranted(
                    "the manifest does not declare the screen capability".to_string(),
                ),
            ));
        }
        if data.is_empty() {
            return Err(self.refused(
                "screen",
                "send-keys",
                CapabilityError::Invalid("key data must not be empty".to_string()),
            ));
        }
        if data.len() > MAX_KEY_BYTES {
            return Err(self.refused(
                "screen",
                "send-keys",
                CapabilityError::Invalid(format!(
                    "key data is {} bytes; the bound is {MAX_KEY_BYTES}",
                    data.len()
                )),
            ));
        }
        let Some(source) = self.screen_source() else {
            return Err(self.refused(
                "screen",
                "send-keys",
                CapabilityError::Io("no live interface is attached to this host".to_string()),
            ));
        };
        source
            .send_keys(data)
            .map_err(|err| self.refused("screen", "send-keys", err))
    }
}

/// Clamp a source's snapshot to the capability boundary's bounds without
/// cutting a UTF-8 character. SGR bytes are ordinary UTF-8 here and stay intact.
fn bounded_snapshot(mut snapshot: ScreenSnapshot) -> ScreenSnapshot {
    let row_cap = usize::from(snapshot.rows).min(MAX_SCREEN_ROWS);
    snapshot.lines.truncate(row_cap);
    let mut total = 0usize;
    let mut kept = Vec::with_capacity(snapshot.lines.len());
    for line in snapshot.lines {
        let line = clamp_line(&line, MAX_SCREEN_LINE_BYTES);
        if total.saturating_add(line.len()) > MAX_SCREEN_TOTAL_BYTES {
            break;
        }
        total += line.len();
        kept.push(line);
    }
    snapshot.lines = kept;
    snapshot
}

fn clamp_line(line: &str, limit: usize) -> String {
    if line.len() <= limit {
        return line.to_string();
    }
    let mut end = limit;
    while end > 0 && !line.is_char_boundary(end) {
        end -= 1;
    }
    line[..end].to_string()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Spy {
        snapshot: Option<ScreenSnapshot>,
        sent: Mutex<Vec<String>>,
    }

    impl ScreenSource for Spy {
        fn snapshot(&self) -> Option<ScreenSnapshot> {
            self.snapshot.clone()
        }
        fn send_keys(&self, data: &str) -> Result<(), CapabilityError> {
            self.sent.lock().unwrap().push(data.to_string());
            Ok(())
        }
    }

    fn engine(screen: bool, source: Option<Arc<dyn ScreenSource>>) -> Capabilities {
        let root = lca_testkit::scratch_path(&format!("lca-screen-cap-{screen}"));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["workspace", "private", "config", "data", "tmp"] {
            let _ = std::fs::create_dir_all(root.join(dir));
        }
        let roots = lca_permissions::ScopeRoots {
            workspace: root.join("workspace"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        };
        let store = Arc::new(Mutex::new(
            lca_permissions::GrantStore::open(&root.join("grants.json")).expect("store"),
        ));
        let cap = Capabilities::new(
            "screen-test",
            super::super::CapabilityGrants {
                screen,
                ..Default::default()
            },
            roots,
            Arc::new(Mutex::new(Always)),
            store,
            root.join("workspace"),
            None,
        );
        if let Some(source) = source {
            cap.set_screen_source(source);
        }
        cap
    }

    struct Always;
    impl lca_permissions::PermissionPrompt for Always {
        fn ask(&mut self, _action: &lca_permissions::Action) -> lca_permissions::Decision {
            lca_permissions::Decision::Always
        }
        fn review_proposals(&mut self, _diff: &lca_permissions::ProposalDiff) -> bool {
            false
        }
    }

    // Verifies: gh #168 - an ungranted extension cannot read the screen or send
    // keys; both calls refuse with not-granted, record the denial, and never
    // reach the source (so no screen data or key can leak).
    #[test]
    fn an_ungranted_screen_capability_cannot_snapshot_or_send_keys() {
        let spy = Arc::new(Spy {
            snapshot: Some(ScreenSnapshot {
                cols: 80,
                rows: 1,
                lines: vec!["SECRET SCREEN".to_string()],
            }),
            sent: Mutex::new(Vec::new()),
        });
        let cap = engine(false, Some(spy.clone()));
        let snap_err = cap.screen_snapshot().expect_err("snapshot refused");
        assert!(
            matches!(snap_err, CapabilityError::NotGranted(_)),
            "{snap_err:?}"
        );
        let key_err = cap.screen_send_keys("x").expect_err("keys refused");
        assert!(
            matches!(key_err, CapabilityError::NotGranted(_)),
            "{key_err:?}"
        );
        assert_eq!(cap.denial_count(), 2);
        assert!(
            spy.sent.lock().unwrap().is_empty(),
            "no key reached the source"
        );
    }

    // Verifies: gh #168 - a granted extension with a live source reads the
    // snapshot, queues keys, reports none without a source, and the host clamps
    // oversized rows without splitting characters.
    #[test]
    fn a_granted_screen_source_answers_snapshots_and_queues_keys() {
        let spy = Arc::new(Spy {
            snapshot: Some(ScreenSnapshot {
                cols: 80,
                rows: 1,
                lines: vec!["\u{1b}[31mred\u{1b}[39m".to_string()],
            }),
            sent: Mutex::new(Vec::new()),
        });
        let cap = engine(true, Some(spy.clone()));
        let snap = cap.screen_snapshot().expect("granted").expect("a frame");
        assert_eq!(snap.lines, vec!["\u{1b}[31mred\u{1b}[39m"]);
        cap.screen_send_keys("\x03").expect("queued");
        assert_eq!(*spy.sent.lock().unwrap(), vec!["\x03".to_string()]);
        assert!(matches!(
            cap.screen_send_keys(""),
            Err(CapabilityError::Invalid(_))
        ));
        let huge = "x".repeat(MAX_KEY_BYTES + 1);
        assert!(matches!(
            cap.screen_send_keys(&huge),
            Err(CapabilityError::Invalid(_))
        ));

        let headless = engine(true, None);
        assert!(headless.screen_snapshot().expect("granted").is_none());
        assert!(matches!(
            headless.screen_send_keys("x"),
            Err(CapabilityError::Io(_))
        ));
    }

    #[test]
    fn snapshot_bounds_clamp_rows_and_lines_on_character_boundaries() {
        let long = "é".repeat(MAX_SCREEN_LINE_BYTES);
        let snapshot = ScreenSnapshot {
            cols: 200,
            rows: 60_000,
            lines: vec![long, "second".to_string()],
        };
        let bounded = bounded_snapshot(snapshot);
        assert_eq!(bounded.lines.len(), 2.min(MAX_SCREEN_ROWS));
        assert!(bounded.lines[0].is_char_boundary(bounded.lines[0].len()));
        assert!(bounded.lines[0].len() <= MAX_SCREEN_LINE_BYTES);
    }
}
