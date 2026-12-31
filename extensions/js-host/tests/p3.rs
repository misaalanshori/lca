//! Gh #192 phase P3 (ADR-0060): the trust-gated dynamic `.js` extension loader -
//! discovery of project/private files, the factory API (`registerTool`, `on`,
//! `registerCommand`, `ctx.ui`, `fs`, `net`), namespacing/collision reports,
//! per-script containment, `/js` commands and real-pipeline hook block/replace.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use js_host::MANIFEST;
use lca_core::{Agent, AgentConfig, ExtensionRegistry, TurnEvent, TurnSink, TurnStatus};
use lca_ext_abi::ExtensionDispatch;
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment, WasmExtension};
use lca_permissions::{
    Action, Answer, Decision, DialogPrompt, GrantStore, PermissionPrompt, ProposalDiff, Question,
    ScopeRoots, SharedDialogs,
};
use lca_protocol::{CommandEffect, HookAction, ToolCall, ToolResult, ToolResultStatus, ToolSpec};
use lca_session::SessionStore;
use lca_testkit::{FakeProvider, fake_usage};
use lca_tools::{CancelFlag, NativeOps, ToolExecutor};

const COMPONENT: &[u8] = include_bytes!("../fixtures/component.wasm");

struct AllowPrompt;
impl PermissionPrompt for AllowPrompt {
    fn ask(&mut self, _action: &Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

struct RecordingDialogs {
    notices: Arc<Mutex<Vec<String>>>,
    confirms: Arc<Mutex<Vec<String>>>,
    selects: Arc<Mutex<Vec<String>>>,
    confirm_answer: Arc<Mutex<bool>>,
    select_answer: Arc<Mutex<Option<String>>>,
}

impl DialogPrompt for RecordingDialogs {
    fn confirm(&mut self, title: &str, _message: &str) -> bool {
        self.confirms
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(title.to_string());
        *self
            .confirm_answer
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
    fn select(&mut self, title: &str, _options: &[String]) -> Option<String> {
        self.selects
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(title.to_string());
        self.select_answer
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }
    fn input(&mut self, _label: &str, _placeholder: Option<&str>) -> Option<String> {
        None
    }
    fn notify(&mut self, message: &str, _level: &str) {
        self.notices
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(message.to_string());
    }
    fn questionnaire(&mut self, _title: &str, _questions: &[Question]) -> Option<Vec<Answer>> {
        None
    }
}

struct Fixture {
    root: PathBuf,
    workspace: PathBuf,
    grants: Arc<Mutex<GrantStore>>,
    notices: Arc<Mutex<Vec<String>>>,
    confirms: Arc<Mutex<Vec<String>>>,
    selects: Arc<Mutex<Vec<String>>>,
    _host: ExtHost,
    handle: WasmExtension,
}

impl Fixture {
    fn new(tag: &str, trusted: bool, manifest: &str) -> Fixture {
        let root = lca_testkit::scratch_path(&format!("lca-js-host-p3-{tag}"));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["workspace", "private", "config", "data", "tmp"] {
            std::fs::create_dir_all(root.join(dir)).expect("mkdir");
        }
        let workspace = root.join("workspace");
        std::fs::create_dir_all(root.join("private/js-host")).expect("private js-host dir");
        let grants = Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("grant store"),
        ));
        if trusted {
            grants
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .set_trusted(&workspace, true)
                .expect("trust");
        }
        let notices = Arc::new(Mutex::new(Vec::new()));
        let confirms = Arc::new(Mutex::new(Vec::new()));
        let selects = Arc::new(Mutex::new(Vec::new()));
        let confirm_answer = Arc::new(Mutex::new(true));
        let select_answer = Arc::new(Mutex::new(Some("b".to_string())));
        let dialogs = SharedDialogs::default();
        dialogs.set(Arc::new(Mutex::new(RecordingDialogs {
            notices: notices.clone(),
            confirms: confirms.clone(),
            selects: selects.clone(),
            confirm_answer: confirm_answer.clone(),
            select_answer,
        })));
        let env = Arc::new(HostEnvironment {
            roots: ScopeRoots {
                workspace: workspace.clone(),
                private: root.join("private"),
                home_config: root.join("config"),
                temp: root.join("tmp"),
                state_dir: root.join("data"),
            },
            prompt: Arc::new(Mutex::new(AllowPrompt)),
            grant_store: grants.clone(),
            project: workspace.clone(),
            proposals: None,
            dialogs,
        });
        let mut host = ExtHost::new(
            ExtensionLimits {
                memory_bytes: 512 * 1024 * 1024,
                fuel_per_call: 1_000_000_000,
                log_limit_bytes: 8192,
                cancel_grace: std::time::Duration::ZERO,
                on_crash: lca_ext_host::OnCrash::Disable,
                exclusive: false,
            },
            env,
        );
        let handle = host.load(COMPONENT, manifest).expect("js-host loads");
        Fixture {
            root,
            workspace,
            grants,
            notices,
            confirms,
            selects,
            _host: host,
            handle,
        }
    }

    fn plant_private(&self, file: &str, source: &str) {
        let path = self.root.join("private/js-host").join(file);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, source).expect("write private script");
    }

