//! Rows for the time-aware extension (gh #4): the deterministic logic over a
//! scripted host (fixed clock, in-memory state bag, scripted session id), plus
//! the committed WASM component driven through the three real hook worlds.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use lca_ext_abi::ExtensionDispatch;

use time_aware::{
    Host, MAX_TOOL_STARTS, format_datetime_utc, humanize_elapsed, last_message_key, message_notice,
    record_tool_start, session_start_key, tool_result_content, tool_start_key,
};

/// Unix epoch milliseconds for 2023-11-14 22:13:20 UTC.
const T0: u64 = 1_700_000_000_000;

/// A scripted host: a clock the test advances, an in-memory state bag, and a
/// session id the test can switch. Failures are injectable.
struct FakeHost {
    now: Cell<u64>,
    state: RefCell<BTreeMap<String, Vec<u8>>>,
    session: RefCell<Option<String>>,
    fail_write: Cell<bool>,
    fail_delete: Cell<bool>,
    fail_keys: Cell<bool>,
}

impl FakeHost {
    fn new(now: u64, session: Option<&str>) -> FakeHost {
        FakeHost {
            now: Cell::new(now),
            state: RefCell::new(BTreeMap::new()),
            session: RefCell::new(session.map(str::to_string)),
            fail_write: Cell::new(false),
            fail_delete: Cell::new(false),
            fail_keys: Cell::new(false),
        }
    }

    fn set_now(&self, now: u64) {
        self.now.set(now);
    }

    fn set_session(&self, session: Option<&str>) {
        *self.session.borrow_mut() = session.map(str::to_string);
    }

    fn has_key(&self, key: &str) -> bool {
        self.state.borrow().contains_key(key)
    }
}

impl Host for FakeHost {
    fn now_ms(&self) -> u64 {
        self.now.get()
    }

    fn state_read(&self, key: &str) -> Option<Vec<u8>> {
        self.state.borrow().get(key).cloned()
    }

    fn state_write(&self, key: &str, value: &[u8]) -> Result<(), String> {
        if self.fail_write.get() {
            return Err("simulated write failure".to_string());
        }
        self.state
            .borrow_mut()
            .insert(key.to_string(), value.to_vec());
        Ok(())
    }

    fn state_delete(&self, key: &str) -> Result<(), String> {
        if self.fail_delete.get() {
            return Err("simulated delete failure".to_string());
        }
        self.state.borrow_mut().remove(key);
        Ok(())
    }

    fn state_keys(&self) -> Result<Vec<String>, String> {
        if self.fail_keys.get() {
            return Err("simulated list failure".to_string());
        }
        Ok(self.state.borrow().keys().cloned().collect())
    }

    fn session_id(&self) -> Option<String> {
        self.session.borrow().clone()
    }
}

// ---------------------------------------------------------------------------
// Formatting helpers
// ---------------------------------------------------------------------------

// Verifies: the UTC timestamp is civil-correct across epoch, a known date and
// a leap day (the conversion is a tiny in-guest algorithm, no external crate).
#[test]
fn utc_timestamps_format_correctly() {
    assert_eq!(format_datetime_utc(0), "1970-01-01 00:00:00 UTC");
    assert_eq!(format_datetime_utc(T0), "2023-11-14 22:13:20 UTC");
    assert_eq!(
        format_datetime_utc(1_709_164_800_000),
        "2024-02-29 00:00:00 UTC"
    );
}

// Verifies: elapsed durations humanize to the compact notice vocabulary.
#[test]
fn elapsed_durations_humanize_compactly() {
    assert_eq!(humanize_elapsed(0), "0s");
    assert_eq!(humanize_elapsed(1_500), "1s");
    assert_eq!(humanize_elapsed(45_000), "45s");
    assert_eq!(humanize_elapsed(120_000), "2m");
    assert_eq!(humanize_elapsed(125_000), "2m 5s");
    assert_eq!(humanize_elapsed(3_600_000), "1h");
    assert_eq!(humanize_elapsed(3_780_000), "1h 3m");
    assert_eq!(humanize_elapsed(90_000_000), "1d 1h");
}

