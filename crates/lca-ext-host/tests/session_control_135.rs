//! Gh #135 slice 1: the capability-gated `lca:host/session-control` interface.
//!
//! The fixture is `extensions/session-control-probe/fixtures/component.wasm`,
//! a wasm32-wasip2 component declaring `worlds = ["command", "session-control"]`
//! whose command calls every session-control function and reports what came
//! back. The rows cover the link-time gate, the granted happy path through a
//! host source, the no-source error path, and the narrowness of the gate.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::any::Any;
use std::sync::{Arc, Mutex};

use lca_ext_abi::ExtensionDispatch as _;
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment, LoadError};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_protocol::{CapabilityError, CommandEffect};
use lca_tools::{SessionControlSource, SessionInfo, SharedSessionControl};

const MANIFEST: &str = include_str!("../../../extensions/session-control-probe/extension.toml");
const FIXTURE: &[u8] =
    include_bytes!("../../../extensions/session-control-probe/fixtures/component.wasm");
const CLI_PROBE_MANIFEST: &str = include_str!("../../../extensions/cli-probe/extension.toml");
const CLI_PROBE_FIXTURE: &[u8] =
    include_bytes!("../../../extensions/cli-probe/fixtures/component.wasm");

/// The same manifest with the `[capabilities.session-control]` grant removed.
fn manifest_without_session_control() -> String {
    let mut out = String::new();
    for line in MANIFEST.lines() {
        if line
            .trim_start()
            .starts_with("[capabilities.session-control]")
        {
            break;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// A command-world-only manifest: it declares no `session-control` world and
/// no grant, so the narrow link gate does not fire; a call at runtime is a
/// recorded capability denial instead.
fn command_only_manifest() -> String {
    "name = \"session-control-probe\"\nversion = \"0.1.0\"\nabi = \"0.7\"\n\
     worlds = [\"command\"]\n\
     description = \"Session-control probe with only the command world declared.\"\n\
     license = \"Apache-2.0\"\n"
        .to_string()
}

struct AllowPrompt;

impl PermissionPrompt for AllowPrompt {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

fn env(tag: &str) -> Arc<HostEnvironment> {
    let root = lca_testkit::scratch_path(&format!("lca-session-control-{tag}"));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["workspace", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).expect("mkdir");
    }
    Arc::new(HostEnvironment {
        roots: ScopeRoots {
            workspace: root.join("workspace"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        prompt: Arc::new(Mutex::new(AllowPrompt)),
        grant_store: Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("grant store"),
        )),
        project: root.join("workspace"),
        proposals: None,
        dialogs: lca_permissions::SharedDialogs::default(),
    })
}

fn limits() -> ExtensionLimits {
    ExtensionLimits {
        memory_bytes: 64 * 1024 * 1024,
        fuel_per_call: 25_000_000,
        log_limit_bytes: 4096,
        cancel_grace: std::time::Duration::ZERO,
        on_crash: lca_ext_host::OnCrash::Disable,
        exclusive: false,
    }
}

#[derive(Default)]
struct MockState {
    info: SessionInfo,
    submitted: Vec<String>,
    switched: Vec<String>,
    aborted: usize,
}

struct MockSource(Arc<Mutex<MockState>>);

impl SessionControlSource for MockSource {
    fn submit_prompt(&self, text: &str) -> Result<(), CapabilityError> {
        let mut state = self.0.lock().unwrap();
        if text.trim().is_empty() {
            return Err(CapabilityError::Invalid(
                "cannot submit an empty prompt".to_string(),
            ));
        }
        state.submitted.push(text.to_string());
        Ok(())
    }

    fn abort_turn(&self) -> Result<(), CapabilityError> {
        let mut state = self.0.lock().unwrap();
        if !state.info.turn_running {
            return Err(CapabilityError::Invalid("no turn is running".to_string()));
        }
        state.aborted += 1;
        Ok(())
    }

    fn session_info(&self) -> SessionInfo {
        self.0.lock().unwrap().info.clone()
    }

    fn switch_session(&self, id: &str) -> Result<(), CapabilityError> {
        let mut state = self.0.lock().unwrap();
        if state.info.turn_running {
            return Err(CapabilityError::Invalid(
                "a turn is running; finish or cancel it before switching".to_string(),
            ));
        }
        if id == "missing" {
            return Err(CapabilityError::Invalid(format!(
                "unknown session `{id}`: session is missing"
            )));
        }
        state.switched.push(id.to_string());
        Ok(())
    }
}

fn install_mock(handle: &lca_ext_host::WasmExtension, state: Arc<Mutex<MockState>>) {
    let carrier: Arc<dyn Any + Send + Sync> =
        Arc::new(SharedSessionControl(Arc::new(MockSource(state))));
    handle.set_session_control_source(&carrier);
}

fn widget_text(plan: Vec<CommandEffect>) -> String {
    plan.into_iter()
        .map(|effect| match effect {
            CommandEffect::ShowWidget(text) => text,
            other => panic!("expected a ShowWidget effect, got {other:?}"),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

// Verifies: gh #135 - a manifest declaring the `session-control` world without
// `[capabilities.session-control]` is refused at link time by name, before any
// store or instantiation, and the message names the grant that fixes it.
#[test]
fn a_session_control_world_without_the_capability_is_refused_at_link_time_by_name() {
    let mut host = ExtHost::new(limits(), env("no-capability"));
    let manifest = manifest_without_session_control();
    assert!(
        !manifest.contains("[capabilities.session-control]"),
        "the fixture manifest controls this row: {manifest}"
    );
    let err = host
        .load(FIXTURE, &manifest)
        .err()
        .expect("a session-control world needs the session-control capability");
    assert!(
        matches!(err, LoadError::Link(_)),
        "the refusal is a link failure, not a runtime denial: {err:?}"
    );
    let text = err.to_string();
    assert!(
        text.contains("`session-control`"),
        "the refusal names the capability: {text}"
    );
    assert!(
        text.contains("[capabilities.session-control]"),
        "and names the grant that fixes it: {text}"
    );
}

// Verifies: gh #135 - a granted extension links and its command can read the
// live session record through the host source and submit a prompt; the source
// receives the exact call.
#[test]
fn a_granted_extension_gets_session_info_and_submits_a_prompt() {
    let mut host = ExtHost::new(limits(), env("happy-path"));
    let handle = host
        .load(FIXTURE, MANIFEST)
        .expect("the granted probe loads");
    let state = Arc::new(Mutex::new(MockState {
        info: SessionInfo {
            session_id: Some("s1".to_string()),
            provider: Some("openai-compatible".to_string()),
            model: Some("gpt-test".to_string()),
            context_used: Some(42),
            context_limit: Some(128_000),
            turn_running: false,
        },
        ..MockState::default()
    }));
    install_mock(&handle, state.clone());

    let info = widget_text(
        handle
            .invoke_command("probe", "info")
            .expect("the command world answers"),
    );
    assert_eq!(
        info,
        "session-info: session-id=s1 provider=openai-compatible model=gpt-test \
         context-used=42 context-limit=128000 turn-running=false"
    );

    let submitted = widget_text(
        handle
            .invoke_command("probe", "submit hello from the probe")
            .expect("the command world answers"),
    );
    assert_eq!(submitted, "submit-prompt: ok");
    assert_eq!(
        state.lock().unwrap().submitted,
        vec!["hello from the probe".to_string()],
        "the prompt reached the host source unchanged"
    );
}

// Verifies: gh #135 - a granted extension aborts a running turn and switches
// sessions through the source, and a refused switch names the reason.
#[test]
fn a_granted_extension_switches_session_and_aborts_a_turn() {
    let mut host = ExtHost::new(limits(), env("switch-abort"));
    let handle = host
        .load(FIXTURE, MANIFEST)
        .expect("the granted probe loads");
    let state = Arc::new(Mutex::new(MockState {
        info: SessionInfo {
            session_id: Some("s1".to_string()),
            turn_running: true,
            ..SessionInfo::default()
        },
        ..MockState::default()
    }));
    install_mock(&handle, state.clone());

    let aborted = widget_text(
        handle
            .invoke_command("probe", "abort")
            .expect("the command world answers"),
    );
    assert_eq!(aborted, "abort-turn: ok");
    assert_eq!(state.lock().unwrap().aborted, 1, "the turn was aborted");

    // Switching is refused while the turn runs, naming the state.
    let refused = widget_text(
        handle
            .invoke_command("probe", "switch s2")
            .expect("the command world answers"),
    );
    assert!(
        refused.starts_with("switch-session: invalid: a turn is running"),
        "a switch during a turn is refused by name: {refused}"
    );

    state.lock().unwrap().info.turn_running = false;
    let switched = widget_text(
        handle
            .invoke_command("probe", "switch s2")
            .expect("the command world answers"),
    );
    assert_eq!(switched, "switch-session: ok");
    assert_eq!(
        state.lock().unwrap().switched,
        vec!["s2".to_string()],
        "the switch reached the host source with the new session id"
    );

    let unknown = widget_text(
        handle
            .invoke_command("probe", "switch missing")
            .expect("the command world answers"),
    );
    assert!(
        unknown.contains("switch-session: invalid:") && unknown.contains("missing"),
        "an unknown session id is refused by name: {unknown}"
    );
}

// Verifies: gh #135 - a host with no session source answers a named error on
// the actions (never a trap) and an honest empty record for session info.
#[test]
fn a_session_control_call_with_no_session_is_an_error_by_name() {
    let mut host = ExtHost::new(limits(), env("no-session"));
    let handle = host
        .load(FIXTURE, MANIFEST)
        .expect("the granted probe loads");
    let plan = handle
        .invoke_command("probe", "all hello s2")
        .expect("the command world answers");
    let text = widget_text(plan);
    assert!(
        text.contains("session-info: session-id=none provider=none model=none"),
        "no session answers none fields: {text}"
    );
    assert!(
        text.contains("turn-running=false"),
        "and says no turn is running: {text}"
    );
    assert!(
        text.contains("submit-prompt: io: no active session is attached to this host"),
        "submit is a named io error: {text}"
    );
    assert!(
        text.contains("abort-turn: io: no active session is attached to this host"),
        "abort is a named io error: {text}"
    );
    assert!(
        text.contains("switch-session: io: no active session is attached to this host"),
        "switch is a named io error: {text}"
    );
}

// Verifies: gh #135 - the link gate is narrow: an existing command-world
// extension with no session-control world or grant still links, and a command
// guest that calls the ungranted import at runtime gets a recorded refusal.
#[test]
fn a_command_world_extension_without_the_grant_still_links() {
    let mut host = ExtHost::new(limits(), env("command-only"));
    let cli_probe = host
        .load(CLI_PROBE_FIXTURE, CLI_PROBE_MANIFEST)
        .expect("a command-world extension with no session-control grant still links");
    let notice = widget_text(
        cli_probe
            .invoke_command("probe", "")
            .expect("the command world still answers"),
    );
    assert_eq!(notice, "cli-probe command world (interactive route)");

    let mut host = ExtHost::new(limits(), env("runtime-denial"));
    let handle = host
        .load(FIXTURE, &command_only_manifest())
        .expect("declaring only the command world keeps the narrow gate open");
    let text = widget_text(
        handle
            .invoke_command("probe", "submit never")
            .expect("the command world answers with the refusal, not a trap"),
    );
    assert!(
        text.contains("submit-prompt: not-granted:") && text.contains("session-control"),
        "the runtime refusal names the missing grant: {text}"
    );
    assert!(
        handle
            .denials()
            .iter()
            .any(|denial| denial.capability == "session-control"),
        "and the refusal was recorded like every other capability denial"
    );
}
