//! The wasm-only export glue for `lca:embed/session` (gh #690): map the WIT
//! records into [`crate::session`]'s plain ones and call it.

use crate::bindings::exports::lca::embed::session::{Guest, Options};
use crate::session;

/// The exported component implementation.
pub struct Component;

impl Guest for Component {
    fn version() -> String {
        session::version()
    }

    fn open(options: Options, resume: Option<String>) -> Result<String, String> {
        session::open(
            session::Options {
                cwd: options.cwd,
                data_dir: options.data_dir,
                provider: options.provider,
                model: options.model,
                trust_workspace: options.trust_workspace,
                allow_hosts: options.allow_hosts,
                config: options.config.into_iter().collect(),
                executor: options.executor,
            },
            resume,
        )
    }

    fn send(turn: u32, prompt: String) -> Result<String, String> {
        session::send(turn, &prompt)
    }

    fn close() {
        session::close();
    }
}

crate::bindings::export!(Component with_types_in crate::bindings);