// ---------------------------------------------------------------------------
// Message notice
// ---------------------------------------------------------------------------

// Verifies: a finalized message's original text is an exact byte prefix of the
// replacement, and the notice has the required shape.
#[test]
fn a_finalized_message_gets_its_time_notice_appended_at_the_end() {
    let host = FakeHost::new(T0, Some("session-1"));
    let original = "First line\nsecond line\n";
    let replacement = message_notice(&host, "assistant", original).expect("replacement");

    assert!(
        replacement.starts_with(original),
        "the original text must be a byte prefix: {replacement:?}"
    );
    assert_eq!(
        replacement,
        "First line\nsecond line\n\n\nTime is 2023-11-14 22:13:20 UTC \
         (0s since session started, 0s since previous message)"
    );
    assert_eq!(
        &replacement[..original.len()],
        original,
        "the prefix is byte-for-byte the original"
    );
}

// Verifies: the notice names elapsed time since session start and since the
// previous message from a fixed clock sequence, and advances the previous
// message timestamp each time.
#[test]
fn the_notice_names_elapsed_since_session_start_and_previous_message() {
    let host = FakeHost::new(T0, Some("session-1"));

    let first = message_notice(&host, "user", "one").expect("first");
    assert!(
        first.ends_with(
            "Time is 2023-11-14 22:13:20 UTC (0s since session started, 0s since previous message)"
        ),
        "{first}"
    );

    host.set_now(T0 + 45_000);
    let second = message_notice(&host, "assistant", "two").expect("second");
    assert!(
        second.ends_with("Time is 2023-11-14 22:14:05 UTC (45s since session started, 45s since previous message)"),
        "{second}"
    );

    host.set_now(T0 + 125_000);
    let third = message_notice(&host, "user", "three").expect("third");
    assert!(
        third.ends_with("Time is 2023-11-14 22:15:25 UTC (2m 5s since session started, 1m 20s since previous message)"),
        "{third}"
    );

    host.set_now(T0 + 3_780_000);
    let fourth = message_notice(&host, "assistant", "four").expect("fourth");
    assert!(
        fourth.ends_with("Time is 2023-11-14 23:16:20 UTC (1h 3m since session started, 1h since previous message)"),
        "{fourth}"
    );
}

// Verifies: the session's state is keyed per session id, so two sessions do
// not share elapsed arithmetic, and a host without a session falls back to one
// documented key.
#[test]
fn state_is_keyed_per_session_so_two_sessions_do_not_share_elapsed() {
    let host = FakeHost::new(T0, Some("session-a"));
    message_notice(&host, "assistant", "a1").expect("a1");
    host.set_now(T0 + 10_000);
    let a2 = message_notice(&host, "assistant", "a2").expect("a2");
    assert!(
        a2.ends_with("(10s since session started, 10s since previous message)"),
        "{a2}"
    );

    // A different session starts its own clock at its own first sight.
    host.set_session(Some("session-b"));
    host.set_now(T0 + 20_000);
    let b1 = message_notice(&host, "assistant", "b1").expect("b1");
    assert!(
        b1.ends_with("(0s since session started, 0s since previous message)"),
        "session B must not inherit A's elapsed time: {b1}"
    );

    // Back to session A: its previous timestamp is still t0 + 10s.
    host.set_session(Some("session-a"));
    host.set_now(T0 + 50_000);
    let a3 = message_notice(&host, "assistant", "a3").expect("a3");
    assert!(
        a3.ends_with("(50s since session started, 40s since previous message)"),
        "{a3}"
    );

    assert_ne!(
        session_start_key(Some("session-a")),
        session_start_key(Some("session-b")),
        "two sessions must not share a state key"
    );
    assert_ne!(
        last_message_key(Some("session-a")),
        last_message_key(Some("session-b"))
    );

    // No session attached: one fallback key set, documented as `none`.
    let fallback = FakeHost::new(T0, None);
    message_notice(&fallback, "assistant", "f1").expect("f1");
    fallback.set_now(T0 + 7_000);
    let f2 = message_notice(&fallback, "assistant", "f2").expect("f2");
    assert!(
        f2.ends_with("(7s since session started, 7s since previous message)"),
        "{f2}"
    );
    assert!(
        fallback.has_key("ta.session.none"),
        "the documented fallback key"
    );
}

