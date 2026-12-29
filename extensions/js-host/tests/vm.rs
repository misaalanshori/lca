//! Gh #192 phase P1 (ADR-0060): the pure VM surface behind `js_probe`'s
//! optional `{"code": "..."}` argument — async body evaluation, output framing,
//! deterministic errors, interrupt/timeout, heap/output/source caps, with no
//! host capability grant.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::{Arc, Mutex};

use js_host::{MANIFEST, MAX_SOURCE_BYTES, TOOL_NAME};
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_protocol::{ToolCall, ToolResult, ToolResultStatus};

const COMPONENT: &[u8] = include_bytes!("../fixtures/component.wasm");
const HOST_FUEL: u64 = 1_000_000_000;
const HOST_MEMORY: usize = 512 * 1024 * 1024;

struct Always;
impl PermissionPrompt for Always {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

fn host(tag: &str) -> ExtHost {
    let root = lca_testkit::scratch_path(&format!("lca-js-host-p1-{tag}"));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["workspace", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).expect("mkdir");
    }
    let roots = ScopeRoots {
        workspace: root.join("workspace"),
        private: root.join("private"),
        home_config: root.join("config"),
        temp: root.join("tmp"),
        state_dir: root.join("data"),
    };
    ExtHost::new(
        ExtensionLimits {
            memory_bytes: HOST_MEMORY,
            fuel_per_call: HOST_FUEL,
            log_limit_bytes: 4096,
            cancel_grace: std::time::Duration::ZERO,
            on_crash: lca_ext_host::OnCrash::Disable,
            exclusive: false,
        },
        Arc::new(HostEnvironment {
            roots,
            prompt: Arc::new(Mutex::new(Always)),
            grant_store: Arc::new(Mutex::new(
                GrantStore::open(&root.join("grants.json")).expect("grant store"),
            )),
            project: root.join("workspace"),
            proposals: None,
            dialogs: lca_permissions::SharedDialogs::default(),
        }),
    )
}

fn call_script(handle: &lca_ext_host::WasmExtension, call_id: &str, code: &str) -> ToolResult {
    let arguments = serde_json::json!({ "code": code }).to_string();
    let call = ToolCall {
        call_id: call_id.to_string(),
        name: TOOL_NAME.to_string(),
        arguments,
        parent_call_id: None,
    };
    handle.execute(&call).expect("the guest answers")
}

fn assert_failed(result: &ToolResult, needle: &str) {
    assert_eq!(
        result.status,
        ToolResultStatus::Error,
        "expected an error result, got: {}",
        result.content
    );
    assert!(
        result.content.starts_with("Script failed\nWall time "),
        "failed scripts keep the framed header: {}",
        result.content
    );
    assert!(
        result.content.contains("Script error:"),
        "failed scripts name the error section: {}",
        result.content
    );
    assert!(
        result.content.contains(needle),
        "expected `{needle}` in:\n{}",
        result.content
    );
}

// Verifies: gh #192 P1 row - a script runs as the body of an async function
// (top-level await/return), `text()` and the returned value are framed as
// numbered text items, `console.*` lands in `<console_output>`, and `exit()`
// ends successfully while ignoring later output.
#[test]
fn a_codemode_script_runs_an_async_body_and_frames_its_output() {
    let mut host = host("framing");
    let handle = host.load(COMPONENT, MANIFEST).expect("loads");

    let result = call_script(
        &handle,
        "async",
        "await Promise.resolve();\ntext('first');\nconsole.log('note', 1, {a: 2});\nconsole.info('i');\nconsole.warn('w');\nconsole.error('e');\nreturn { answer: 42 };",
    );
    assert_eq!(result.status, ToolResultStatus::Ok, "{}", result.content);
    assert!(
        result.content.starts_with("Script completed\nWall time "),
        "{}",
        result.content
    );
    assert!(result.content.contains("Output:\n"), "{}", result.content);
    assert!(
        result
            .content
            .contains("==> text 1/2 <==\nfirst\n==> text 2/2 <==\n{\"answer\":42}"),
        "{}",
        result.content
    );
    assert!(
        result
            .content
            .ends_with("<console_output>\nnote 1 {\"a\":2}\ni\nw\ne\n</console_output>"),
        "{}",
        result.content
    );

    let single = call_script(&handle, "single", "return 'only';");
    assert_eq!(single.status, ToolResultStatus::Ok, "{}", single.content);
    assert!(
        single.content.ends_with("Output:\nonly"),
        "one text item has no text N/M header: {}",
        single.content
    );

    let exited = call_script(&handle, "exit", "text('before'); exit(); text('after');");
    assert_eq!(exited.status, ToolResultStatus::Ok, "{}", exited.content);
    assert!(
        exited.content.ends_with("Output:\nbefore"),
        "{}",
        exited.content
    );
    assert!(!exited.content.contains("after"), "{}", exited.content);
    assert_eq!(handle.denial_count(), 0);
}