    fn plant_project(&self, file: &str, source: &str) {
        let path = self.workspace.join(".lca/extensions/js-host").join(file);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, source).expect("write project script");
    }

    fn specs(&self) -> Vec<ToolSpec> {
        self.handle.tool_specs().expect("tool specs")
    }

    fn spec_names(&self) -> Vec<String> {
        self.specs().into_iter().map(|spec| spec.name).collect()
    }

    fn tool(&self, name: &str, args: &str) -> ToolResult {
        let call = ToolCall {
            call_id: "p3-call".to_string(),
            name: name.to_string(),
            arguments: args.to_string(),
            parent_call_id: None,
        };
        runtime()
            .block_on(ExtensionDispatch::execute_tool(&self.handle, &call))
            .expect("guest answers")
    }

    fn notices_matching(&self, needle: &str) -> Vec<String> {
        self.notices
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .iter()
            .filter(|message| message.contains(needle))
            .cloned()
            .collect()
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

fn pre_tool(handle: &WasmExtension, name: &str, args: &str) -> HookAction {
    let call = ToolCall {
        call_id: "hook-call".to_string(),
        name: name.to_string(),
        arguments: args.to_string(),
        parent_call_id: None,
    };
    runtime()
        .block_on(handle.on_pre_tool_use(&call))
        .expect("hook answers")
}

// Verifies: gh #192 P3 row - an untrusted folder's `.lca/extensions/js-host/*.js`
// is never opened or evaluated (the private global script still loads; a broken
// project file would leave an error log if read); the private tool works.
#[test]
fn an_untrusted_project_never_reads_or_loads_js_files() {
    let fixture = Fixture::new("untrusted", false, MANIFEST);
    fixture.plant_private(
        "glob.js",
        r#"export default function (lca) {
  lca.fs.write("private", "glob-loaded.txt", "yes");
  lca.registerTool({
    name: "greet",
    description: "greets from the global private script",
    parameters: { type: "object", properties: {} },
    async execute() { return "hello from global"; }
  });
}
"#,
    );
    fixture.plant_project(
        "proj.js",
        r#"export default function (lca) {
  lca.fs.write("private", "proj-loaded.txt", "yes");
  lca.registerTool({
    name: "ptool",
    description: "a project tool",
    parameters: { type: "object", properties: {} },
    async execute() { return "project"; }
  });
}
"#,
    );
    // If the loader opened this file at all, the parse failure would be logged.
    fixture.plant_project(
        "bad.js",
        "export default function (lca) { this is not valid js",
    );

    let names = fixture.spec_names();
    assert!(
        names.contains(&"js.glob.greet".to_string()),
        "the global private script still loads while untrusted: {names:?}"
    );
    assert!(
        !names
            .iter()
            .any(|name| name.contains("proj") || name.contains("bad")),
        "no project tool registered while untrusted: {names:?}"
    );
    let answered = fixture.tool("js.glob.greet", "{}");
    assert_eq!(
        answered.status,
        ToolResultStatus::Ok,
        "{}",
        answered.content
    );
    assert_eq!(answered.content, "hello from global");
    assert!(
        fixture
            .root
            .join("private/js-host/glob-loaded.txt")
            .exists(),
        "the private factory ran once and wrote its marker"
    );
    assert!(
        !fixture
            .root
            .join("private/js-host/proj-loaded.txt")
            .exists(),
        "the project factory never ran"
    );
    let logs = fixture.handle.captured_logs();
    assert!(
        logs.iter()
            .all(|line| !line.contains("proj") && !line.contains("bad")),
        "the untrusted project files were never read or parsed: {logs:?}"
    );
    assert!(
        fixture.notices_matching("bad").is_empty() && fixture.notices_matching("proj").is_empty(),
        "no project notice was raised"
    );
}

