//! The generated `lca:embed` imports (gh #690): one `generate!` for the
//! `imports` world, shared by every embedding component through a `with:` map,
//! and the [`HostIo`] over it.

wit_bindgen::generate!({ path: "wit", world: "imports" });

use crate::reactor::HostIo;
use crate::types::{Event, ExecEnd, HttpHead, Op, Outcome};

use lca::embed::io as wit;

/// The [`HostIo`] over the generated `lca:embed/io` imports.
#[derive(Debug, Default, Clone, Copy)]
pub struct BindingsHost;

impl HostIo for BindingsHost {
    fn submit(&self, op: Op) -> u64 {
        let wire = match op {
            Op::HttpStart(request) => wit::Op::HttpStart(wit::HttpRequest {
                method: request.method,
                url: request.url,
                headers: request.headers,
                body: request.body,
            }),
            Op::HttpRead { body, max } => wit::Op::HttpRead((body, max)),
            Op::AskPermission(action) => wit::Op::AskPermission(action),
            Op::Exec(request) => wit::Op::Exec(wit::ExecRequest {
                command: request.command,
                cwd: request.cwd,
                env: request.env,
                timeout_ms: request.timeout_ms,
            }),
        };
        wit::submit(&wire)
    }

    fn abort(&self, id: u64) {
        wit::abort(id);
    }

    fn wait(&self, timeout_ms: Option<u32>) -> Vec<Event> {
        wit::wait(timeout_ms)
            .into_iter()
            .map(|event| match event {
                wit::Event::Completed((id, outcome)) => {
                    Event::Completed(id, convert_outcome(outcome))
                }
                wit::Event::ExecOutput((id, bytes)) => Event::ExecOutput(id, bytes),
                wit::Event::SiblingMessage((id, frame)) => Event::SiblingMessage(id, frame),
                wit::Event::SiblingExited((id, reason)) => Event::SiblingExited(id, reason),
                wit::Event::Input(text) => Event::Input(text),
                wit::Event::Resize((cols, rows)) => Event::Resize(cols, rows),
                wit::Event::Control(text) => Event::Control(text),
                wit::Event::Cancel(turn) => Event::Cancel(turn),
            })
            .collect()
    }
}

fn convert_outcome(outcome: wit::Outcome) -> Outcome {
    match outcome {
        wit::Outcome::HttpHead(head) => Outcome::HttpHead(HttpHead {
            status: head.status,
            headers: head.headers,
        }),
        wit::Outcome::HttpChunk(bytes) => Outcome::HttpChunk(bytes),
        wit::Outcome::Decided(decision) => Outcome::Decided(match decision {
            wit::Decision::Once => crate::types::Decision::Once,
            wit::Decision::Always => crate::types::Decision::Always,
            wit::Decision::Deny => crate::types::Decision::Deny,
        }),
        wit::Outcome::ExecEnded(end) => Outcome::ExecEnded(match end {
            wit::ExecEnd::Exited(code) => ExecEnd::Exited(code),
            wit::ExecEnd::TimedOut => ExecEnd::TimedOut,
            wit::ExecEnd::Cancelled => ExecEnd::Cancelled,
        }),
        wit::Outcome::Failed(message) => Outcome::Failed(message),
    }
}
