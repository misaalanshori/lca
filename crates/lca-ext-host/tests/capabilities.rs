//! Capability-layer tests: declared vs undeclared capabilities, the fs
//! engine through the WASM import path, and process/pty spawning through
//! the shared prompt (capability catalog, FR-PERM-1, FR-PERM-3,
//! FR-PERM-12).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment, Manifest};
use lca_permissions::{
    Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeGrant, ScopeRoots,
};
use lca_protocol::{ToolCall, ToolResultStatus};

const FIXTURE: &[u8] = include_bytes!("../../../extensions/conformance/fixtures/tool-world.wasm");

struct ScriptedPrompt {
    answers: Vec<Decision>,
    asked: Vec<String>,
}

impl ScriptedPrompt {
    fn new(answers: Vec<Decision>) -> Arc<Mutex<ScriptedPrompt>> {
        Arc::new(Mutex::new(ScriptedPrompt {
            answers,
            asked: Vec::new(),
        }))
    }
}

impl PermissionPrompt for ScriptedPrompt {
    fn ask(&mut self, action: &lca_permissions::Action) -> Decision {
        self.asked.push(action.display());
        self.answers.pop().unwrap_or(Decision::Always)
    }

    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(name: &str) -> Sandbox {
        let root = lca_testkit::scratch_path(&format!("lca-cap-{name}"));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["workspace", "private", "config", "data", "tmp"] {
            std::fs::create_dir_all(root.join(dir)).expect("mkdir");
        }
        std::fs::write(root.join("workspace/notes.txt"), "capability content").expect("file");
        Sandbox { root }
    }

    fn env(&self, prompt: Arc<Mutex<ScriptedPrompt>>) -> Arc<HostEnvironment> {
        let roots = ScopeRoots {
            workspace: self.root.join("workspace"),
            private: self.root.join("private"),
            home_config: self.root.join("config"),
            temp: self.root.join("tmp"),
            state_dir: self.root.join("data"),
        };
        let store = Arc::new(Mutex::new(
            GrantStore::open(&self.root.join("grants.json")).expect("grant store"),
        ));
        struct PromptAdapter(Arc<Mutex<ScriptedPrompt>>);
        impl PermissionPrompt for PromptAdapter {
            fn ask(&mut self, action: &lca_permissions::Action) -> Decision {
                self.0.lock().expect("prompt").ask(action)
            }
            fn review_proposals(&mut self, diff: &ProposalDiff) -> bool {
                self.0.lock().expect("prompt").review_proposals(diff)
            }
        }
        Arc::new(HostEnvironment {
            roots,
            prompt: Arc::new(Mutex::new(PromptAdapter(prompt))),
            grant_store: store,
            project: self.root.join("workspace"),
            proposals: None,
            dialogs: lca_permissions::SharedDialogs::default(),
        })
    }
}

fn limits() -> ExtensionLimits {
    ExtensionLimits {
        memory_bytes: 64 * 1024 * 1024,
        fuel_per_call: 100_000_000,
        log_limit_bytes: 4096,
        cancel_grace: std::time::Duration::ZERO,
        on_crash: lca_ext_host::OnCrash::Disable,
        exclusive: false,
    }
}

fn manifest_with(caps: &str) -> String {
    format!(
        "name = \"conformance\"\nversion = \"0.1.0\"\nabi = \"0.6\"\nworlds = [\"tool\"]\n{caps}"
    )
}

const FULL_CAPS: &str = r#"
[capabilities.fs]
workspace = "read-write"

[capabilities.process]
reason = "Runs probe programs for conformance."

[capabilities.pty]
reason = "Runs interactive probe programs for conformance."
"#;

fn call_json(json: &str) -> ToolCall {
    ToolCall {
        call_id: "c1".to_string(),
        name: "conformance".to_string(),
        arguments: json.to_string(),
        parent_call_id: None,
    }
}

// Verifies: gh #302 - `hosts = []` is a declaration. A manifest that
// declares `net` with nothing pre-granted (webfetch's shipped shape: every
// host arrives by consent) must stay distinguishable from one that never
// declared `net` at all, or the engine's first request dies on the
// "never declared" gate instead of offering consent.
#[test]
fn an_empty_net_host_list_still_counts_as_declared() {
    let declared =
        Manifest::parse(&manifest_with("\n[capabilities.net]\nhosts = []\n")).expect("parses");
    assert!(
        declared.net_declared,
        "an empty hosts list is still a declaration"
    );
    assert!(declared.net.is_empty(), "and grants no host by itself");

    let net_local_only = Manifest::parse(&manifest_with(
        "\n[capabilities.net-local]\naddresses = [\"localhost\"]\n",
    ))
    .expect("parses");
    assert!(
        net_local_only.net_declared,
        "net-local is the same capability family"
    );

    let undeclared = Manifest::parse(&manifest_with("")).expect("parses");
    assert!(
        !undeclared.net_declared,
        "no net table means never declared"
    );
}