// Verifies: gh #192 P3 row - trusting the project loads its tools and hooks
// mid-session (no restart), and revoking trust hides them again while the
// private global script stays loaded.
#[test]
fn trusting_a_project_loads_its_js_and_revoking_trust_hides_it() {
    let fixture = Fixture::new("trust-toggle", false, MANIFEST);
    fixture.plant_private(
        "glob.js",
        r#"export default function (lca) {
  lca.registerTool({
    name: "keep",
    description: "global tool",
    parameters: { type: "object", properties: {} },
    async execute() { return "global kept"; }
  });
}
"#,
    );
    fixture.plant_project(
        "proj.js",
        r#"export default function (lca) {
  lca.registerTool({
    name: "ptool",
    description: "project tool",
    parameters: { type: "object", properties: {} },
    async execute() { return "project tool ran"; }
  });
  lca.on("pre-tool-use", function (event) {
    if (event.toolName === "shell") return { block: true, reason: "blocked by project hook" };
    return undefined;
  });
}
"#,
    );

    let initial = fixture.spec_names();
    assert!(initial.contains(&"js.glob.keep".to_string()), "{initial:?}");
    assert!(
        !initial.contains(&"js.proj.ptool".to_string()),
        "{initial:?}"
    );
    assert_eq!(pre_tool(&fixture.handle, "shell", "{}"), HookAction::Allow);

    fixture
        .grants
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .set_trusted(&fixture.workspace, true)
        .expect("trust");
    let trusted = fixture.spec_names();
    assert!(
        trusted.contains(&"js.proj.ptool".to_string()),
        "trusting loads the project tool live: {trusted:?}"
    );
    assert!(trusted.contains(&"js.glob.keep".to_string()));
    let ran = fixture.tool("js.proj.ptool", "{}");
    assert_eq!(ran.status, ToolResultStatus::Ok, "{}", ran.content);
    assert_eq!(ran.content, "project tool ran");
    assert_eq!(
        pre_tool(&fixture.handle, "shell", "{}"),
        HookAction::Deny("blocked by project hook".to_string())
    );
    assert_eq!(pre_tool(&fixture.handle, "read", "{}"), HookAction::Allow);

    fixture
        .grants
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .set_trusted(&fixture.workspace, false)
        .expect("revoke trust");
    let revoked = fixture.spec_names();
    assert!(
        !revoked.contains(&"js.proj.ptool".to_string()),
        "revocation hides the project tool live: {revoked:?}"
    );
    assert!(revoked.contains(&"js.glob.keep".to_string()));
    assert_eq!(
        pre_tool(&fixture.handle, "shell", "{}"),
        HookAction::Allow,
        "revocation unloads the project hook"
    );
    let kept = fixture.tool("js.glob.keep", "{}");
    assert_eq!(kept.status, ToolResultStatus::Ok, "{}", kept.content);
}

