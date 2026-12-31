//! Gh #688: one place that knows how to wait (`lca_tools::rt`), the
//! single-thread executor, the moved call sites, and the web-test wiring.
//! The behavioural rows live in `lca-tools` (`rt::local`, `rt::fs`,
//! `rt::native`, `web_backend`), `lca-core` (`provider_settings`), `lca-sdk`
//! (`embed`, `wasip2_turn`), `tests/regressions/476-*` and `547-*`; this file
//! pins the shape that keeps the wasm path free of Tokio waiters.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

fn read(rel: &str) -> String {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(root.join(rel)).unwrap_or_else(|err| panic!("read {rel}: {err}"))
}

fn block_of<'a>(source: &'a str, signature: &str) -> &'a str {
    let start = source
        .find(signature)
        .unwrap_or_else(|| panic!("{signature} is present"));
    let rest = &source[start..];
    let mut offset = 0usize;
    for line in rest.split_inclusive('\n') {
        if offset > 0 && line.trim_end() == "}" {
            return &rest[..offset];
        }
        offset += line.len();
    }
    rest
}

#[test]
fn rt_selects_native_and_local_without_wasm_code_in_local() {
    let module = read("crates/lca-tools/src/rt/mod.rs");
    for needle in [
        "pub const MAX_IDLE",
        "pub trait IdleWait",
        "pub struct Elapsed",
        "pub struct WorkPanicked",
        "pub struct Blocking<T>",
        "pub mod fs;",
        "pub mod local;",
    ] {
        assert!(module.contains(needle), "rt/mod.rs is missing {needle:?}");
    }
    assert!(
        module.contains("#[cfg(not(target_arch = \"wasm32\"))]\nmod native;")
            && module.contains("pub use native::{block_on, blocking, checkpoint, sleep, timeout};"),
        "natively rt re-exports native"
    );
    assert!(
        module.contains("pub use local::{\n    LocalTask, block_on, blocking, checkpoint, install_idle, sleep, spawn_local, timeout,\n};"),
        "on wasm rt re-exports local, including install_idle and spawn_local"
    );
    let lib = read("crates/lca-tools/src/lib.rs");
    assert!(lib.contains("\npub mod rt;"), "rt is a public module");
    let local = read("crates/lca-tools/src/rt/local.rs");
    assert!(
        !local.contains("target_arch = \"wasm32\""),
        "rt/local.rs is compiled on every target with no wasm-only code"
    );
    assert!(
        !local.contains("tokio::"),
        "the single-thread executor does not depend on Tokio"
    );
    let fs = read("crates/lca-tools/src/rt/fs.rs");
    for needle in [
        "pub async fn read",
        "pub async fn read_to_string",
        "pub async fn create_dir_all",
        "pub async fn try_exists",
        "pub async fn metadata",
        "pub async fn read_dir",
        "pub async fn create_new",
        "pub struct DirItem",
    ] {
        assert!(fs.contains(needle), "rt/fs.rs is missing {needle:?}");
    }
    assert!(fs.contains("std::fs") && fs.contains("tokio::fs"));
}

#[test]
fn the_executor_rows_cover_the_rules_they_pin() {
    let local = read("crates/lca-tools/src/rt/local.rs");
    for row in [
        "a_nested_block_on_finishes_inside_a_poll",
        "a_task_waiting_on_the_stack_is_not_polled_again",
        "other_tasks_run_while_one_waits_synchronously",
        "a_self_waking_future_still_lets_events_in",
        "a_dropped_sleep_leaves_no_timer",
        "the_wait_is_never_longer_than_the_next_timer",
        "a_wait_that_nothing_can_end_panics_by_name",
        "blocking_runs_inline_at_the_first_poll",
    ] {
        assert!(local.contains(row), "rt/local.rs is missing the row {row}");
    }
    assert!(
        local.contains("panic!(\"nothing can wake this future\")"),
        "rule 5 names itself"
    );
    let native = read("crates/lca-tools/src/rt/native.rs");
    for row in [
        "native_timeout_reports_elapsed",
        "native_blocking_maps_a_panic_to_work_panicked",
        "native_sleep_finishes_within_a_timeout",
    ] {
        assert!(
            native.contains(row),
            "rt/native.rs is missing the row {row}"
        );
    }
    let fs = read("crates/lca-tools/src/rt/fs.rs");
    assert!(
        fs.contains("create_new_reports_whether_it_created_the_file"),
        "rt/fs.rs has its native row"
    );
}

