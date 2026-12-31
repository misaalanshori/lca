//! Gh #687: one platform switch, an unsupported backend for process/pty/ops,
//! early permission-shaped refusals, HostOps with no-runner hiding, and the
//! clipboard move. Native rows prove the behaviour; this file pins the shape
//! that keeps a wasm build from trapping or offering a tool it cannot run.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

fn read(rel: &str) -> String {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(root.join(rel)).unwrap_or_else(|err| panic!("read {rel}: {err}"))
}

fn function_body<'a>(source: &'a str, signature: &str) -> &'a str {
    let start = source
        .find(signature)
        .unwrap_or_else(|| panic!("{signature} is present"));
    let rest = &source[start..];
    match rest.find("\n}\n") {
        Some(end) => &rest[..end],
        None => rest,
    }
}

#[test]
fn one_platform_switch_selects_the_unsupported_backends() {
    let platform = read("crates/lca-tools/src/platform.rs");
    assert!(platform.contains("PRETEND_NONE"));
    assert!(platform.contains("cfg!(any(unix, windows))"));
    assert!(platform.contains("this build cannot start programs"));
    let lib = read("crates/lca-tools/src/lib.rs");
    assert!(lib.contains("#[path = \"process_unsupported.rs\"]"));
    let process = read("crates/lca-tools/src/process_unsupported.rs");
    assert!(process.contains("pub enum TreeChild {}"));
    assert!(process.contains("match *self {}"));
    assert!(process.contains("ErrorKind::Unsupported"));
    let pty = read("crates/lca-tools/src/pty/unsupported.rs");
    assert!(pty.contains("enum Inner {}"));
    assert!(pty.contains("ErrorKind::Unsupported"));
    assert!(pty.contains("match *_inner {}"));
    let ops = read("crates/lca-tools/src/ops.rs");
    assert!(ops.contains("pub fn pairs(&self) -> Vec<(String, String)>"));
    assert!(ops.contains("cmd.envs(self.pairs())"));
    assert!(ops.contains("#[cfg(not(any(unix, windows)))]\nasync fn platform_exec("));
}

#[test]
fn the_refusal_comes_before_the_permission_question() {
    let child = read("crates/lca-tools/src/capabilities/child.rs");
    for (name, signature) in [
        ("process", "pub fn process_spawn_in("),
        ("pty", "pub fn pty_spawn("),
    ] {
        let body = function_body(&child, signature);
        let scope = body.find(".scope_dir(cwd_scope)").expect("scope first");
        let no_os = body.find("has_os()").expect("platform refusal");
        let prompt = body.find("dialogs_forbidden()").expect("loop gate");
        let authorize = body.find("authorize(").expect("permission question");
        assert!(
            scope < no_os && no_os < prompt && no_os < authorize,
            "{name}: scope, then refusal, then prompt (scope={scope}, no_os={no_os}, prompt={prompt}, authorize={authorize})"
        );
        assert!(
            body.contains("CapabilityError::Permission("),
            "{name}: the refusal is permission-shaped"
        );
    }
    let oauth = read("crates/lca-tools/src/capabilities/net/oauth.rs");
    let begin = function_body(&oauth, "pub fn oauth_begin(");
    let path_check = begin
        .find("redirect_path.starts_with('/')")
        .expect("path check");
    let refusal = begin.find("has_os()").expect("platform refusal");
    let bind = begin.find("TcpListener::bind").expect("listener bind");
    assert!(
        path_check < refusal && refusal < bind,
        "oauth refuses after path checks and before bind"
    );
    assert!(begin.contains("this build cannot listen for a sign-in callback"));
    let serve = read("crates/lca-tools/src/capabilities/serve_http/mod.rs");
    let bind = function_body(&serve, "pub fn bind(");
    assert!(
        bind.find("has_os()").expect("refusal") < bind.find("TcpListener::bind").expect("bind"),
        "serve-http refuses before binding a port"
    );
    assert!(bind.contains("this build cannot open a port"));
    let open = read("crates/lca-tools/src/open.rs");
    let open_url = function_body(&open, "pub fn open_url(");
    assert!(
        open_url.find("has_os()").expect("refusal")
            < open_url.find("url_launchers()").expect("launch"),
        "open_url refuses before trying any launcher"
    );
    assert!(open_url.contains("this build cannot open a browser; copy the link instead"));
}