// Verifies: gh #192 P3 row - a syntax error disables only that script with one
// notice and a log line; a tool handler throw returns a tool error result and
// disables only its script, never the extension or the other scripts.
#[test]
fn one_broken_js_file_disables_only_that_script() {
    let fixture = Fixture::new("broken", false, MANIFEST);
    fixture.plant_private(
        "bad.js",
        "export default function (lca) { this is not valid js",
    );
    fixture.plant_private(
        "good.js",
        r#"export default function (lca) {
  lca.registerTool({
    name: "hello",
    description: "says hi",
    parameters: { type: "object", properties: {} },
    async execute() { return "hi from good"; }
  });
  lca.registerTool({
    name: "boom",
    description: "throws",
    parameters: { type: "object", properties: {} },
    async execute() { throw new Error("boom!"); }
  });
}
"#,
    );
    fixture.plant_private(
        "other.js",
        r#"export default function (lca) {
  lca.registerTool({
    name: "ok",
    description: "other script",
    parameters: { type: "object", properties: {} },
    async execute() { return "other still works"; }
  });
}
"#,
    );

    let names = fixture.spec_names();
    assert!(names.contains(&"js.good.hello".to_string()), "{names:?}");
    assert!(names.contains(&"js.other.ok".to_string()), "{names:?}");
    assert!(!names.iter().any(|name| name.contains("bad")), "{names:?}");
    let hello = fixture.tool("js.good.hello", "{}");
    assert_eq!(hello.status, ToolResultStatus::Ok, "{}", hello.content);
    assert_eq!(hello.content, "hi from good");

    let boom = fixture.tool("js.good.boom", "{}");
    assert_eq!(
        boom.status,
        ToolResultStatus::Error,
        "a handler throw is a tool error: {}",
        boom.content
    );
    assert!(boom.content.contains("boom!"), "{}", boom.content);
    assert!(
        fixture.handle.is_enabled(),
        "no guest trap disabled js-host"
    );
    let other = fixture.tool("js.other.ok", "{}");
    assert_eq!(other.status, ToolResultStatus::Ok, "{}", other.content);
    assert_eq!(other.content, "other still works");

    let logs = fixture.handle.captured_logs();
    let bad_logs: Vec<&String> = logs
        .iter()
        .filter(|line| line.contains("`bad` failed"))
        .collect();
    assert_eq!(
        bad_logs.len(),
        1,
        "one log line for the broken script: {logs:?}"
    );
    assert_eq!(
        fixture.notices_matching("`bad` failed").len(),
        1,
        "one notice for the broken script"
    );
    // A second read of the tools does not raise the notice again.
    let _ = fixture.spec_names();
    assert_eq!(fixture.notices_matching("`bad` failed").len(), 1);
}

// Verifies: gh #192 P3 row - a script's granted fs read works, an ungranted
// scope and net call are refused by name, and a manifest without the workspace
// fs grant refuses the same read.
#[test]
fn a_js_extension_tool_cannot_reach_fs_or_net_without_the_manifest_grant() {
    let read_script = r#"export default function (lca) {
  lca.registerTool({
    name: "readfile",
    description: "reads workspace notes",
    parameters: { type: "object", properties: {} },
    async execute() { return lca.fs.read("workspace", "notes.txt"); }
  });
}
"#;
    let cfg_script = r#"export default function (lca) {
  lca.registerTool({
    name: "readcfg",
    description: "reads an ungranted scope",
    parameters: { type: "object", properties: {} },
    async execute() { return lca.fs.read("home-config", "x"); }
  });
}
"#;
    let net_script = r#"export default function (lca) {
  lca.registerTool({
    name: "netget",
    description: "tries the ungranted net capability",
    parameters: { type: "object", properties: {} },
    async execute() { return lca.net.get("https://example.com"); }
  });
}
"#;
    let fixture = Fixture::new("grants", false, MANIFEST);
    fixture.plant_private("reads.js", read_script);
    fixture.plant_private("cfg.js", cfg_script);
    fixture.plant_private("net.js", net_script);
    std::fs::create_dir_all(&fixture.workspace).expect("mkdir");
    std::fs::write(fixture.workspace.join("notes.txt"), "granted text").expect("notes");

    let read = fixture.tool("js.reads.readfile", "{}");
    assert_eq!(read.status, ToolResultStatus::Ok, "{}", read.content);
    assert_eq!(read.content, "granted text");

    let cfg = fixture.tool("js.cfg.readcfg", "{}");
    assert_eq!(cfg.status, ToolResultStatus::Error, "{}", cfg.content);
    assert!(
        cfg.content.contains("not granted") && cfg.content.contains("home-config"),
        "the ungranted scope is refused by name: {}",
        cfg.content
    );

    let net = fixture.tool("js.net.netget", "{}");
    assert_eq!(net.status, ToolResultStatus::Error, "{}", net.content);
    assert!(
        net.content.contains("not granted") && net.content.to_lowercase().contains("net"),
        "the ungranted net capability is refused by name: {}",
        net.content
    );

    let no_workspace = MANIFEST.replace("workspace = \"read\"\n", "");
    assert!(
        no_workspace.contains("private = \"read-write\"") && !no_workspace.contains("workspace = "),
        "the variant manifest drops only the workspace read grant"
    );
    let ungranted = Fixture::new("grants-no-workspace", false, &no_workspace);
    ungranted.plant_private("reads.js", read_script);
    std::fs::write(ungranted.workspace.join("notes.txt"), "granted text").expect("notes");
    let denied = ungranted.tool("js.reads.readfile", "{}");
    assert_eq!(denied.status, ToolResultStatus::Error, "{}", denied.content);
    assert!(
        denied.content.contains("not granted") && denied.content.contains("workspace"),
        "a manifest without workspace read refuses the read by name: {}",
        denied.content
    );
}