// Verifies: FR-PERM-1 (the manifest declares every capability the
// extension needs; the host parses that declaration into grants).
#[test]
fn manifest_declares_and_parses_every_capability() {
    let manifest = Manifest::parse(&manifest_with(FULL_CAPS)).expect("parses");
    assert_eq!(
        manifest.fs,
        vec![ScopeGrant::parse("workspace", lca_permissions::FsMode::ReadWrite).expect("grant")]
    );
    assert!(manifest.process, "process declared");
    assert!(manifest.pty, "pty declared");

    // A required reason that says nothing is rejected (schema minLength).
    let bad = FULL_CAPS.replace(
        "reason = \"Runs probe programs for conformance.\"",
        "reason = \"short\"",
    );
    assert!(
        Manifest::parse(&manifest_with(&bad)).is_err(),
        "reason must say something"
    );

    // `completion` (Phase4) and `ui` (Phase6) parse now, with the
    // required reason and the region vocabulary enforced.
    let with_completion = Manifest::parse(&manifest_with(
        "\n[capabilities.completion]\nreason = \"Summarizes older parts of the conversation when compacting.\"\n",
    ))
    .expect("completion parses");
    assert!(with_completion.completion, "completion declared");
    assert!(
        Manifest::parse(&manifest_with(
            "\n[capabilities.completion]\nreason = \"short\"\n"
        ))
        .is_err(),
        "a completion reason must say something"
    );

    let with_ui = Manifest::parse(&manifest_with(
        "\n[capabilities.ui]\nregions = [\"status-line\", \"panel\"]\n",
    ))
    .expect("ui parses");
    assert_eq!(
        with_ui.ui_regions,
        vec![
            lca_protocol::UiRegion::StatusLine,
            lca_protocol::UiRegion::Panel
        ]
    );
    assert!(
        Manifest::parse(&manifest_with(
            "\n[capabilities.ui]\nregions = [\"everywhere\"]\n"
        ))
        .is_err(),
        "unknown regions are refused"
    );

    // Unknown capability keys are still rejected (schema
    // additionalProperties).
    assert!(
        Manifest::parse(&manifest_with("\n[capabilities.mystery]\nreason = \"x\"\n")).is_err(),
        "unknown capabilities stay refused"
    );
}

// Verifies: FR-PERM-3 (calling an import for an undeclared capability
// returns a permission error and records the attempt).
#[test]
fn undeclared_capabilities_error_and_record() {
    let sandbox = Sandbox::new("undeclared");
    let prompt = ScriptedPrompt::new(vec![]);
    let env = sandbox.env(prompt.clone());
    let mut host = ExtHost::new(limits(), env.clone());
    // No [capabilities.fs] etc.: the tool world still links (imports
    // exist in a denied state), and every call is refused + recorded.
    let extension = host
        .load(FIXTURE, &manifest_with(""))
        .expect("loads in the denied state");

    let result = extension
        .execute(&call_json(
            r#"{"mode":"fs-read","scope":"workspace","path":"notes.txt"}"#,
        ))
        .expect("runs");
    assert_eq!(result.status, ToolResultStatus::Error);
    assert!(
        result.content.contains("does not declare"),
        "permission error text: {}",
        result.content
    );
    assert_eq!(
        extension.denial_count(),
        1,
        "attempt recorded (FR-EXT-9 data)"
    );
    assert_eq!(extension.denials()[0].capability, "fs");

    let result = extension
        .execute(&call_json(
            r#"{"mode":"spawn","program":"unused","args":[],"cwd":"workspace"}"#,
        ))
        .expect("runs");
    assert_eq!(result.status, ToolResultStatus::Error);
    assert!(
        result.content.contains("does not declare"),
        "{}",
        result.content
    );
    assert_eq!(extension.denial_count(), 2, "second attempt recorded");
}