#[test]
fn the_turn_path_uses_rt_instead_of_tokio_waiters() {
    let forbidden = [
        "tokio::fs::",
        "tokio::time::timeout(",
        "tokio::time::sleep(",
        "tokio::task::spawn_blocking",
        "Handle::block_on",
    ];
    let files = [
        "crates/lca-tools/src/bridge.rs",
        "crates/lca-tools/src/skills.rs",
        "crates/lca-tools/src/capabilities/net/mod.rs",
        "crates/lca-core/src/assemble/attachments.rs",
        "crates/lca-core/src/instructions.rs",
        "crates/lca-core/src/turn/stream.rs",
        "crates/lca-core/src/turn/stream/guard.rs",
        "crates/lca-core/src/turn/execute.rs",
        "crates/lca-core/src/ext_provider.rs",
        "crates/lca-registry/src/http.rs",
        "crates/lca-registry/src/oci.rs",
    ];
    for rel in files {
        let source = read(rel);
        let code = crate::code_lines(&source);
        for needle in forbidden {
            assert!(
                !code.contains(needle),
                "{rel} still calls {needle}; route it through lca_tools::rt"
            );
        }
    }
    let capabilities = read("crates/lca-tools/src/capabilities/mod.rs");
    let drive = block_of(&capabilities, "pub(super) fn drive<");
    assert!(drive.contains("crate::rt::block_on(future)"));
    assert_eq!(drive.matches("block_on(").count(), 1);
    let checkpoints = read("crates/lca-core/src/turn/mod.rs");
    assert!(
        checkpoints.matches("lca_tools::rt::checkpoint();").count() >= 2,
        "turn_rounds calls checkpoint at the loop top and after each tool call"
    );
    let bridge = read("crates/lca-tools/src/bridge.rs");
    assert!(bridge.contains("crate::rt::blocking("));
    let search = read("crates/lca-tools/src/search.rs");
    assert!(search.contains("crate::rt::blocking("));
    let sdk = read("crates/lca-sdk/src/lib.rs");
    assert!(sdk.contains("lca_tools::default_ops()"));
    assert!(sdk.contains("pub fn with_tool_ops("));
    let ops = read("crates/lca-tools/src/ops.rs");
    assert!(ops.contains("pub fn set_ops("));
}

#[test]
fn the_web_gate_and_test_runner_carry_the_ported_crates_and_rows() {
    let crates = read("scripts/web-crates.txt");
    let names: Vec<&str> = crates
        .lines()
        .filter_map(|line| line.split('#').next())
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .flat_map(|line| line.split_whitespace().next())
        .collect();
    for name in ["lca-tools", "lca-core", "lca-registry", "lca-sdk"] {
        assert!(names.contains(&name), "scripts/web-crates.txt has {name}");
    }
    let script = read("scripts/web-test.sh");
    assert!(
        script.contains("web_test -p lca-tools --test web_backend")
            && script.contains("web_test -p lca-sdk --test wasip2_turn"),
        "web-test.sh runs the web_backend and wasip2_turn targets"
    );
    let clippy = read("ci/web/clippy.toml");
    for path in [
        "tokio::task::block_in_place",
        "tokio::runtime::Runtime::new",
        "tokio::runtime::Handle::block_on",
        "tokio::time::interval_at",
        "tokio::sync::mpsc::Receiver::blocking_recv",
        "tokio::sync::mpsc::UnboundedReceiver::blocking_recv",
        "tokio::sync::oneshot::Receiver::blocking_recv",
    ] {
        assert!(
            clippy.contains(&format!("path = \"{path}\"")),
            "ci/web/clippy.toml must refuse {path}"
        );
    }
    let turn = read("crates/lca-sdk/tests/wasip2_turn.rs");
    for row in [
        "a_scripted_turn_writes_reads_and_answers",
        "a_cancel_during_a_pause_ends_the_turn_and_the_next_prompt_runs",
        "a_denied_write_outside_the_workspace_is_recorded",
        "an_always_answer_is_saved_and_reloaded",
        "a_compaction_that_completes_synchronously_inside_the_turn_finishes",
        "a_retry_waits_for_its_backoff",
        "a_guard_that_never_answers_fails_open_after_its_deadline",
        "glob_and_grep_respect_a_gitignore",
        "a_resumed_session_sends_the_earlier_turns",
    ] {
        assert!(turn.contains(row), "wasip2_turn.rs is missing {row}");
    }
}

#[test]
fn the_docs_record_the_rt_runtime_and_its_tests() {
    let adr = read("docs/adr/0014-async-execution-model.md");
    assert!(
        adr.contains("## Annotation, 2026-12-31 (gh #688)") && adr.contains("lca_tools::rt"),
        "ADR-0014 carries the dated #688 annotation"
    );
    let notes = read("docs/platform-notes.md");
    assert!(
        notes.contains("**The single-thread turn runtime (gh #688).**")
            && notes.contains("rt/local.rs")
            && notes.contains("nothing can wake this future"),
        "docs/platform-notes.md describes the rt runtime"
    );
    let plan = read("docs/testing-plan.md");
    assert!(
        plan.contains("**The single-thread turn (gh #688).**") && plan.contains("wasip2_turn.rs"),
        "docs/testing-plan.md section 13 names the wasip2 turn rows"
    );
    let backlog = read("docs/backlog-state.md");
    assert!(
        backlog.contains("## #688 — run one whole turn on a single-thread runtime"),
        "docs/backlog-state.md has the #688 section"
    );
    let changelog = read("CHANGELOG.md");
    assert!(
        changelog
            .contains("**One whole turn runs on a single-thread runtime, proven under wasmtime on"),
        "CHANGELOG.md carries the #688 entry"
    );
}