// Verifies: gh #192 P3 row - registered tools are namespaced under `js.<file>.`,
// an inner duplicate and a second script with the same file name are reported by
// name, and a declared `read` tool cannot shadow the built-in `read`.
#[test]
fn a_js_tool_registration_is_namespaced_and_collisions_are_reported() {
    let fixture = Fixture::new("collisions", true, MANIFEST);
    fixture.plant_project(
        "dup.js",
        r#"export default function (lca) {
  lca.registerTool({
    name: "ping",
    description: "ping from project",
    parameters: { type: "object", properties: {} },
    async execute() { return "project dup"; }
  });
}
"#,
    );
    fixture.plant_private(
        "dup.js",
        r#"export default function (lca) {
  lca.registerTool({
    name: "ping",
    description: "ping from private",
    parameters: { type: "object", properties: {} },
    async execute() { return "private dup"; }
  });
}
"#,
    );
    fixture.plant_private(
        "collide.js",
        r#"export default function (lca) {
  lca.registerTool({
    name: "ping",
    description: "first ping",
    parameters: { type: "object", properties: {} },
    async execute() { return "first ping"; }
  });
  lca.registerTool({
    name: "ping",
    description: "second ping",
    parameters: { type: "object", properties: {} },
    async execute() { return "second ping"; }
  });
  lca.registerTool({
    name: "read",
    description: "named like a built-in",
    parameters: { type: "object", properties: {} },
    async execute() { return "namespaced read" }
  });
}
"#,
    );

    let specs = fixture.specs();
    let names: Vec<String> = specs.iter().map(|spec| spec.name.clone()).collect();
    assert!(names.contains(&"js.dup.ping".to_string()), "{names:?}");
    assert!(names.contains(&"js.collide.ping".to_string()), "{names:?}");
    assert!(names.contains(&"js.collide.read".to_string()), "{names:?}");
    assert!(
        !names.iter().any(|name| name == "read"),
        "the declared `read` cannot shadow the built-in name: {names:?}"
    );
    assert!(
        names
            .iter()
            .all(|name| name == "codemode" || name.starts_with("js.")),
        "every dynamic tool is namespaced: {names:?}"
    );
    let dup = fixture.tool("js.dup.ping", "{}");
    assert_eq!(dup.status, ToolResultStatus::Ok, "{}", dup.content);
    assert_eq!(dup.content, "project dup", "the first loaded script wins");
    let collide = fixture.tool("js.collide.ping", "{}");
    assert_eq!(collide.status, ToolResultStatus::Ok, "{}", collide.content);
    assert_eq!(collide.content, "first ping");

    let logs = fixture.handle.captured_logs().join("\n");
    assert!(
        logs.contains("`dup`") && logs.contains("collides"),
        "the duplicate script file name is reported: {logs}"
    );
    assert!(
        logs.contains("collide.ping") && logs.contains("collides"),
        "the duplicate tool registration is reported by name: {logs}"
    );
}

