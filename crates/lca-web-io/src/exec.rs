//! The host-backed command adapter (gh #690): `HostExecutor` over the
//! reactor's `exec` operation, streaming output chunks and bounding a host
//! that never answers.

use std::future::Future;
use std::pin::Pin;
use std::task::Poll;
use std::time::Duration;

use lca_tools::rt::local;
use lca_tools::{ExecOutcome, HostExecRequest, HostExecutor};

use crate::reactor::{ExecPoll, poll_exec, submit};
use crate::types::{ExecEnd, ExecRequest, Op, Outcome};

/// The browser's command runner over `lca:embed/io.exec`.
#[derive(Debug, Default, Clone, Copy)]
pub struct WebExecutor;

struct AbortOnDrop {
    id: u64,
    armed: bool,
}

impl AbortOnDrop {
    fn new(id: u64) -> AbortOnDrop {
        AbortOnDrop { id, armed: true }
    }

    fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        if self.armed {
            crate::reactor::abort(self.id);
        }
    }
}

impl HostExecutor for WebExecutor {
    fn run<'a>(
        &'a self,
        request: HostExecRequest,
        on_output: &'a mut (dyn FnMut(&[u8]) + Send),
    ) -> Pin<Box<dyn Future<Output = std::io::Result<ExecOutcome>> + Send + 'a>> {
        Box::pin(async move {
            let timeout_ms = request
                .timeout
                .map(|timeout| u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX));
            let wire = ExecRequest {
                command: request.command,
                cwd: request.cwd.to_string_lossy().into_owned(),
                env: request.env,
                timeout_ms,
            };
            let completion = submit(Op::Exec(wire));
            let id = completion.into_id();
            let guard = AbortOnDrop::new(id);
            let mut stream = std::future::poll_fn(|cx| {
                loop {
                    match poll_exec(id, cx) {
                        Poll::Ready(ExecPoll::Output(bytes)) => on_output(&bytes),
                        Poll::Ready(ExecPoll::Done(outcome)) => return Poll::Ready(outcome),
                        Poll::Pending => return Poll::Pending,
                    }
                }
            });
            let outcome = match request.timeout {
                Some(timeout) => {
                    let limit = timeout.saturating_add(Duration::from_secs(2));
                    match local::timeout(limit, &mut stream).await {
                        Ok(outcome) => {
                            guard.disarm();
                            outcome
                        }
                        // The page never answered: stop waiting and abort below.
                        Err(_) => return Ok(ExecOutcome::Timeout),
                    }
                }
                None => {
                    let outcome = stream.await;
                    guard.disarm();
                    outcome
                }
            };
            match outcome {
                Outcome::ExecEnded(ExecEnd::Exited(code)) => Ok(ExecOutcome::Exit { code }),
                Outcome::ExecEnded(ExecEnd::TimedOut) => Ok(ExecOutcome::Timeout),
                Outcome::ExecEnded(ExecEnd::Cancelled) => Ok(ExecOutcome::Cancelled),
                Outcome::Failed(message) => Err(std::io::Error::other(message)),
                other => Err(std::io::Error::other(format!(
                    "unexpected exec outcome: {other:?}"
                ))),
            }
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::reactor::{HostIo, install};
    use crate::types::{Event, ExecEnd, Outcome};
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::path::PathBuf;
    use std::rc::Rc;

    #[derive(Default)]
    struct ScriptState {
        next: u64,
        aborted: Vec<u64>,
        queued: VecDeque<Vec<Event>>,
        submitted: Vec<Op>,
    }

    struct ScriptHost {
        state: Rc<RefCell<ScriptState>>,
    }

    impl HostIo for ScriptHost {
        fn submit(&self, op: Op) -> u64 {
            let mut state = self.state.borrow_mut();
            state.next += 1;
            state.submitted.push(op);
            state.next
        }

        fn abort(&self, id: u64) {
            self.state.borrow_mut().aborted.push(id);
        }

        fn wait(&self, _timeout_ms: Option<u32>) -> Vec<Event> {
            self.state
                .borrow_mut()
                .queued
                .pop_front()
                .unwrap_or_default()
        }
    }

    fn install_script() -> Rc<RefCell<ScriptState>> {
        let state = Rc::new(RefCell::new(ScriptState::default()));
        install(Rc::new(ScriptHost {
            state: state.clone(),
        }));
        state
    }

    fn request(timeout: Option<Duration>) -> HostExecRequest {
        HostExecRequest {
            command: "echo hi".to_string(),
            cwd: PathBuf::from("/work"),
            env: vec![("LCA_MODEL".to_string(), "m".to_string())],
            timeout,
        }
    }

    // Verifies: gh #690 - the exec adapter streams output chunks and maps the
    // exit code to `ExecOutcome::Exit`.
    #[test]
    fn exec_streams_output_and_maps_the_exit_code() {
        let state = install_script();
        state.borrow_mut().queued.push_back(vec![
            Event::ExecOutput(1, b"hello ".to_vec()),
            Event::ExecOutput(1, b"world".to_vec()),
            Event::Completed(1, Outcome::ExecEnded(ExecEnd::Exited(3))),
        ]);
        let mut output = Vec::new();
        let mut on_output = |chunk: &[u8]| output.extend_from_slice(chunk);
        let outcome =
            local::block_on(WebExecutor.run(request(None), &mut on_output)).expect("command ran");
        assert_eq!(output, b"hello world");
        assert_eq!(outcome, ExecOutcome::Exit { code: 3 });
        assert!(state.borrow().aborted.is_empty());
        assert!(matches!(
            state.borrow().submitted.last(),
            Some(Op::Exec(ExecRequest {
                timeout_ms: None,
                ..
            }))
        ));
    }

    // Verifies: gh #690 - timed-out and cancelled host endings map to their
    // `ExecOutcome` variants, and a failure is an io error.
    #[test]
    fn exec_maps_timeout_cancel_and_failure() {
        for (end, expected) in [
            (Outcome::ExecEnded(ExecEnd::TimedOut), ExecOutcome::Timeout),
            (
                Outcome::ExecEnded(ExecEnd::Cancelled),
                ExecOutcome::Cancelled,
            ),
        ] {
            let state = install_script();
            state
                .borrow_mut()
                .queued
                .push_back(vec![Event::Completed(1, end)]);
            let mut on_output = |_chunk: &[u8]| {};
            let outcome = local::block_on(
                WebExecutor.run(request(Some(Duration::from_secs(5))), &mut on_output),
            )
            .expect("command ran");
            assert_eq!(outcome, expected);
        }
        let state = install_script();
        state.borrow_mut().queued.push_back(vec![Event::Completed(
            1,
            Outcome::Failed("the page cannot run commands".to_string()),
        )]);
        let mut on_output = |_chunk: &[u8]| {};
        let error = local::block_on(WebExecutor.run(request(None), &mut on_output))
            .expect_err("failed command");
        assert!(error.to_string().contains("the page cannot run commands"));
    }
}