#[test]
fn host_ops_has_a_runner_seam_and_no_runner_hides_shell_and_delegate() {
    let host = read("crates/lca-tools/src/host_ops.rs");
    for needle in [
        "pub struct HostExecRequest",
        "pub trait HostExecutor",
        "pub struct HostOps",
        "pub fn files_only()",
        "pub fn with_executor(",
        "pub fn default_ops()",
        "pub timeout: Option<Duration>",
        "biased;",
        "fn runs_commands(&self) -> bool {\n        self.executor.is_some()\n    }",
        "fn runs_workers(&self) -> bool {\n        false\n    }",
    ] {
        assert!(host.contains(needle), "host_ops.rs must contain {needle:?}");
    }
    let delegate = read("crates/lca-tools/src/delegate.rs");
    let body = function_body(&delegate, "pub(crate) async fn delegate(");
    assert!(
        body.find("runs_workers()").expect("refusal")
            < body.find("no_session").expect("no-session"),
        "delegate refuses before its other rules"
    );
    assert!(delegate.contains("unsupported_text(\"delegate\")"));
    assert!(delegate.contains("#[cfg(any(unix, windows))]\nasync fn run_worker("));
    assert!(delegate.contains("#[cfg(any(unix, windows))]\nasync fn stop_child("));
    let core = read("crates/lca-tools/src/lib.rs");
    assert!(
        core.contains("pub use host_ops::{HostExecRequest, HostExecutor, HostOps, default_ops};")
    );
    let executor = read("crates/lca-tools/src/lib.rs");
    assert!(executor.contains("pub fn unavailable_builtins(&self)"));
    assert!(executor.contains("Use grep to find the part you need."));
}

#[test]
fn callability_refuses_unavailable_builtins_before_the_selection() {
    let active = read("crates/lca-core/src/active_set.rs");
    assert!(active.contains("unavailable: std::collections::HashSet<&'static str>"));
    assert!(active.contains("pub fn set_unavailable_builtins("));
    let is_active = function_body(&active, "pub fn is_builtin_active(");
    assert!(
        is_active.contains("active.unavailable.contains(name)"),
        "is_builtin_active answers false for an unavailable builtin"
    );
    let callable = read("crates/lca-core/src/registry/callable.rs");
    let body = function_body(&callable, "pub(crate) fn callable(");
    let canonical = body.find("canonical_builtin(name)").expect("canonical");
    let unavailable = body
        .find("is_builtin_unavailable(canonical)")
        .expect("unavailable check");
    let selection = body
        .find("is_builtin_active(canonical)")
        .expect("selection");
    assert!(canonical < unavailable && unavailable < selection);
    assert!(callable.contains("NotInThisBuild"));
    assert!(callable.contains("cannot run here: this build cannot start programs; nothing ran"));
    let agent = read("crates/lca-core/src/lib.rs");
    assert!(agent.contains(".set_unavailable_builtins(tools.unavailable_builtins())"));
}

#[test]
fn every_arboard_call_moved_to_native_clipboard_with_an_off_switch() {
    let clipboard = read("crates/lca-cli/src/tui/native_clipboard.rs");
    for needle in [
        "fn with_clipboard_timeout",
        "pub(super) fn read_text()",
        "pub(super) fn read_image()",
        "pub(super) fn read_files()",
        "pub(super) fn write_text(",
        "arboard::Clipboard::new()",
        "#[cfg(not(any(unix, windows)))]",
    ] {
        assert!(
            clipboard.contains(needle),
            "native_clipboard.rs missing {needle:?}"
        );
    }
    assert!(
        clipboard.matches("None\n}").count() >= 3 && clipboard.contains("-> bool {\n    false\n}"),
        "each reader answers None and the writer false off unix/windows"
    );
    let attach = crate::code_lines(&read("crates/lca-cli/src/tui/attach.rs"));
    assert!(
        !attach.contains("arboard"),
        "attach.rs keeps no arboard calls"
    );
    let hooks = read("crates/lca-cli/src/tui/hooks.rs");
    assert!(hooks.contains("native_clipboard::write_text(text)"));
    let thread_spawns: [(&str, &str); 4] = [
        (
            "crates/lca-tools/src/capabilities/serve_http/mod.rs",
            "pub fn bind(",
        ),
        (
            "crates/lca-tools/src/capabilities/net/oauth.rs",
            "pub fn oauth_begin(",
        ),
        ("crates/lca-tools/src/open.rs", "fn reap_in_background("),
        (
            "crates/lca-tools/src/delegate.rs",
            "async fn parallel_delegate(",
        ),
    ];
    for (rel, signature) in thread_spawns {
        let source = read(rel);
        let start = source.find(signature).expect("item present");
        let before = &source[start.saturating_sub(140)..start];
        assert!(
            before.contains("allow(clippy::disallowed_methods)"),
            "{rel} {signature} must carry the web clippy allowance"
        );
    }
}

#[test]
fn long_searches_yield_and_the_rt_checkpoint_exists() {
    let native = read("crates/lca-tools/src/rt/native.rs");
    assert!(native.contains("pub fn checkpoint() {}"));
    let local = read("crates/lca-tools/src/rt/local.rs");
    let checkpoint = function_body(&local, "pub fn checkpoint()");
    assert!(checkpoint.contains("idle(Duration::ZERO)"));
    let search = read("crates/lca-tools/src/search.rs");
    let keep = function_body(&search, "fn keep_going(");
    assert!(keep.contains("crate::rt::checkpoint();"));
}