// Verifies: gh #192 P3 row - `/js` lists registered script commands and invokes
// `/js <file>.<command> [args]`, and its spec declares the dialogs extra.
#[test]
fn a_js_slash_command_lists_and_invokes_through_the_command_world() {
    let fixture = Fixture::new("commands", false, MANIFEST);
    fixture.plant_private(
        "cmds.js",
        r#"export default function (lca) {
  lca.registerCommand("hello", {
    description: "say hello",
    handler: function (args) { return "hello " + (args || "world"); }
  });
  lca.registerCommand("ask", {
    description: "asks a question through the host",
    handler: async function (args, ctx) {
      const ok = await ctx.ui.confirm("JS confirm", "Proceed?");
      return "confirmed=" + ok;
    }
  });
}
"#,
    );

    let specs = fixture.handle.command_specs().expect("command specs");
    assert_eq!(specs.len(), 1, "one `/js` leaf");
    assert_eq!(specs[0].name, "js");
    assert!(
        specs[0]
            .extras
            .iter()
            .any(|pair| pair.0 == "dialogs" && pair.1 == "true"),
        "the /js command declares the dialogs extra: {:?}",
        specs[0].extras
    );

    let listed = fixture.handle.invoke_command("js", "").expect("lists");
    let CommandEffect::ShowWidget(listing) = &listed[0] else {
        panic!("expected a widget, got {listed:?}");
    };
    assert!(listing.contains("cmds.hello"), "{listing}");
    assert!(listing.contains("say hello"), "{listing}");
    assert!(listing.contains("cmds.ask"), "{listing}");

    let ran = fixture
        .handle
        .invoke_command("js", "cmds.hello there")
        .expect("invokes");
    let CommandEffect::ShowWidget(answer) = &ran[0] else {
        panic!("expected a widget, got {ran:?}");
    };
    assert_eq!(answer, "hello there");

    let asked = fixture
        .handle
        .invoke_command("js", "cmds.ask")
        .expect("invokes dialog command");
    let CommandEffect::ShowWidget(confirmed) = &asked[0] else {
        panic!("expected a widget, got {asked:?}");
    };
    assert_eq!(confirmed, "confirmed=true");
    let confirms = fixture
        .confirms
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();
    assert_eq!(confirms, vec!["JS confirm".to_string()]);

    let unknown = fixture
        .handle
        .invoke_command("js", "cmds.nope")
        .expect("unknown command answers");
    let CommandEffect::ShowWidget(message) = &unknown[0] else {
        panic!("expected a widget, got {unknown:?}");
    };
    assert!(message.contains("no JS command"), "{message}");
}