// Verifies: a tool-result role is left to the tool-duration notice, so a tool
// result never carries two notices from this extension.
#[test]
fn a_tool_result_role_gets_no_second_time_notice() {
    let host = FakeHost::new(T0, Some("session-1"));
    assert!(message_notice(&host, "tool-result", "already stamped").is_none());
    assert!(
        !host.has_key(&session_start_key(Some("session-1"))),
        "a skipped role does not advance message state"
    );
}

// ---------------------------------------------------------------------------
// Tool duration notice
// ---------------------------------------------------------------------------

// Verifies: pre-tool-use's start entry becomes a duration and finish time on
// the tool result, the content prefix is intact, and the start entry is
// consumed.
#[test]
fn a_tool_result_gets_its_duration_and_finish_time_appended() {
    let host = FakeHost::new(T0, Some("session-1"));
    let call_id = "call/with|odd:chars";
    let key = tool_start_key(Some("session-1"), call_id);

    assert!(record_tool_start(&host, call_id), "the start is recorded");
    assert!(host.has_key(&key), "the start entry is in the state bag");

    host.set_now(T0 + 5_000);
    let original = "exit 0\nfile listing\n";
    let patch = tool_result_content(&host, call_id, Some(original)).expect("patch");

    assert!(
        patch.starts_with(original),
        "the original content must be an exact byte prefix: {patch:?}"
    );
    assert_eq!(
        patch,
        "exit 0\nfile listing\n\n\nTool took 5s to run, finished at 2023-11-14 22:13:25 UTC"
    );
    assert!(!host.has_key(&key), "the start entry is consumed");

    // A second result for the same call has no start left: no invented duration.
    let again = tool_result_content(&host, call_id, Some("again")).expect("again");
    assert!(
        again.contains("Tool duration was not measured, finished at "),
        "{again}"
    );
    assert!(!again.contains("Tool took"), "{again}");
}

// Verifies: with no start recorded the notice still names the finish time but
// says the duration was not measured, never inventing one.
#[test]
fn a_missing_tool_start_still_appends_the_finish_time_without_a_fake_duration() {
    let host = FakeHost::new(T0 + 10_000, Some("session-1"));
    let patch = tool_result_content(&host, "never-started", Some("ok")).expect("patch");
    assert_eq!(
        patch,
        "ok\n\nTool duration was not measured, finished at 2023-11-14 22:13:30 UTC"
    );
    assert!(!patch.contains("Tool took"));
    // No start was recorded, so there was nothing to delete.
    assert!(
        !host.has_key(&tool_start_key(Some("session-1"), "never-started")),
        "no entry is created by a result"
    );
}

// Verifies: the outstanding start map is bounded; the oldest entries are
// pruned when a new start pushes the count past the cap, and the newest both
// survive.
#[test]
fn the_tool_start_map_is_bounded_and_prunes_the_oldest_entries() {
    let host = FakeHost::new(T0, Some("session-1"));
    let total = MAX_TOOL_STARTS + 5;
    for index in 0..total {
        host.set_now(T0 + index as u64 * 1_000);
        assert!(record_tool_start(&host, &format!("call-{index}")));
    }
    let tool_keys = host
        .state
        .borrow()
        .keys()
        .filter(|key| key.starts_with("ta.tool."))
        .count();
    assert_eq!(tool_keys, MAX_TOOL_STARTS, "the map is capped");
    assert!(
        !host.has_key(&tool_start_key(Some("session-1"), "call-0")),
        "the oldest entry was pruned"
    );
    assert!(
        host.has_key(&tool_start_key(
            Some("session-1"),
            &format!("call-{}", total - 1)
        )),
        "the newest entry survived"
    );
}