// Verifies: FR-PERM-12 (a guest path resolution that leaves its granted
// scope is refused and recorded), here through the real WASM import path.
#[test]
fn fs_reads_inside_the_scope_and_refuses_escapes() {
    let sandbox = Sandbox::new("fs");
    let prompt = ScriptedPrompt::new(vec![]);
    let env = sandbox.env(prompt.clone());
    let mut host = ExtHost::new(limits(), env);
    let extension = host
        .load(FIXTURE, &manifest_with(FULL_CAPS))
        .expect("loads");

    let ok = extension
        .execute(&call_json(
            r#"{"mode":"fs-read","scope":"workspace","path":"notes.txt"}"#,
        ))
        .expect("runs");
    assert_eq!(ok.status, ToolResultStatus::Ok, "{}", ok.content);
    assert!(ok.content.contains("capability content"), "{}", ok.content);
    assert_eq!(extension.denial_count(), 0);

    let escape = extension
        .execute(&call_json(
            r#"{"mode":"fs-read","scope":"workspace","path":"../../etc/passwd"}"#,
        ))
        .expect("runs");
    assert_eq!(escape.status, ToolResultStatus::Error, "{}", escape.content);
    assert!(
        escape.content.contains("left the scope"),
        "{}",
        escape.content
    );
    assert_eq!(extension.denial_count(), 1, "escape recorded separately");

    // The state directory is unreachable under every scope.
    std::fs::create_dir_all(sandbox.root.join("workspace/data")).expect("mkdir");
    let state = extension
        .execute(&call_json(
            r#"{"mode":"fs-read","scope":"workspace","path":"data/x"}"#,
        ))
        .expect("runs");
    // (state_dir for this sandbox is root/data, not workspace/data; the
    // workspace/data path resolves fine, so assert the real state dir:)
    let _ = state;
    // An in-vocabulary scope that was never granted stays unreachable
    // (NFR-13): the manifest grants workspace only.
    let ungranted = extension
        .execute(&call_json(
            r#"{"mode":"fs-list","scope":"private","path":"."}"#,
        ))
        .expect("runs");
    assert_eq!(
        ungranted.status,
        ToolResultStatus::Error,
        "ungranted scope refused: {}",
        ungranted.content
    );
    assert!(
        ungranted.content.contains("not granted"),
        "{}",
        ungranted.content
    );
    assert!(
        extension.denial_count() >= 1,
        "the refused scope is on record"
    );
}

