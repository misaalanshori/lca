//! The host-delegated backend for the web target (gh #687, ADR-0013): real
//! files through [`NativeFiles`], and commands only through a runner the
//! embedder supplies.
//!
//! Without a runner, `exec` refuses with `ErrorKind::Unsupported` and
//! [`ToolOps::runs_commands`] is false, so `shell` is never offered. A worker
//! is a native `lca` binary reporting over two pipes, which no host runner can
//! provide: [`ToolOps::runs_workers`] is always false, so `delegate` is hidden.

use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use crate::ops::{Entry, ExecFuture, ExecOutcome, NativeFiles, Stat, Walk, push_capped};
use crate::{CancelFlag, SessionEnv, ToolOps};

/// One command a [`HostExecutor`] is asked to run.
#[derive(Debug, Clone)]
pub struct HostExecRequest {
    /// The command text the model asked to run.
    pub command: String,
    /// The workspace directory it runs in.
    pub cwd: PathBuf,
    /// The session context (`SessionEnv::pairs`), overlaid on the host's own.
    pub env: Vec<(String, String)>,
    /// The timeout in effect, when the caller set one; the host keeps this clock.
    pub timeout: Option<Duration>,
}

/// A command runner the embedder supplies (gh #687): the `lca:embed` page
/// implements this and `HostOps` relays commands to it.
pub trait HostExecutor: Send + Sync {
    /// Run one command. Output arrives in order, both streams merged. Dropping
    /// the future stops the command.
    fn run<'a>(
        &'a self,
        request: HostExecRequest,
        on_output: &'a mut (dyn FnMut(&[u8]) + Send),
    ) -> Pin<Box<dyn std::future::Future<Output = std::io::Result<ExecOutcome>> + Send + 'a>>;
}

/// The host-delegated backend: real files, and commands through an optional
/// embedder-supplied runner.
pub struct HostOps {
    files: NativeFiles,
    executor: Option<Arc<dyn HostExecutor>>,
}

impl HostOps {
    /// Files only: no command runner, so `shell` and `delegate` are not offered.
    pub fn files_only() -> HostOps {
        HostOps {
            files: NativeFiles,
            executor: None,
        }
    }

    /// Files plus commands through `executor`; `delegate` stays unavailable.
    pub fn with_executor(executor: Arc<dyn HostExecutor>) -> HostOps {
        HostOps {
            files: NativeFiles,
            executor: Some(executor),
        }
    }
}

impl ToolOps for HostOps {
    fn read(&self, path: &Path) -> std::io::Result<Vec<u8>> {
        self.files.read(path)
    }

    fn write(&self, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        self.files.write(path, bytes)
    }

    fn stat(&self, path: &Path) -> std::io::Result<Stat> {
        self.files.stat(path)
    }

    fn list(&self, dir: &Path) -> std::io::Result<Vec<Entry>> {
        self.files.list(dir)
    }

    fn walk(&self, root: &Path, keep_going: &mut dyn FnMut() -> bool) -> std::io::Result<Walk> {
        self.files.walk(root, keep_going)
    }

    fn exec<'a>(
        &'a self,
        command: &'a str,
        cwd: &'a Path,
        timeout: Option<Duration>,
        on_output: &'a mut (dyn FnMut(&[u8]) + Send),
        cancel: CancelFlag,
        env: Option<&'a SessionEnv>,
    ) -> ExecFuture<'a> {
        let executor = self.executor.clone();
        let request = HostExecRequest {
            command: command.to_string(),
            cwd: crate::process::without_verbatim(cwd),
            env: env.map(SessionEnv::pairs).unwrap_or_default(),
            timeout,
        };
        Box::pin(async move {
            let Some(executor) = executor else {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Unsupported,
                    crate::platform::unsupported_text("shell"),
                ));
            };
            let mut collected = Vec::new();
            let outcome = {
                let mut on_chunk = |chunk: &[u8]| {
                    on_output(chunk);
                    push_capped(&mut collected, chunk);
                };
                let run = executor.run(request, &mut on_chunk);
                tokio::select! {
                    biased;
                    () = cancel.wait_cancelled() => ExecOutcome::Cancelled,
                    result = run => result?,
                }
            };
            Ok((outcome, collected))
        })
    }

    fn runs_commands(&self) -> bool {
        self.executor.is_some()
    }

    fn runs_workers(&self) -> bool {
        false
    }
}

/// The backend this build uses by default: [`crate::NativeOps::default`] natively,
/// [`HostOps::files_only`] on a target with no operating system.
pub fn default_ops() -> Arc<dyn ToolOps> {
    #[cfg(any(unix, windows))]
    {
        Arc::new(crate::NativeOps::default())
    }
    #[cfg(not(any(unix, windows)))]
    {
        Arc::new(HostOps::files_only())
    }
}