// Verifies: state failures skip the notice and never break the turn - a write
// failure returns no replacement, a delete failure skips the tool patch, and a
// list failure only loses pruning.
#[test]
fn a_state_failure_skips_the_notice_instead_of_breaking_the_turn() {
    let host = FakeHost::new(T0, Some("session-1"));
    host.fail_write.set(true);
    assert!(
        message_notice(&host, "assistant", "text").is_none(),
        "a write failure skips the message notice"
    );
    assert!(
        !record_tool_start(&host, "call-1"),
        "a write failure reports the start was not recorded"
    );

    host.fail_write.set(false);
    assert!(record_tool_start(&host, "call-2"));
    host.fail_delete.set(true);
    assert!(
        tool_result_content(&host, "call-2", Some("ok")).is_none(),
        "a delete failure skips the tool notice"
    );

    host.fail_delete.set(false);
    host.fail_keys.set(true);
    assert!(
        record_tool_start(&host, "call-3"),
        "a list failure only loses pruning, not the start"
    );
}

// ---------------------------------------------------------------------------
// The committed WASM component through the real host and hook worlds
// ---------------------------------------------------------------------------

struct AllowPrompt;

impl lca_permissions::PermissionPrompt for AllowPrompt {
    fn ask(&mut self, _action: &lca_permissions::Action) -> lca_permissions::Decision {
        lca_permissions::Decision::Always
    }
    fn review_proposals(&mut self, _diff: &lca_permissions::ProposalDiff) -> bool {
        false
    }
}

fn scratch_root(tag: &str) -> std::path::PathBuf {
    let root = lca_testkit::scratch_path(&format!("lca-time-aware-{tag}"));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["workspace", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).expect("mkdir");
    }
    root
}

