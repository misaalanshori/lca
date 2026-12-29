//! Gh #4: the additive `lca:host/clock` interface (always granted, like `log`).
//!
//! The clock is the guest-facing wall clock Unix epoch milliseconds. The two
//! rows here pin its two obligations: the committed time-aware component reads
//! the host's real epoch milliseconds through the import, and a guest built
//! before the import existed still links and answers its hooks.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::{Arc, Mutex};

use lca_ext_abi::ExtensionDispatch as _;
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};

const TIME_AWARE: &[u8] = include_bytes!("../../../extensions/time-aware/fixtures/component.wasm");
const TIME_AWARE_MANIFEST: &str = include_str!("../../../extensions/time-aware/extension.toml");

/// The `conformance` component frozen at `dfdebae0`, before the clock import.
const PRE_CLOCK: &[u8] =
    include_bytes!("../../../tests/data/pre-clock/conformance-tool-world.wasm");
const CONFORMANCE_MANIFEST: &str = include_str!("../../../extensions/conformance/extension.toml");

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
    let root = lca_testkit::scratch_path(&format!("lca-clock-4-{tag}"));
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
        fuel_per_call: 100_000_000,
        log_limit_bytes: 4096,
        cancel_grace: std::time::Duration::ZERO,
        on_crash: lca_ext_host::OnCrash::Disable,
        exclusive: false,
    }
}

/// Parse the `YYYY-MM-DD HH:MM:SS UTC` following `Time is ` into epoch seconds.
fn parse_notice_seconds(replacement: &str) -> i64 {
    let date = replacement
        .split("Time is ")
        .nth(1)
        .expect("the replacement carries a time notice");
    let year: i64 = date[0..4].parse().expect("year");
    let month: u32 = date[5..7].parse().expect("month");
    let day: u32 = date[8..10].parse().expect("day");
    let hour: i64 = date[11..13].parse().expect("hour");
    let minute: i64 = date[14..16].parse().expect("minute");
    let second: i64 = date[17..19].parse().expect("second");
    assert_eq!(&date[20..23], "UTC", "the notice names UTC");
    let adjusted = if month <= 2 { year - 1 } else { year };
    let era = adjusted.div_euclid(400);
    let yoe = adjusted.rem_euclid(400);
    let month = month as i64;
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    days * 86_400 + hour * 3_600 + minute * 60 + second
}

fn system_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock")
        .as_secs() as i64
}

// Verifies: gh #4 - `lca:host/clock.now-ms` returns the host's epoch
// milliseconds, and the time-aware guest's notice is stamped from it.
#[test]
fn the_clock_interface_returns_host_epoch_milliseconds() {
    let mut host = ExtHost::new(limits(), env("epoch"));
    let extension = host
        .load(TIME_AWARE, TIME_AWARE_MANIFEST)
        .expect("the time-aware component links");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let replacement = extension
            .on_message_end("assistant", "probe")
            .await
            .expect("message-end hook")
            .expect("the notice is appended");
        assert!(replacement.starts_with("probe"), "{replacement:?}");
        let stamped = parse_notice_seconds(&replacement);
        let now = system_seconds();
        assert!(
            (now - stamped).abs() <= 120,
            "the guest's clock reading is the host's epoch time: {replacement:?} vs now {now}"
        );
    });
}

// Verifies: gh #4 - adding the clock import to the hooks, hooks-message and
// hooks-tool-result worlds is additive: a component built before the import
// existed still links against the new host and its hooks answer.
#[test]
fn a_guest_built_without_the_clock_import_still_links() {
    let mut host = ExtHost::new(limits(), env("pre-clock"));
    let extension = host
        .load(PRE_CLOCK, CONFORMANCE_MANIFEST)
        .expect("the pre-clock component still links");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        // hooks-message (old import set) still redacts its marker.
        let replacement = extension
            .on_message_end("assistant", "a conformance-secret value")
            .await
            .expect("message-end hook")
            .expect("the pre-clock guest still answers");
        assert!(
            replacement.contains("conformance-redacted"),
            "{replacement}"
        );
        // The witness was refreshed against the current WIT on gh #192 P2
        // (adding `tool-result.images` invalidated old typed exports); it still
        // maps no `lca:host/clock` import, so the additivity claim holds.
        let call = lca_protocol::ToolCall {
            call_id: "probe".to_string(),
            name: "probe-deny-me".to_string(),
            arguments: "{}".to_string(),
            parent_call_id: None,
        };
        let action = extension
            .on_pre_tool_use(&call)
            .await
            .expect("pre-tool hook");
        assert_eq!(
            action,
            lca_protocol::HookAction::Deny("conformance policy denied this tool".to_string())
        );
    });
}
