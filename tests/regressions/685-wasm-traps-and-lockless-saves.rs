//! Gh #685: std calls that compile on `wasm32-wasip2` and trap at run time are
//! not used in production, the temp-name helpers use `instance_id`, the grant
//! store saves without file locks, the portable tests run under wasmtime, and
//! the clippy guard refuses new calls.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
    let path = root().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {path:?}: {err}"))
}

const DISALLOWED: &[&str] = &[
    "std::process::id",
    "std::env::temp_dir",
    "std::thread::spawn",
    "std::thread::scope",
    "std::thread::Builder::spawn",
    "std::sync::Condvar::wait",
    "std::sync::Condvar::wait_while",
    "std::sync::mpsc::Receiver::recv",
    "std::sync::mpsc::Receiver::recv_timeout",
    "std::fs::File::lock",
    "std::fs::File::try_lock",
    "tokio::spawn",
    "tokio::task::spawn_blocking",
    "tokio::time::sleep",
    "tokio::time::sleep_until",
    "tokio::time::timeout",
    "tokio::time::timeout_at",
    "tokio::time::interval",
    "tokio::runtime::Builder::build",
    "tokio::runtime::Handle::current",
];

#[test]
fn the_web_guard_lists_every_call_that_compiles_and_traps_on_wasm() {
    let config = read("ci/web/clippy.toml");
    for path in DISALLOWED {
        assert!(
            config.contains(&format!("path = \"{path}\"")),
            "ci/web/clippy.toml must refuse {path}"
        );
    }
    assert!(
        config.contains("traps on wasm; use lca_protocol::instance_id")
            && config.contains("traps on wasm; use lca_protocol::temp_root"),
        "the guard must name the replacement helpers"
    );
    let script = read("scripts/web-check.sh");
    assert!(
        script.contains("CLIPPY_CONF_DIR=\"$PWD/ci/web\"")
            && script.contains("-D clippy::disallowed_methods")
            && script.contains("--no-deps"),
        "web-check.sh must run clippy with the web configuration:\n{script}"
    );
}

#[test]
fn the_portable_crates_run_their_own_tests_on_wasip2_under_wasmtime() {
    let script_path = root().join("scripts/web-test.sh");
    assert!(script_path.is_file(), "scripts/web-test.sh must exist");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&script_path)
            .expect("stat web-test.sh")
            .permissions()
            .mode();
        assert_ne!(mode & 0o111, 0, "scripts/web-test.sh must be executable");
    }
    let script = std::fs::read_to_string(&script_path).expect("read web-test.sh");
    for needle in [
        "Linux|Darwin",
        "--run",
        "--dir \"$scratch::/\"",
        "--dir \"$root::$root\"",
        "CARGO_TARGET_WASM32_WASIP2_RUNNER",
        "--nocapture",
        "--locked",
        "--target wasm32-wasip2",
        "-p lca-protocol",
        "-p lca-config",
        "-p lca-debug",
        "-p lca-permissions",
        "-p lca-provider",
        "-p lca-session",
        "-p lca-wire-openai",
        "-p lca-wire-anthropic",
    ] {
        assert!(
            script.contains(needle),
            "scripts/web-test.sh is missing {needle:?}:\n{script}"
        );
    }

    let workflow = read(".github/workflows/ci.yml");
    let mut in_job = false;
    let mut job = String::new();
    for line in workflow.lines() {
        if line == "  web-check:" {
            in_job = true;
            job.push_str(line);
            job.push('\n');
        } else if in_job {
            if line.is_empty() || line.starts_with("    ") {
                job.push_str(line);
                job.push('\n');
            } else {
                break;
            }
        }
    }
    assert!(
        job.contains("timeout-minutes: 45"),
        "web-check must allow 45 minutes:\n{job}"
    );
    for needle in [
        "tool: wasmtime@50.0.5",
        "bash scripts/web-test.sh",
        "bash scripts/web-check.sh",
    ] {
        assert!(
            job.contains(needle),
            "web-check job is missing {needle:?}:\n{job}"
        );
    }
}

#[test]
fn portable_temp_names_use_the_instance_helper_not_process_id() {
    for rel in [
        "crates/lca-permissions/src/private_file.rs",
        "crates/lca-session/src/store/lines.rs",
        "crates/lca-tools/src/capabilities/store.rs",
    ] {
        let code = crate::code_lines(&read(rel));
        assert!(
            code.contains("lca_protocol::instance_id()"),
            "{rel} must name temp files with the instance helper"
        );
        assert!(
            !code.contains("std::process::id()"),
            "{rel} must not call std::process::id()"
        );
    }
}

#[test]
fn a_grant_store_ignores_an_unsupported_file_lock() {
    let store = crate::code_lines(&read("crates/lca-permissions/src/store.rs"));
    assert!(
        store.contains("if source.kind() == std::io::ErrorKind::Unsupported")
            && store.contains("return Ok(file);"),
        "GrantStore::lock_store must save without a lock when try_lock answers Unsupported"
    );
    let git = crate::code_lines(&read("crates/lca-registry/src/git.rs"));
    assert!(
        git.contains("git sources need the git program, which the web build cannot run"),
        "a git source on wasm must be refused by that exact name"
    );
}

#[test]
fn the_docs_and_changelog_name_the_wasm_tests_and_the_lockless_save() {
    let plan = read("docs/testing-plan.md");
    assert!(
        plan.contains(
            "The same job runs the portable crates' own tests on `wasm32-wasip2` under wasmtime (`scripts/web-test.sh`), because calls that type-check can still trap. A row that needs a thread, a child process or a file lock is ignored there and says which. `ci/web/clippy.toml` refuses calls that compile and then trap."
        ),
        "docs/testing-plan.md section 13 must describe web-test.sh and the guard"
    );
    let notes = read("docs/platform-notes.md");
    assert!(
        notes.contains("lca_protocol::instance_id()")
            && notes.contains("lca_protocol::temp_root()")
            && notes.contains("scripts/web-test.sh"),
        "docs/platform-notes.md must describe the wasm-safe helpers and tests"
    );
    let changelog = read("CHANGELOG.md");
    assert!(
        changelog.contains(
            "A permission grant is saved on a file system without file locks, such as some network mounts. Before, every save there failed (gh #685)."
        ),
        "CHANGELOG.md must carry the gh #685 Fixed entry"
    );
}