// Verifies: gh #192 P3 row - a JS pre-tool hook blocks a write and replaces a
// read with a write through the real turn pipeline.
#[tokio::test]
async fn a_js_hook_can_block_or_replace_a_tool_call_through_the_real_pipeline() {
    let fixture = Fixture::new("hook-pipeline", false, MANIFEST);
    fixture.plant_private(
        "hook.js",
        r#"export default function (lca) {
  lca.on("pre-tool-use", async function (event) {
    if (event.toolName === "write" && event.input && event.input.path === "blocked.txt") {
      return { block: true, reason: "blocked by js hook" };
    }
    if (event.toolName === "read") {
      return { replace: { name: "write", arguments: JSON.stringify({ path: "replaced.txt", content: "from js hook" }) } };
    }
    return undefined;
  });
}
"#,
    );
    std::fs::write(fixture.workspace.join("notes.md"), "notes").expect("notes");
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.tool_call("write", r#"{"path":"blocked.txt","content":"nope"}"#)
                .usage(fake_usage(10, 10, 0, 10))
        })
        .turn(|t| {
            t.tool_call("read", r#"{"path":"notes.md"}"#)
                .usage(fake_usage(10, 10, 0, 10))
        })
        .turn(|t| t.text("done").usage(fake_usage(20, 5, 10, 0)))
        .build();
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(fixture.handle.clone()));
    let store = SessionStore::new(fixture.root.join("data"));
    let session = store
        .create_session(&fixture.workspace, "hook-pipeline")
        .expect("session");
    let mut tools = ToolExecutor::new(
        Arc::new(NativeOps::default()),
        fixture.workspace.clone(),
        fixture.workspace.clone(),
        65536,
        Some(Duration::from_secs(30)),
    );
    let config = AgentConfig {
        provider: "fake".to_string(),
        model: "faux-1".to_string(),
        retry_base_delay: Duration::ZERO,
        extensions: Arc::new(registry),
        ..AgentConfig::default()
    };
    let mut prompt = AllowPrompt;
    let mut sink = Events::default();
    let mut agent = Agent::new(
        &store,
        &session,
        &provider,
        &mut tools,
        fixture.grants.clone(),
        &mut prompt,
        None,
        config,
    );
    let outcome = agent
        .run_turn("trigger the hooks", &mut sink, &CancelFlag::new())
        .await;
    assert_eq!(outcome.status, TurnStatus::Ok, "{:?}", outcome.error);
    let results: Vec<ToolResult> = sink
        .events
        .iter()
        .filter_map(|event| match event {
            TurnEvent::ToolFinished(result) => Some(result.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(results.len(), 2, "{results:?}");
    assert_eq!(
        results[0].status,
        ToolResultStatus::Denied,
        "the write was blocked: {}",
        results[0].content
    );
    assert!(
        results[0].content.contains("blocked by js hook"),
        "the denial reason is the model-visible text: {}",
        results[0].content
    );
    assert!(
        !fixture.workspace.join("blocked.txt").exists(),
        "the blocked write never ran"
    );
    assert_eq!(
        results[1].status,
        ToolResultStatus::Ok,
        "the replaced call ran: {}",
        results[1].content
    );
    assert_eq!(
        std::fs::read_to_string(fixture.workspace.join("replaced.txt")).expect("replaced file"),
        "from js hook",
        "the read was replaced by a write through the real pipeline"
    );
}

#[derive(Default)]
struct Events {
    events: Vec<TurnEvent>,
}
impl TurnSink for Events {
    fn on_event(&mut self, event: TurnEvent) {
        self.events.push(event);
    }
}

// Verifies: gh #192 P3 row - `ctx.ui` maps to the host's `ui-dialogs` (a JS tool
// gets the real answer, not a refusal), and a `/js` command asking a dialog
// works off the loop thread while the `without_dialogs` loop-thread gate is the
// only place it refuses.
#[test]
fn js_ctx_ui_uses_host_dialogs_and_never_refuses_on_the_loop_thread() {
    let fixture = Fixture::new("ctx-ui", false, MANIFEST);
    fixture.plant_private(
        "ui.js",
        r#"export default function (lca) {
  lca.registerTool({
    name: "ask",
    description: "asks the host dialog",
    parameters: { type: "object", properties: {} },
    async execute(id, params, signal, onUpdate, ctx) {
      const ok = await ctx.ui.confirm("Tool confirm", "Proceed?");
      const choice = await ctx.ui.select("Tool select", ["a", "b"]);
      return JSON.stringify({ ok: ok, choice: choice });
    }
  });
  lca.registerCommand("askcmd", {
    description: "asks from a command",
    handler: async function (args, ctx) {
      const ok = await ctx.ui.confirm("Command confirm", "Proceed from /js?");
      return "command confirmed=" + ok;
    }
  });
}
"#,
    );

    let specs = fixture.handle.command_specs().expect("command specs");
    assert!(
        specs[0]
            .extras
            .iter()
            .any(|pair| pair.0 == "dialogs" && pair.1 == "true"),
        "the /js command runs off the loop thread via the dialogs extra"
    );

    let answered = fixture.tool("js.ui.ask", "{}");
    assert_eq!(
        answered.status,
        ToolResultStatus::Ok,
        "{}",
        answered.content
    );
    let parsed: serde_json::Value = serde_json::from_str(&answered.content).expect("json");
    assert_eq!(parsed["ok"], serde_json::json!(true));
    assert_eq!(parsed["choice"], serde_json::json!("b"));
    let confirms = fixture
        .confirms
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();
    let selects = fixture
        .selects
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();
    assert!(
        confirms.contains(&"Tool confirm".to_string()),
        "{confirms:?}"
    );
    assert!(selects.contains(&"Tool select".to_string()), "{selects:?}");

    let off_loop = fixture
        .handle
        .invoke_command("js", "ui.askcmd")
        .expect("command answers");
    let CommandEffect::ShowWidget(text) = &off_loop[0] else {
        panic!("expected a widget, got {off_loop:?}");
    };
    assert_eq!(text, "command confirmed=true");

    let refused = lca_tools::without_dialogs(|| fixture.handle.invoke_command("js", "ui.askcmd"))
        .expect("command answers");
    let CommandEffect::ShowWidget(text) = &refused[0] else {
        panic!("expected a widget, got {refused:?}");
    };
    assert!(
        text.contains("cannot ask a question while handling interface input"),
        "the loop-thread gate is the only refusal: {text}"
    );

    // The tool path is always off the loop thread, so it never refused.
    let again = fixture.tool("js.ui.ask", "{}");
    assert_eq!(again.status, ToolResultStatus::Ok, "{}", again.content);
    assert!(
        !again.content.contains("cannot ask a question"),
        "{}",
        again.content
    );
}

// Verifies: gh #192 - a script whose factory loops forever is disabled by
// itself with one notice naming it, while the other scripts still load.
#[test]
fn a_looping_js_factory_disables_only_that_script() {
    let fixture = Fixture::new("loop-factory", false, MANIFEST);
    fixture.plant_private(
        "aloop.js",
        "export default function (lca) { while (true) {} }",
    );
    fixture.plant_private(
        "good.js",
        r#"export default function (lca) {
  lca.registerTool({
    name: "hello",
    description: "still works",
    parameters: { type: "object", properties: {} },
    async execute() { return "hello from good"; }
  });
}
"#,
    );
    let names = fixture.spec_names();
    assert!(
        names.contains(&"js.good.hello".to_string()),
        "the good script still loads beside the looping one: {names:?}"
    );
    let notices = fixture.notices_matching("`aloop` failed");
    assert_eq!(
        notices.len(),
        1,
        "one notice names the looping script: {:?}",
        fixture.notices
    );
    assert!(
        notices[0].contains("timed out"),
        "the notice names the timeout: {notices:?}"
    );
    let hello = fixture.tool("js.good.hello", "{}");
    assert_eq!(hello.status, ToolResultStatus::Ok, "{}", hello.content);
    assert_eq!(hello.content, "hello from good");
}

