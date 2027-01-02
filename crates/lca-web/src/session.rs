//! One open session, target-independent (gh #690): the exported interface's
//! open, send and close over `lca-sdk`'s host setup and the `lca:embed`
//! reactor.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use lca_protocol::envelope::{
    EnvelopeContext, session_start_json, turn_event_json, turn_outcome_json,
};
use lca_sdk::setup::{HostSetup, HostState, OpenRecord};
use lca_sdk::{ExtensionRegistry, Session};

/// What the host names when opening a session: the plain Rust form of the
/// `lca:embed/session.options` record.
#[derive(Debug, Clone)]
pub struct Options {
    /// The working directory the session runs in.
    pub cwd: String,
    /// The data home (`config.toml`, `grants.json`, sessions).
    pub data_dir: String,
    /// The provider extension name the host loaded.
    pub provider: String,
    /// The requested model; empty lets configuration or the provider choose.
    pub model: String,
    /// Trust the workspace for this session only.
    pub trust_workspace: bool,
    /// Host names granted for this session only.
    pub allow_hosts: Vec<String>,
    /// Host-level configuration flags, the loudest config layer.
    pub config: BTreeMap<String, String>,
    /// Whether the page can run commands through the host runner.
    pub executor: bool,
}

struct Open {
    session: Session,
}

thread_local! {
    static OPEN: RefCell<Option<Rc<Open>>> = const { RefCell::new(None) };
}

/// The component's build version: `LCA_BUILD_VERSION` when set at build time,
/// else the crate version.
pub fn version() -> String {
    option_env!("LCA_BUILD_VERSION")
        .map(str::to_string)
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string())
}

#[cfg(target_arch = "wasm32")]
fn emit(envelope: &str) {
    lca_web_io::bindings::lca::embed::output::emit(envelope);
}

#[cfg(not(target_arch = "wasm32"))]
fn emit(envelope: &str) {
    let _ = envelope;
}

fn open_record(resume: Option<String>) -> OpenRecord {
    match resume {
        Some(id) => OpenRecord::Resume(id),
        None => OpenRecord::New,
    }
}

#[cfg(feature = "scripted-provider")]
fn find_provider(
    name: &str,
    data_dir: &std::path::Path,
) -> Result<Arc<dyn lca_provider::Provider>, String> {
    if name == "scripted" {
        return Ok(Arc::new(crate::scripted::ScriptedProvider::load(data_dir)?));
    }
    Err(format!("no provider named {name} is loaded"))
}

#[cfg(not(feature = "scripted-provider"))]
fn find_provider(
    name: &str,
    _data_dir: &std::path::Path,
) -> Result<Arc<dyn lca_provider::Provider>, String> {
    Err(format!("no provider named {name} is loaded"))
}

/// Open a new session or resume one by id (gh #690).
///
/// # Errors
///
/// Returns the fixed duplicate/naming errors, or the setup, prompt or session
/// store's own text.
pub fn open(options: Options, resume: Option<String>) -> Result<String, String> {
    if OPEN.with(|open| open.borrow().is_some()) {
        return Err("a session is already open".to_string());
    }
    #[cfg(target_arch = "wasm32")]
    {
        lca_web_io::install(Rc::new(lca_web_io::BindingsHost));
        let _ = lca_tools::transport::install(Arc::new(lca_web_io::http::WebTransport));
    }
    let provider_dir = PathBuf::from(&options.data_dir);
    let cwd = PathBuf::from(&options.cwd);
    let data_dir = PathBuf::from(&options.data_dir);
    let setup = HostSetup {
        cwd,
        data_dir,
        config: options.config,
        trust_workspace: options.trust_workspace,
        allow_hosts: options.allow_hosts,
        platform: "a web browser".to_string(),
    };
    let state = HostState::load(setup).map_err(|err| err.to_string())?;
    let registry = ExtensionRegistry::new();
    // Gh #687: built-ins this build cannot run are hidden before the prompt is
    // composed, or it advertises `shell`.
    let unavailable: &[&str] = if options.executor {
        &["delegate"]
    } else {
        &["shell", "delegate"]
    };
    registry.set_unavailable_builtins(unavailable);
    let provider = find_provider(&options.provider, &provider_dir)?;
    let mut session = state
        .open(open_record(resume), provider, &options.model, registry)
        .map_err(|err| err.to_string())?;
    let truncated = session.loaded_truncated();
    let ops: Arc<dyn lca_tools::ToolOps> = if options.executor {
        Arc::new(lca_tools::HostOps::with_executor(Arc::new(
            lca_web_io::exec::WebExecutor,
        )))
    } else {
        Arc::new(lca_tools::HostOps::files_only())
    };
    session = session
        .with_tool_ops(ops)
        .with_permission_prompt(|action| lca_web_io::permission::ask(&action))
        .with_event_observer(move |event| {
            let context = EnvelopeContext {
                truncated_session: truncated,
            };
            for row in turn_event_json(event, context) {
                emit(&row.to_string());
            }
        });
    let id = session.id().to_string();
    OPEN.with(|open| {
        *open.borrow_mut() = Some(Rc::new(Open { session }));
    });
    let start = session_start_json(&id);
    emit(&start.to_string());
    Ok(id)
}

/// Run one numbered turn and return `turn_outcome_json`.
///
/// # Errors
///
/// Returns `no session is open` when no session was opened.
pub fn send(turn: u32, prompt: &str) -> Result<String, String> {
    let open = OPEN
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| "no session is open".to_string())?;
    let cancel_open = open.clone();
    let guard = lca_web_io::begin_turn(turn, Rc::new(move || cancel_open.session.cancel()));
    let send_open = open.clone();
    let prompt = prompt.to_string();
    let outcome =
        lca_tools::rt::local::block_on(lca_tools::rt::local::spawn_local("turn", async move {
            send_open.session.send(&prompt).await
        }));
    drop(guard);
    Ok(turn_outcome_json(&outcome).to_string())
}

/// Close the open session; calling it twice is harmless.
pub fn close() {
    let open = OPEN.with(|slot| slot.borrow_mut().take());
    if let Some(open) = open {
        let _ = lca_tools::rt::local::block_on(open.session.close());
    }
}
