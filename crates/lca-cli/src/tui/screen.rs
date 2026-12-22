//! The CLI host's screen/keys source (gh #168): the bridge between the
//! `lca:host/screen` import and the interface loop.
//!
//! The screen side is a last-painted-frame cell: the loop publishes each frame
//! through a `UiHooks` publisher, and a guest's `snapshot()` reads the latest
//! frame without touching the loop. The key side is a bounded FIFO mailbox:
//! `send-keys` validates and queues, returning immediately; the loop drains
//! the queue through a `UiHooks` injector and feeds each string into the same
//! input ladder a terminal keypress takes. Never call the loop from the host
//! import thread - both directions are shared cells, like session-control.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use lca_protocol::CapabilityError;
use lca_tools::{ScreenSnapshot, ScreenSource};
use lca_ui::ScreenFrame;

/// How many key events may wait for the loop before `send-keys` refuses.
pub(super) const MAX_PENDING_KEYS: usize = 64;
/// The most bytes one waiting batch may hold.
pub(super) const MAX_PENDING_KEY_BYTES: usize = 64 * 1024;

#[derive(Default)]
struct KeyQueue {
    keys: VecDeque<String>,
    bytes: usize,
}

/// The shared cell between the capability source and the interface loop.
#[derive(Default)]
pub(super) struct ScreenBridge {
    frame: Mutex<Option<ScreenSnapshot>>,
    queue: Mutex<KeyQueue>,
}

impl ScreenBridge {
    /// Publish the frame the loop just painted.
    pub(super) fn publish(&self, frame: ScreenFrame) {
        *self
            .frame
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(ScreenSnapshot {
            cols: frame.cols,
            rows: frame.rows,
            lines: frame.lines,
        });
    }

    /// The latest painted frame, if the loop has painted one.
    pub(super) fn snapshot(&self) -> Option<ScreenSnapshot> {
        self.frame
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    /// Queue one raw key string. Fire-and-forget for the caller: the loop
    /// drains it on its next iteration.
    pub(super) fn push(&self, data: String) -> Result<(), CapabilityError> {
        if data.is_empty() {
            return Err(CapabilityError::Invalid(
                "key data must not be empty".to_string(),
            ));
        }
        let mut queue = self
            .queue
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if queue.keys.len() >= MAX_PENDING_KEYS
            || queue.bytes.saturating_add(data.len()) > MAX_PENDING_KEY_BYTES
        {
            return Err(CapabilityError::Io(
                "the interface's key queue is full; try again".to_string(),
            ));
        }
        queue.bytes += data.len();
        queue.keys.push_back(data);
        Ok(())
    }

    /// Take every queued key, in arrival order, for this loop iteration.
    pub(super) fn drain(&self) -> Vec<String> {
        let mut queue = self
            .queue
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        queue.bytes = 0;
        queue.keys.drain(..).collect()
    }
}

/// The `ScreenSource` the CLI installs on every loaded handle.
pub(super) struct CliScreenSource {
    bridge: Arc<ScreenBridge>,
}

impl CliScreenSource {
    pub(super) fn new(bridge: Arc<ScreenBridge>) -> Self {
        CliScreenSource { bridge }
    }
}

impl ScreenSource for CliScreenSource {
    fn snapshot(&self) -> Option<ScreenSnapshot> {
        self.bridge.snapshot()
    }

    fn send_keys(&self, data: &str) -> Result<(), CapabilityError> {
        self.bridge.push(data.to_string())
    }
}

impl super::Ui {
    /// The `UiHooks` publisher that stores each painted frame (gh #168).
    pub(super) fn screen_publisher(self: &Arc<Self>) -> lca_ui::ScreenPublisher {
        let bridge = self.screen.clone();
        Arc::new(move |frame: ScreenFrame| bridge.publish(frame))
    }

    /// The `UiHooks` injector that drains queued raw keys for the input path.
    pub(super) fn key_injector(self: &Arc<Self>) -> lca_ui::KeyInjector {
        let bridge = self.screen.clone();
        Arc::new(move || bridge.drain())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use std::time::{Duration, Instant};

    fn frame() -> ScreenFrame {
        ScreenFrame {
            cols: 80,
            rows: 2,
            lines: vec!["\u{1b}[31mone\u{1b}[39m".to_string(), "two".to_string()],
        }
    }

    // Verifies: gh #168 - a key posted through the host seam reaches the CLI
    // input queue in order without blocking on the interface loop; the screen
    // snapshot is the frame the loop last published.
    #[test]
    fn a_key_post_reaches_the_host_input_path_and_is_queued_not_blocking() {
        let bridge = Arc::new(ScreenBridge::default());
        let source = CliScreenSource::new(bridge.clone());
        assert!(source.snapshot().is_none(), "no frame painted yet");
        bridge.publish(frame());
        assert_eq!(
            source.snapshot().expect("frame published"),
            ScreenSnapshot {
                cols: 80,
                rows: 2,
                lines: frame().lines,
            }
        );

        let started = Instant::now();
        source.send_keys("x").expect("queued");
        source.send_keys("\x03").expect("queued");
        assert!(
            started.elapsed() < Duration::from_millis(100),
            "send-keys queues rather than waiting on the UI loop"
        );
        assert_eq!(bridge.drain(), vec!["x".to_string(), "\x03".to_string()]);
        assert!(bridge.drain().is_empty(), "the queue drains once");
    }

    // Verifies: gh #168 - an empty or over-limit key is refused by name, and a
    // full queue refuses rather than growing without bound.
    #[test]
    fn the_key_queue_validates_and_is_bounded() {
        let bridge = ScreenBridge::default();
        assert!(matches!(
            bridge.push(String::new()),
            Err(CapabilityError::Invalid(_))
        ));
        for _ in 0..MAX_PENDING_KEYS {
            bridge.push("x".to_string()).expect("within cap");
        }
        assert!(matches!(
            bridge.push("x".to_string()),
            Err(CapabilityError::Io(_))
        ));
        assert_eq!(bridge.drain().len(), MAX_PENDING_KEYS);
    }
}