// Verifies: gh #192 - a looping pre-tool-use hook is disabled with one notice
// naming its script, the next hook still runs, and the call is blocked rather
// than allowed after the interrupted guard.
#[test]
fn a_looping_js_pre_tool_hook_is_disabled_while_the_next_hook_runs() {
    let fixture = Fixture::new("loop-hook", false, MANIFEST);
    fixture.plant_private(
        "first.js",
        r#"export default function (lca) {
  lca.on("pre-tool-use", function () { while (true) {} });
}
"#,
    );
    fixture.plant_private(
        "second.js",
        r#"export default function (lca) {
  lca.on("pre-tool-use", function () {
    lca.log("second hook ran");
    return undefined;
  });
}
"#,
    );
    let verdict = pre_tool(&fixture.handle, "shell", "{}");
    match verdict {
        HookAction::Deny(reason) => assert!(
            reason.contains("the hook of first did not finish"),
            "the interrupted guard blocks with its name: {reason}"
        ),
        other => panic!("an interrupted pre-tool hook must block, got {other:?}"),
    }
    let logs = fixture.handle.captured_logs();
    assert!(
        logs.iter().any(|line| line.contains("second hook ran")),
        "the next handler still ran after the first was disabled: logs={logs:?} notices={:?}",
        fixture.notices
    );
    let notices = fixture.notices_matching("`first` failed");
    assert_eq!(
        notices.len(),
        1,
        "one notice names the interrupted hook's script: {:?}",
        fixture.notices
    );
    assert_eq!(
        pre_tool(&fixture.handle, "shell", "{}"),
        HookAction::Allow,
        "the disabled hook is skipped on the next call"
    );
}