fn env(root: &std::path::Path) -> std::sync::Arc<lca_ext_host::HostEnvironment> {
    std::sync::Arc::new(lca_ext_host::HostEnvironment {
        roots: lca_permissions::ScopeRoots {
            workspace: root.join("workspace"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        prompt: std::sync::Arc::new(std::sync::Mutex::new(AllowPrompt)),
        grant_store: std::sync::Arc::new(std::sync::Mutex::new(
            lca_permissions::GrantStore::open(&root.join("grants.json")).expect("grant store"),
        )),
        project: root.join("workspace"),
        proposals: None,
        dialogs: lca_permissions::SharedDialogs::default(),
    })
}

fn limits() -> lca_ext_host::ExtensionLimits {
    lca_ext_host::ExtensionLimits {
        memory_bytes: 64 * 1024 * 1024,
        fuel_per_call: 100_000_000,
        log_limit_bytes: 4096,
        cancel_grace: std::time::Duration::ZERO,
        on_crash: lca_ext_host::OnCrash::Disable,
        exclusive: false,
    }
}

/// Parse one notice's `YYYY-MM-DD HH:MM:SS UTC` into Unix epoch seconds.
fn parse_utc_seconds(text: &str) -> i64 {
    let date = text
        .split("Time is ")
        .nth(1)
        .or_else(|| text.split("finished at ").nth(1))
        .expect("a datetime in the notice");
    let date = &date[..23.min(date.len())];
    let year: i64 = date[0..4].parse().expect("year");
    let month: u32 = date[5..7].parse().expect("month");
    let day: u32 = date[8..10].parse().expect("day");
    let hour: i64 = date[11..13].parse().expect("hour");
    let minute: i64 = date[14..16].parse().expect("minute");
    let second: i64 = date[17..19].parse().expect("second");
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

// Verifies: the committed WASM guest appends both notices through the three
// real hook worlds: the original text stays an exact prefix, the tool result
// carries its measured duration and finish time, and the message carries the
// notice with the real host clock's date and time.
#[test]
fn the_wasm_time_aware_guest_injects_time_through_the_hook_worlds() {
    const COMPONENT: &[u8] = include_bytes!("../fixtures/component.wasm");
    let root = scratch_root("wasm-delivery");
    let mut host = lca_ext_host::ExtHost::new(limits(), env(&root));
    let extension = host
        .load(COMPONENT, time_aware::MANIFEST)
        .expect("the committed component links");
    assert!(extension.worlds().contains(&lca_ext_abi::World::Hooks));
    assert!(
        extension
            .worlds()
            .contains(&lca_ext_abi::World::HooksMessage)
    );
    assert!(
        extension
            .worlds()
            .contains(&lca_ext_abi::World::HooksToolResult)
    );

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        use lca_protocol::{HookAction, ToolCall, ToolResult};

        let call = ToolCall {
            call_id: "wasm-call/1".to_string(),
            name: "read".to_string(),
            arguments: r#"{"path":"a.txt"}"#.to_string(),
            parent_call_id: None,
        };
        let action = extension
            .on_pre_tool_use(&call)
            .await
            .expect("pre-tool hook");
        assert_eq!(action, HookAction::Allow);

        let result = ToolResult::ok("wasm-call/1", "file body\n");
        let patch = extension
            .on_tool_result(&call, &result)
            .await
            .expect("tool-result hook");
        let content = patch.content.expect("the tool result was patched");
        assert!(
            content.starts_with("file body\n"),
            "the tool output stays an exact prefix: {content:?}"
        );
        assert!(
            content.contains("\n\nTool took ") && content.contains(" to run, finished at "),
            "the tool duration notice is appended: {content:?}"
        );
        assert!(
            content.ends_with(" UTC"),
            "the finish time is a UTC timestamp: {content:?}"
        );
        assert!(!content.contains("not measured"), "{content:?}");
        let finished = parse_utc_seconds(&content);
        let now = system_seconds();
        assert!(
            (now - finished).abs() <= 120,
            "the guest read the host clock: {content:?} vs now {now}"
        );

        let original = "the assistant answer";
        let replacement = extension
            .on_message_end("assistant", original)
            .await
            .expect("message-end hook")
            .expect("the message was replaced");
        assert!(
            replacement.starts_with(original),
            "the message text stays an exact prefix: {replacement:?}"
        );
        assert!(
            replacement.contains("\n\nTime is ")
                && replacement.contains(" since session started, ")
                && replacement.contains(" since previous message)"),
            "the standard time notice is appended: {replacement:?}"
        );
        let stamped = parse_utc_seconds(&replacement);
        let now = system_seconds();
        assert!(
            (now - stamped).abs() <= 120,
            "the guest read the host clock: {replacement:?} vs now {now}"
        );

        // A tool-result message hook is skipped (the duration notice is the
        // only stamp on a tool result).
        let skipped = extension
            .on_message_end("tool-result", "file body\n")
            .await
            .expect("message-end hook");
        assert!(
            skipped.is_none(),
            "a tool result is not double-stamped: {skipped:?}"
        );
    });

    // The state bag holds the per-session message keys the fallback key names,
    // and the tool start was consumed by the result hook.
    let state_dir = root.join("data/state/time-aware");
    let keys: Vec<String> = std::fs::read_dir(&state_dir)
        .expect("the extension's state namespace")
        .filter_map(|entry| {
            entry
                .ok()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
        })
        .collect();
    assert!(
        keys.iter().any(|key| key == "ta.session.none"),
        "the fallback session start is stored: {keys:?}"
    );
    assert!(
        keys.iter().any(|key| key == "ta.last.none"),
        "the previous-message timestamp is stored: {keys:?}"
    );
    assert!(
        !keys.iter().any(|key| key.starts_with("ta.tool.")),
        "the tool start was consumed: {keys:?}"
    );
}