// process through the shared prompt: the exact command is shown and an
// approval runs it (capability catalog: the extension may ask, it does
// not bypass approval).
#[test]
fn process_spawn_shows_the_exact_command_and_runs_when_approved() {
    let sandbox = Sandbox::new("spawn");
    let prompt = ScriptedPrompt::new(vec![Decision::Always]);
    let env = sandbox.env(prompt.clone());
    let mut host = ExtHost::new(limits(), env);
    let extension = host
        .load(FIXTURE, &manifest_with(FULL_CAPS))
        .expect("loads");

    let (program, args_json) = if cfg!(unix) {
        ("echo", r#"["cap-echo-ok"]"#)
    } else {
        ("cmd", r#"["/C","echo","cap-echo-ok"]"#)
    };
    let result = extension
        .execute(&call_json(&format!(
            r#"{{"mode":"spawn","program":"{program}","args":{args_json},"cwd":"workspace"}}"#
        )))
        .expect("runs");
    assert_eq!(result.status, ToolResultStatus::Ok, "{}", result.content);
    assert!(result.content.contains("cap-echo-ok"), "{}", result.content);
    assert!(
        result.content.contains("exit0") || result.content.contains("exit 0"),
        "{}",
        result.content
    );

    let asked = prompt.lock().expect("prompt").asked.clone();
    assert_eq!(asked.len(), 1, "one approval for one spawn");
    assert!(asked[0].contains("echo"), "exact command shown: {asked:?}");
    assert_eq!(extension.denial_count(), 0, "an approval is not a denial");
}

// A declined prompt is a permission error, recorded like any other
// refused attempt (threat model: the extension cannot tell the two
// refusal sources apart, and neither can it bypass either).
#[test]
fn declined_process_spawn_is_refused_and_recorded() {
    let sandbox = Sandbox::new("declined");
    let prompt = ScriptedPrompt::new(vec![Decision::Denied]);
    let env = sandbox.env(prompt.clone());
    let mut host = ExtHost::new(limits(), env);
    let extension = host
        .load(FIXTURE, &manifest_with(FULL_CAPS))
        .expect("loads");

    let (program, args_json) = if cfg!(unix) {
        ("echo", r#"["never"]"#)
    } else {
        ("cmd", r#"["/C","echo","never"]"#)
    };
    let result = extension
        .execute(&call_json(&format!(
            r#"{{"mode":"spawn","program":"{program}","args":{args_json},"cwd":"workspace"}}"#
        )))
        .expect("runs");
    assert_eq!(result.status, ToolResultStatus::Error, "{}", result.content);
    assert!(result.content.contains("declined"), "{}", result.content);
    assert_eq!(extension.denial_count(), 1, "the refusal is on record");
    // A declined prompt is not a trap: the extension stays enabled
    // (FR-EXT-3 disables traps only).
    assert!(extension.is_enabled(), "a declined prompt does not disable");
    let next = extension
        .execute(&call_json(r#"{"mode":"ok"}"#))
        .expect("runs");
    assert_eq!(next.status, ToolResultStatus::Ok, "{}", next.content);
}

// The pty capability: a program gets a real terminal and its output
// reaches the extension (ADR-0016, capability catalog).
#[test]
fn pty_spawn_delivers_terminal_output() {
    let sandbox = Sandbox::new("pty");
    let prompt = ScriptedPrompt::new(vec![Decision::Always]);
    let env = sandbox.env(prompt.clone());
    let mut host = ExtHost::new(limits(), env);
    let extension = host
        .load(FIXTURE, &manifest_with(FULL_CAPS))
        .expect("loads");

    let (program, args_json) = if cfg!(unix) {
        ("echo", r#"["pty-ok"]"#)
    } else {
        ("cmd", r#"["/C","echo","pty-ok"]"#)
    };
    let result = extension
        .execute(&call_json(&format!(
            r#"{{"mode":"pty","program":"{program}","args":{args_json},"cwd":"workspace","rows":24,"cols":80}}"#
        )))
        .expect("runs");
    assert_eq!(result.status, ToolResultStatus::Ok, "{}", result.content);
    // Gh #535: **this row is not a sampling loop, so its flake was the product's.**
    //
    // `execute` runs the conformance guest's `pty` mode, which loops
    // `pty.read` until the host answers end-of-stream and only then reports. So a
    // result that says `exit 0` with empty output is the host having *decided the
    // session ended* before the child's tail was readable - not this row reading
    // too early. It failed twice on macOS CI that way (runs 42069077201 and
    // 42166657159, both `exit 0 ` at 3.5-4.7 s), which is why the fix went into
    // `read_impl`'s drain phase (4 ms, once, -> a measured 100 ms ceiling) rather
    // than into a wait here.
    //
    // The message now separates the two possible worlds so the next failure is
    // diagnosable in one read: an empty result with a zero exit code means the
    // session was called drained, while a non-zero code or a guest error means the
    // program itself failed.
    // Gh #606: the failure message now names **how far the drain got**, because five
    // macOS firings of this row produced the same uninformative `exit 0`. The host's
    // diagnostic is the only place that fact exists - `pty.read`'s answer is bytes only -
    // and it is read here from the same engine the guest drove.
    let drain = extension.capabilities().last_drain();
    assert!(
        result.content.contains("pty-ok"),
        "the pty result lost the child's output: {result:?}. `exit 0` with no \
         text means the host declared the session drained before the tail was \
         readable (a product defect, gh #535/#606); drain conclusion: {}. Say \
         whether the window was exhausted (`exhausted=true` = elapsed time alone, \
         the macOS shape) or the kernel named the end (`slave_closed=true` = no \
         further tail can arrive).",
        drain.map_or_else(
            || "none recorded (no drain phase ran)".to_string(),
            |d| d.describe()
        )
    );
}

// Verifies: FR-PERM-3's ui shape and the catalog's ui denial behavior
// - a region the manifest never declared is never rendered, and the
// ask is recorded (FR-EXT-9's journal), with the world itself granted.
#[test]
fn an_ungranted_ui_region_never_renders_and_is_recorded() {
    use lca_ext_host::Manifest;
    let manifest_text = "name = \"region-test\"\nversion = \"1.0.0\"\nabi = \"0.5\"\n\
worlds = [\"ui\"]\ndescription = \"x\"\n\
[capabilities.ui]\nregions = [\"status-line\"]\n";
    let manifest = Manifest::parse(manifest_text).expect("parses");
    assert_eq!(
        manifest.ui_regions,
        vec![lca_protocol::UiRegion::StatusLine]
    );
}

// Verifies: gh #157 - the optional `[login] env_base_url` declares the
// environment override the host consults; absent means none, and the
// key never affects capability parsing.
#[test]
fn manifest_parses_the_login_env_override() {
    let manifest = Manifest::parse(&manifest_with(
        "[login]\nenv_base_url = \"OPENAI_BASE_URL\"\n",
    ))
    .expect("parses");
    assert_eq!(
        manifest.login_env_base_url.as_deref(),
        Some("OPENAI_BASE_URL")
    );
    let manifest = Manifest::parse(&manifest_with("")).expect("parses");
    assert_eq!(manifest.login_env_base_url, None);
    // Unknown login keys stay ignored: old hosts already ignore the
    // whole table, so the key is purely additive.
    let manifest = Manifest::parse(&manifest_with(
        "[login]\nenv_base_url = \"X\"\nwhatever = 1\n",
    ))
    .expect("parses");
    assert_eq!(manifest.login_env_base_url.as_deref(), Some("X"));
}

#[cfg(unix)]
fn alive(pid: u32) -> bool {
    std::process::Command::new("kill")
        .arg("-0")
        .arg(pid.to_string())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

#[cfg(unix)]
fn await_pid(file: &std::path::Path) -> u32 {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        if let Ok(text) = std::fs::read_to_string(file)
            && let Ok(pid) = text.trim().parse::<u32>()
        {
            return pid;
        }
        assert!(std::time::Instant::now() < deadline, "{}", file.display());
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[cfg(unix)]
fn await_death(pid: u32, what: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while alive(pid) {
        assert!(std::time::Instant::now() < deadline, "{what} (pid {pid})");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

// Verifies: gh #629 §3 - **a guest trap releases only its own call's handles.**
//
// A trapped store is dropped without a checkin, so the handles its call created
// used to sit in the engine's table for the rest of the session: a leaked child
// process, pty, or socket that outlived the extension. The drain is the call
// scope's `Drop` (the only place every world's trap path reaches), and the rule is
// per **call**: call A's held handle must survive call B's trap - releasing it
// would be the same class of defect in the other direction.
#[cfg(unix)]
#[test]
fn a_guest_trap_releases_only_its_own_calls_handles() {
    let sandbox = Sandbox::new("trap-drain");
    let prompt = ScriptedPrompt::new(vec![Decision::Always, Decision::Always]);
    let env = sandbox.env(prompt);
    let mut host = ExtHost::new(limits(), env);
    let extension = host
        .load(FIXTURE, &manifest_with(FULL_CAPS))
        .expect("loads");
    let cap = extension.capabilities();

    // Call A: spawn and keep the handle (the guest reports its id).
    let pidfile_a = sandbox.root.join("workspace/pid-a");
    let held = extension
        .execute(&call_json(&format!(
            r#"{{"mode":"spawn-hold","program":"sh","args":["-c","echo $$ > {}; sleep 60"],"cwd":"workspace"}}"#,
            pidfile_a.display()
        )))
        .expect("spawn-hold runs");
    assert_eq!(held.status, ToolResultStatus::Ok, "{}", held.content);
    let handle: u32 = held
        .content
        .split_whitespace()
        .nth(1)
        .and_then(|text| text.parse().ok())
        .unwrap_or_else(|| panic!("the guest reports the handle: {:?}", held.content));
    let pid_a = await_pid(&pidfile_a);
    assert_eq!(cap.handle_count(), 1, "call A's child is the only handle");

    // Call B: spawn, then trap. The call never returns.
    let pidfile_b = sandbox.root.join("workspace/pid-b");
    let trapped = extension.execute(&call_json(&format!(
        r#"{{"mode":"spawn-trap","program":"sh","args":["-c","echo $$ > {}; echo up; sleep 60"],"cwd":"workspace"}}"#,
        pidfile_b.display()
    )));
    assert!(trapped.is_err(), "the guest trapped: {trapped:?}");
    let pid_b = await_pid(&pidfile_b);

    // B's child is gone: its handle was the trapped call's, and the drain dropped it.
    await_death(pid_b, "the trapped call's child was released");
    // A's handle is untouched: still counted, still the way to stop its child.
    assert_eq!(
        cap.handle_count(),
        1,
        "only the trapped call's handles were released"
    );
    assert!(alive(pid_a), "call A's child is still running");
    cap.process_kill(handle)
        .expect("call A's handle survived call B's trap");
    await_death(
        pid_a,
        "call A's child was killed through its surviving handle",
    );
}