// Verifies: gh #192 P1 row - an infinite loop is interrupted inside QuickJS
// within the `timeout_ms` budget, returns a framed timed-out error result
// below the host fuel trap (the extension stays loaded and the next call
// succeeds), with the measured fuel recorded.
#[test]
fn an_infinite_loop_is_interrupted_and_leaves_js_host_loaded() {
    let mut host = host("timeout");
    let handle = host.load(COMPONENT, MANIFEST).expect("loads");
    let started = std::time::Instant::now();
    let timed_out = call_script(
        &handle,
        "loop",
        "// @options: {\"timeout_ms\": 50}\nwhile (true) {}",
    );
    let elapsed = started.elapsed();
    assert_failed(
        &timed_out,
        "Script timed out: Execution timed out after 50 ms",
    );
    let fuel = handle
        .last_call_fuel()
        .expect("the interrupted call reports its fuel");
    assert!(
        fuel > 0 && fuel < HOST_FUEL,
        "in-VM interrupt fired before the host fuel trap: {fuel} < {HOST_FUEL}"
    );
    assert!(
        elapsed < std::time::Duration::from_secs(5),
        "the 50 ms timeout returns promptly, took {elapsed:?}"
    );
    assert!(handle.is_enabled(), "timeout must not disable js-host");
    assert_eq!(handle.denial_count(), 0);

    let default_loop = call_script(&handle, "default-loop", "while (true) {}");
    assert_failed(&default_loop, "Script timed out:");
    assert!(
        default_loop.content.contains("CPU budget"),
        "the default 300 s timeout is guarded by the measured CPU budget: {}",
        default_loop.content
    );
    let default_fuel = handle
        .last_call_fuel()
        .expect("the CPU-budget call reports its fuel");
    assert!(
        default_fuel < HOST_FUEL,
        "the default infinite loop stays below the host fuel trap: {default_fuel} < {HOST_FUEL}"
    );
    assert!(
        handle.is_enabled(),
        "the default loop must not disable js-host"
    );

    let after = call_script(&handle, "after", "return 'alive';");
    assert_eq!(after.status, ToolResultStatus::Ok, "{}", after.content);
    assert!(
        after.content.ends_with("Output:\nalive"),
        "{}",
        after.content
    );
}

// Verifies: gh #192 P1 row - a heap-filling script hits the 256 MiB QuickJS
// limit inside the script (reported as a structured error result, not a guest
// trap), and js-host remains loaded and callable.
#[test]
fn the_vm_memory_limit_fails_inside_the_script_as_an_error() {
    let mut host = host("memory");
    let handle = host.load(COMPONENT, MANIFEST).expect("loads");
    let result = call_script(
        &handle,
        "memory",
        "// @options: {\"timeout_ms\": 30000}\nlet s = 'x'.repeat(300 * 1024 * 1024);",
    );
    assert_failed(&result, "out of memory");
    assert!(
        handle.is_enabled(),
        "heap limit must not trap/disable js-host"
    );
    let after = call_script(&handle, "after-memory", "return 'still here';");
    assert_eq!(after.status, ToolResultStatus::Ok, "{}", after.content);
    assert!(
        after.content.ends_with("Output:\nstill here"),
        "{}",
        after.content
    );
}

