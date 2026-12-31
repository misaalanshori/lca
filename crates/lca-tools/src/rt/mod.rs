//! One place that knows how to wait (gh #688).
//!
//! Natively this module re-exports Tokio: one multi-threaded runtime drives
//! the process. On `wasm32-wasip2` there is no blocking pool and no second
//! thread, so it re-exports the single-thread executor in [`local`], which is
//! compiled and unit-tested on every target through [`local`] directly.
//!
//! The rest of the workspace calls [`block_on`], [`blocking`], [`sleep`],
//! [`timeout`], [`checkpoint`] and [`fs`] instead of naming Tokio's runtime
//! pieces, so a target concerns lives here once. Native behaviour is
//! unchanged.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

/// The longest a single wait may last before the loop looks at state that
/// changed without waking the executor (gh #688).
pub const MAX_IDLE: Duration = Duration::from_millis(50);

/// The time limit passed before a [`timeout`] completed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Elapsed;

impl std::fmt::Display for Elapsed {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("the time limit passed")
    }
}

impl std::error::Error for Elapsed {}

/// The background work panicked before producing a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkPanicked;

impl std::fmt::Display for WorkPanicked {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("the background work panicked")
    }
}

impl std::error::Error for WorkPanicked {}

/// How the single-thread executor waits for events between polls (gh #690
/// installs a real reactor; the default sleeps).
pub trait IdleWait {
    /// Wait until an event arrives or `max` passes. Zero polls once.
    fn idle(&self, max: Duration);

    /// Whether anything besides a timer can end the wait.
    fn has_sources(&self) -> bool {
        true
    }
}

/// A future returned by [`blocking`]: its output is the work's value or
/// [`WorkPanicked`].
pub struct Blocking<T> {
    inner: BlockingInner<T>,
}

enum BlockingInner<T> {
    #[cfg(not(target_arch = "wasm32"))]
    Native(tokio::task::JoinHandle<T>),
    Local(Option<Box<dyn FnOnce() -> T + Send>>),
}

impl<T> Unpin for Blocking<T> {}

impl<T> Future for Blocking<T> {
    type Output = Result<T, WorkPanicked>;

    fn poll(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        match &mut this.inner {
            #[cfg(not(target_arch = "wasm32"))]
            BlockingInner::Native(handle) => match Pin::new(handle).poll(_cx) {
                Poll::Ready(Ok(value)) => Poll::Ready(Ok(value)),
                Poll::Ready(Err(_)) => Poll::Ready(Err(WorkPanicked)),
                Poll::Pending => Poll::Pending,
            },
            BlockingInner::Local(work) => match work.take() {
                Some(work) => Poll::Ready(Ok(work())),
                None => Poll::Ready(Err(WorkPanicked)),
            },
        }
    }
}

pub mod fs;
pub mod local;

#[cfg(not(target_arch = "wasm32"))]
mod native;

#[cfg(not(target_arch = "wasm32"))]
pub use native::{block_on, blocking, checkpoint, sleep, timeout};

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use native::shared_runtime;

#[cfg(target_arch = "wasm32")]
pub use local::{
    LocalTask, block_on, blocking, checkpoint, install_idle, sleep, spawn_local, timeout,
};