// Verifies: gh #192 P1 row - oversize source is refused by name, the output
// caps (16 Mi chars / 100k items) refuse past the limit, the model-facing text
// budget keeps head+tail with a marker, and invalid/oversize `@options` are
// refused by field name.
#[test]
fn the_output_and_source_caps_refuse_by_name() {
    let mut host = host("caps");
    let handle = host.load(COMPONENT, MANIFEST).expect("loads");

    let over_source = format!("return 1; //{}", "x".repeat(MAX_SOURCE_BYTES));
    let source_result = call_script(&handle, "source-cap", &over_source);
    assert_failed(&source_result, "maximum is 262144 bytes");

    let output_result = call_script(
        &handle,
        "output-cap",
        "text('x'.repeat(16 * 1024 * 1024 + 1));",
    );
    assert_failed(&output_result, "script output exceeded the limit");
    assert!(
        output_result
            .content
            .contains("16777216 characters or 100000"),
        "{}",
        output_result.content
    );

    let budget_result = call_script(
        &handle,
        "budget",
        "// @options: {\"max_output_tokens\": 8}\ntext('START' + 'x'.repeat(200) + 'END');",
    );
    assert_eq!(
        budget_result.status,
        ToolResultStatus::Ok,
        "{}",
        budget_result.content
    );
    assert!(
        budget_result.content.contains("Warning: truncated output"),
        "{}",
        budget_result.content
    );
    assert!(
        budget_result.content.contains("tokens truncated"),
        "{}",
        budget_result.content
    );
    assert!(
        budget_result.content.contains("START"),
        "{}",
        budget_result.content
    );
    assert!(
        budget_result.content.contains("END"),
        "{}",
        budget_result.content
    );
    assert!(
        budget_result.content.len() < 400,
        "the model budget bounds the text: {} bytes",
        budget_result.content.len()
    );

    for (id, code, needle) in [
        ("bad-json", "// @options: {nope\nreturn 1;", "valid JSON"),
        (
            "negative-timeout",
            "// @options: {\"timeout_ms\": -1}\nreturn 1;",
            "timeout_ms",
        ),
        (
            "oversize-timeout",
            "// @options: {\"timeout_ms\": 2147483648}\nreturn 1;",
            "timeout_ms",
        ),
        (
            "unknown-key",
            "// @options: {\"unexpected\": 1}\nreturn 1;",
            "only supports",
        ),
        (
            "oversize-tokens",
            "// @options: {\"max_output_tokens\": 9007199254740992}\nreturn 1;",
            "max_output_tokens",
        ),
        (
            "misplaced",
            "return 1;\n// @options: {\"timeout_ms\": 10}",
            "first line",
        ),
    ] {
        let refused = call_script(&handle, id, code);
        assert_failed(&refused, needle);
    }
    assert!(handle.is_enabled(), "cap refusals must not disable js-host");
}

// Verifies: gh #192 P1 row - syntax errors, thrown values, rejected promises,
// non-serialisable returns and a promise that can never settle become
// structured error results with partial framing; the extension never unloads
// and a later call succeeds.
#[test]
fn a_script_error_returns_a_structured_error_and_never_unloads_the_extension() {
    let mut host = host("errors");
    let handle = host.load(COMPONENT, MANIFEST).expect("loads");
    for (id, code, needle) in [
        ("syntax", "let = ;", "SyntaxError"),
        (
            "throw",
            "text('before'); throw new Error('boom');",
            "Error: boom",
        ),
        (
            "reject",
            "await Promise.reject(new Error('rejected'));",
            "Error: rejected",
        ),
        (
            "cyclic",
            "const a = {}; a.self = a; return a;",
            "not JSON-serializable",
        ),
        (
            "stalled",
            "await new Promise(() => {});",
            "promise that can never settle",
        ),
    ] {
        let result = call_script(&handle, id, code);
        assert_failed(&result, needle);
        assert!(
            handle.is_enabled(),
            "script error `{id}` must not unload js-host"
        );
    }
    let throw_result = call_script(
        &handle,
        "partial",
        "text('before'); throw new Error('boom');",
    );
    assert_failed(&throw_result, "Error: boom");
    assert!(
        throw_result.content.contains("before"),
        "partial output survives a failure: {}",
        throw_result.content
    );

    let after = call_script(&handle, "after-errors", "return 'ok';");
    assert_eq!(after.status, ToolResultStatus::Ok, "{}", after.content);
    assert!(after.content.ends_with("Output:\nok"), "{}", after.content);
    assert_eq!(handle.denial_count(), 0);
}
