//! Crash reports (gh #81, pi's `crash-log.ts` row): the context the
//! host registers and the file the panic hook writes. Split from
//! `terminal.rs` at the file ceiling. Plain data only, so the engine
//! keeps its zero-agent-imports boundary.
//!
//! Gh #403 gap 5 adds the two facts a *next launch* needs, in pi's shape
//! (`core/crash-log.ts` @ `c63b40f4a`):
//!
//! * **who is implicated** - `suspects_in` matches the crash text against the
//!   loaded extension names, and the record carries the result. A match is a
//!   **suspect, never a verdict**: a frame naming an extension's crate says code
//!   from it was on the stack, not that it raised the panic;
//! * **which build it describes** - `CrashRecord::version` is the exact
//!   `--version` text of the process that crashed, so a next launch can tell that
//!   its own backtrace no longer describes the running code.
//!
//! The human-readable `crash-*.log` stays exactly what it was (it is what a user
//! pastes, and what `lca doctor` counts). `crashes.json` is the machine half:
//! an array, newest last, `notified` flipped once announced - pi's storage shape,
//! atomically rewritten because this tree never publishes a half-written file.

use std::sync::Mutex;

/// The crash report's context (gh #81): plain data the host registers
/// (version, data dir, loaded extension names). Plain data only, so
/// the engine keeps its zero-agent-imports boundary: no versions, no
/// paths, no registry cross this line except as strings.
/// Where the live session is *now* (gh #403 gap 5): a closure rather than a
/// string, because a `/resume`, a `/tree` jump and a tab switch all move it and a
/// copied string would be stale exactly when a crash makes it matter.
///
/// `None` = the run has no session yet (`--help`-shaped paths never reach the
/// interface) or the cell is poisoned mid-crash.
pub type SessionSource = std::sync::Arc<dyn Fn() -> Option<std::path::PathBuf> + Send + Sync>;

/// The crash report's context (gh #81): plain data the host registers
/// (version, data dir, loaded extension names). Plain data only, so
/// the engine keeps its zero-agent-imports boundary: no versions, no
/// paths, no registry cross this line except as strings.
///
/// `Debug` is not derived: the session source is a closure.
#[derive(Clone, Default)]
pub struct CrashContext {
    /// The product version line for the report's head: `--version`'s own text,
    /// which is what makes a crash record describe a **build**.
    pub version: String,
    /// The directory that receives `crash-*.log` and `crashes.json`.
    pub data_dir: std::path::PathBuf,
    /// The loaded extensions pi's crash hints name.
    pub extensions: Vec<String>,
    /// The live session's directory, read at crash time (see [`SessionSource`]).
    pub session: Option<SessionSource>,
}

static CRASH_CONTEXT: Mutex<Option<CrashContext>> = Mutex::new(None);

/// Register the crash report's context (gh #81): the host calls this
/// at startup (version, data dir) and after extension loads (names).
/// Best effort by design: a missing context means no file, never a
/// second failure inside the hook.
pub fn set_crash_context(context: CrashContext) {
    *CRASH_CONTEXT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(context);
}

/// Refresh the loaded extension names (gh #81): the registry calls
/// this after every assembly, so the file names what was actually
/// loaded, not what startup guessed.
pub fn set_crash_extensions(extensions: Vec<String>) {
    let mut guard = CRASH_CONTEXT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(context) = guard.as_mut() {
        context.extensions = extensions;
    }
}

/// Point the crash context at the live session (gh #403 gap 5). Called once, from
/// the one place the interface's session cell exists; the closure keeps the answer
/// current through every switch.
pub fn set_crash_session_source(source: SessionSource) {
    let mut guard = CRASH_CONTEXT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(context) = guard.as_mut() {
        context.session = Some(source);
    }
}

/// The extension names a crash report **names**, newest-evidence-first rule below.
///
/// Two signals, both weak enough to be a suspect and strong enough to be worth a
/// sentence:
///
/// 1. **a frame rooted in the extension's crate** - the `-`-to-`_` spelling of its
///    name as the first segment of a backtrace symbol (`hooks_example::…`), which
///    is how a native extension's code appears on a Rust stack. A host frame
///    (`lca_tools::skills::…`) can never match: its first segment is the host's
///    crate, not the extension's name. That is the confidence rule - the match is
///    the *crate root*, not a substring;
/// 2. **a path under the extension's install directory**
///    (`<data dir>/extensions/<name>/`), which is what pi matches (its extensions
///    are JS files, so paths are the names on a JS stack) and what catches a panic
///    whose *message* or *location* names the extension it came from.
///
/// **Why a suspect and not a verdict:** either signal says the extension was *on*
/// the stack or *in* the text. A panic raised by a host helper that an extension
/// called names the extension and is not its fault, and an extension whose path
/// appears in a message may only have been the file the code was reading.
pub fn suspects_in(text: &str, extensions: &[String], data_dir: &std::path::Path) -> Vec<String> {
    let mut suspects: Vec<String> = Vec::new();
    for name in extensions {
        if name.is_empty() || suspects.iter().any(|found| found == name) {
            continue;
        }
        let symbol = name.replace('-', "_");
        let crate_root = format!("{symbol}::");
        let install = data_dir.join("extensions").join(name);
        let install = format!("{}/", install.to_string_lossy().replace('\\', "/"));
        let named = text.lines().any(|line| {
            // A frame line: `  12: crate::module::function` (the `at …` line below
            // it carries the path, and rule 2 covers that shape).
            let trimmed = line.trim_start();
            let symbol_starts_here = trimmed
                .split_once(": ")
                .map(|(number, rest)| {
                    number.chars().all(|c| c.is_ascii_digit()) && rest.starts_with(&crate_root)
                })
                .unwrap_or(false)
                || trimmed.starts_with(&crate_root);
            symbol_starts_here || line.replace('\\', "/").contains(&install)
        });
        if named {
            suspects.push(name.clone());
        }
    }
    suspects
}

/// Crash files kept per data directory: a crashing loop must not fill
/// the disk one report at a time.
const CRASH_KEEP: usize = 10;
/// Backtrace frames per report: the faulting frames, not the runtime's
/// autobiography.
const CRASH_FRAMES: usize = 40;

/// Clone the registered context for the hook: the hook's own write
/// happens outside the lock.
pub(super) fn context_clone() -> Option<CrashContext> {
    CRASH_CONTEXT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// Write one crash report for `info` under the registered context (gh
/// #81, pi's `crash-log.ts` row): version, extensions, the panic
/// message with its location, and the faulting frames. Rows are
/// identifiers and frames only — no secrets by construction. Every
/// failure is swallowed: the hook must never fail.
pub(super) fn write_crash_log(context: &CrashContext, info: &std::panic::PanicHookInfo<'_>) {
    // Gh #403 gap 5: the *machine* record first, because it is the one the next
    // launch reads. Written before the human file only so a disk that fills
    // between the two still leaves the notice sayable; both are best effort.
    record_crash(context, info);
    let report = crash_report(context, info);
    let dir = &context.data_dir;
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let name = format!(
        "crash-{}-{}.log",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|age| age.as_secs())
            .unwrap_or(0)
    );
    if std::fs::write(dir.join(&name), report.as_bytes()).is_err() {
        return;
    }
    prune_crash_logs(dir);
}

/// How many machine-readable crash records are kept (pi's `MAX_CRASH_RECORDS`).
pub const CRASH_RECORDS_KEPT: usize = 5;
/// How long a record may sit unannounced (pi's `MAX_AGE`: seven days).
pub const CRASH_MAX_AGE_MS: u64 = 7 * 24 * 60 * 60 * 1000;

/// One machine-readable crash record (gh #403 gap 5; pi's `CrashRecord`).
///
/// The fields are exactly what a *next launch* needs to say something true: when
/// it happened, **which build it describes** (`version`, the whole `--version`
/// text), what it said, which extensions the text names, and the session to point
/// back at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrashRecord {
    /// When it happened, epoch milliseconds.
    pub ts_ms: u64,
    /// The crashing process's `--version` text: the build identity.
    pub version: String,
    /// The panic message, on one line.
    pub message: String,
    /// Where the panic was raised (`file:line:col`, or the placeholder).
    pub location: String,
    /// Extensions the crash *text names* (see [`suspects_in`]): suspects, not a
    /// verdict.
    pub suspects: Vec<String>,
    /// The live session's directory at crash time, when there was one.
    pub session: Option<String>,
    /// Whether this record has been shown by a later launch.
    pub notified: bool,
}

/// The file the records live in (pi's `crashes.json`).
fn records_path(data_dir: &std::path::Path) -> std::path::PathBuf {
    data_dir.join("crashes.json")
}

/// Read the stored records, newest last. A malformed file reads as empty: the
/// next launch must never fail because a crash wrote something torn.
#[must_use]
pub fn read_crash_records(data_dir: &std::path::Path) -> Vec<CrashRecord> {
    let Ok(text) = std::fs::read_to_string(records_path(data_dir)) else {
        return Vec::new();
    };
    let Ok(serde_json::Value::Array(items)) = serde_json::from_str::<serde_json::Value>(&text)
    else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            Some(CrashRecord {
                ts_ms: item.get("ts_ms")?.as_u64()?,
                version: item.get("version")?.as_str()?.to_string(),
                message: item.get("message")?.as_str()?.to_string(),
                location: item
                    .get("location")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                suspects: item
                    .get("suspects")
                    .and_then(|v| v.as_array())
                    .map(|names| {
                        names
                            .iter()
                            .filter_map(|name| name.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default(),
                session: item
                    .get("session")
                    .and_then(|v| v.as_str())
                    .map(str::to_string),
                notified: item
                    .get("notified")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
            })
        })
        .collect()
}

/// Write the records atomically: a temp sibling renamed over the target, so an
/// interrupted write leaves the previous file rather than a torn one (the rule
/// `mcp.json` and the credential store already follow).
fn write_crash_records(data_dir: &std::path::Path, records: &[CrashRecord]) {
    let items: Vec<serde_json::Value> = records
        .iter()
        .map(|record| {
            serde_json::json!({
                "ts_ms": record.ts_ms,
                "version": record.version,
                "message": record.message,
                "location": record.location,
                "suspects": record.suspects,
                "session": record.session,
                "notified": record.notified,
            })
        })
        .collect();
    let Ok(text) = serde_json::to_string_pretty(&serde_json::Value::Array(items)) else {
        return;
    };
    if std::fs::create_dir_all(data_dir).is_err() {
        return;
    }
    let path = records_path(data_dir);
    let temp = data_dir.join(format!(".crashes-{}.tmp", std::process::id()));
    if std::fs::write(&temp, text.as_bytes()).is_err() {
        return;
    }
    let _ = std::fs::rename(&temp, &path);
}

/// The newest record no launch has shown yet, marked as shown (gh #403 gap 5;
/// pi's `takeUnnotifiedCrash`).
///
/// Every pending record is marked, not just the returned one: they are the same
/// crash seen repeatedly, the newest already says what happened, and one startup
/// showing five notices would bury the notice that matters. A write that fails
/// only means the notice may be shown again, which is harmless.
#[must_use]
pub fn take_unnotified(data_dir: &std::path::Path, now_ms: u64) -> Option<CrashRecord> {
    let records = read_crash_records(data_dir);
    let crash = records
        .iter()
        .rev()
        .find(|record| !record.notified && now_ms.saturating_sub(record.ts_ms) <= CRASH_MAX_AGE_MS)
        .cloned()?;
    let marked: Vec<CrashRecord> = records
        .into_iter()
        .map(|mut record| {
            record.notified = true;
            record
        })
        .collect();
    write_crash_records(data_dir, &marked);
    Some(crash)
}

/// Append one record to the store, keeping the newest [`CRASH_RECORDS_KEPT`].
fn append_crash_record(data_dir: &std::path::Path, record: CrashRecord) {
    let mut records = read_crash_records(data_dir);
    records.push(record);
    let excess = records.len().saturating_sub(CRASH_RECORDS_KEPT);
    records.drain(..excess);
    write_crash_records(data_dir, &records);
}

/// The panic payload as one line (a message may carry newlines, and every field
/// of the record is a line).
fn one_line(text: &str) -> String {
    text.replace(['\r', '\n'], " ")
}

/// Build and persist the machine record for one panic (gh #403 gap 5).
///
/// A panic hook must not fail, so every step is best effort and the *decision*
/// (suspects) is a pure function of the text the report already carries.
fn record_crash(context: &CrashContext, info: &std::panic::PanicHookInfo<'_>) {
    let message = one_line(&panic_message(info));
    let location = info
        .location()
        .map(ToString::to_string)
        .unwrap_or_else(|| "(no location)".to_string());
    let frames = std::backtrace::Backtrace::force_capture().to_string();
    record_from_text(context, &message, &location, &frames);
}

/// The record for one crash's *text*, so the decision is testable without a real
/// panic: the hook only captures the backtrace and hands it here.
fn record_from_text(context: &CrashContext, message: &str, location: &str, frames: &str) {
    let text = format!("{location}\n{message}\n{frames}");
    let suspects = suspects_in(&text, &context.extensions, &context.data_dir);
    let session = context
        .session
        .as_ref()
        .and_then(|source| source())
        .map(|dir| dir.to_string_lossy().into_owned());
    let record = CrashRecord {
        ts_ms: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|age| u64::try_from(age.as_millis()).unwrap_or(0))
            .unwrap_or(0),
        version: context.version.clone(),
        message: message.to_string(),
        location: location.to_string(),
        suspects,
        session,
        notified: false,
    };
    append_crash_record(&context.data_dir, record);
}

/// The panic payload as text, shared by the human report and the record.
fn panic_message(info: &std::panic::PanicHookInfo<'_>) -> String {
    info.payload()
        .downcast_ref::<&str>()
        .map(|message| (*message).to_string())
        .or_else(|| info.payload().downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "(non-string panic payload)".to_string())
}

/// The report text, split for the guard: rows are asserted, the file
/// is the hook's business.
fn crash_report(context: &CrashContext, info: &std::panic::PanicHookInfo<'_>) -> String {
    let message = panic_message(info);
    let location = info
        .location()
        .map(|location| location.to_string())
        .unwrap_or_else(|| "(no location)".to_string());
    let frames = std::backtrace::Backtrace::force_capture().to_string();
    report_text(context, &message, &location, &frames)
}

/// The human report for one crash's text (gh #81, extended by gh #403 gap 5 with
/// the suspects line). Split from the hook so the format is a row's business.
fn report_text(context: &CrashContext, message: &str, location: &str, frames: &str) -> String {
    let frames: Vec<&str> = frames.lines().take(CRASH_FRAMES).collect();
    // Gh #403 gap 5: the human file names the suspects too, so a report pasted
    // into an issue says who to look at without the reader re-running the matcher.
    let suspects = suspects_in(
        &format!("{location}\n{message}\n{}", frames.join("\n")),
        &context.extensions,
        &context.data_dir,
    );
    let suspects = if suspects.is_empty() {
        "none".to_string()
    } else {
        format!("{} (suspect, not verdict)", suspects.join(", "))
    };
    format!(
        "lca crash report\nversion: {version}\nextensions ({count}): {extensions}\nsuspects: {suspects}\nlocation: {location}\nmessage: {message}\nframes:\n{frames}\n",
        version = context.version,
        count = context.extensions.len(),
        extensions = context.extensions.join(", "),
        frames = frames.join("\n"),
    )
}

/// Keep the newest `CRASH_KEEP` reports: a crashing loop must not
/// fill the disk one report at a time.
fn prune_crash_logs(dir: &std::path::Path) {
    let mut logs: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| {
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| name.starts_with("crash-") && name.ends_with(".log"))
                })
                .collect()
        })
        .unwrap_or_default();
    logs.sort();
    while logs.len() > CRASH_KEEP {
        if let Some(oldest) = logs.first() {
            let _ = std::fs::remove_file(oldest);
        }
        logs.remove(0);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

    use super::*;

    fn root(tag: &str) -> std::path::PathBuf {
        // The engine has no `lca-testkit` dependency (and must not grow one), so the
        // fixture dir is the platform temp dir with this process's tag.
        let path = std::env::temp_dir().join(format!("lca-crash-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("data dir");
        path
    }

    fn context(dir: &std::path::Path, extensions: &[&str]) -> CrashContext {
        CrashContext {
            version: "0.7.0\nabi 0.7\ncrate 0.7.0\ntarget x86_64-unknown-linux-gnu".to_string(),
            data_dir: dir.to_path_buf(),
            extensions: extensions.iter().map(|name| (*name).to_string()).collect(),
            session: None,
        }
    }

    /// A backtrace-shaped text with one frame line per entry.
    fn frames(symbols: &[&str]) -> String {
        symbols
            .iter()
            .enumerate()
            .map(|(index, symbol)| format!("{index:>4}: {symbol}\n             at src/lib.rs:1:1"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    // Verifies: gh #403 gap 5 item 1 - **a frame rooted in an extension's crate
    // names it.** That is the confidence rule: the match is the crate root, which is
    // how a native extension appears on a Rust stack.
    #[test]
    fn a_frame_rooted_in_an_extensions_crate_is_a_suspect() {
        let dir = root("crate-root");
        let text = frames(&["hooks_example::run", "lca_ui::chat::handle_input"]);
        let suspects = suspects_in(&text, &["hooks-example".to_string()], &dir);
        assert_eq!(suspects, vec!["hooks-example".to_string()]);
    }

    // Verifies: gh #403 gap 5 item 1 - **a host frame that merely shares an
    // extension's name is not a suspect.** `lca_tools::skills::collect` contains the
    // word `skills`, and an extension named `skills` exists; a substring matcher
    // would blame it for a host bug. The rule is the *crate root*, so the host's own
    // module path cannot match.
    #[test]
    fn a_host_frame_that_shares_an_extension_name_is_not_a_suspect() {
        let dir = root("host-name");
        let text = frames(&["lca_tools::skills::collect", "lca_ui::chat::send"]);
        let suspects = suspects_in(&text, &["skills".to_string()], &dir);
        assert!(
            suspects.is_empty(),
            "the host's own module is not the extension: {suspects:?}"
        );
        // The same frame **would** match if it were rooted in the extension's crate,
        // which is what makes the rule a rule rather than a name filter.
        let text = frames(&["skills::load"]);
        assert_eq!(
            suspects_in(&text, &["skills".to_string()], &dir),
            vec!["skills".to_string()]
        );
    }

    // Verifies: gh #403 gap 5 item 1, the second signal - a path under the
    // extension's install directory names it (pi matches paths, and this catches a
    // panic whose *message* names the file it was working on).
    #[test]
    fn a_path_under_the_extensions_install_tree_is_a_suspect() {
        let dir = root("install-path");
        let inside = dir.join("extensions").join("mcp-server").join("run.sh");
        let text = format!("message: cannot read {}\n", inside.display());
        assert_eq!(
            suspects_in(
                &text,
                &["mcp-server".to_string(), "skills".to_string()],
                &dir
            ),
            vec!["mcp-server".to_string()]
        );
    }

    // Verifies: gh #403 gap 5 item 1, the inverse - a crash whose text names nothing
    // loaded names no extension, so the notice cannot guess.
    #[test]
    fn an_unrelated_crash_names_no_extension() {
        let dir = root("unrelated");
        let text = frames(&["std::panicking::begin_panic", "lca_core::turn::start"]);
        assert!(
            suspects_in(
                &text,
                &["hooks-example".to_string(), "skills".to_string()],
                &dir
            )
            .is_empty()
        );
    }

    // Verifies: gh #403 gap 5 item 1 - **the record carries the decision**, and the
    // human log says it too, so a pasted report names the suspect without re-running
    // the matcher.
    #[test]
    fn a_fixture_crash_records_its_suspect_and_the_build() {
        let dir = root("fixture-record");
        let context = context(&dir, &["hooks-example", "skills"]);
        let backtrace = frames(&["hooks_example::run", "lca_ui::run::run"]);
        record_from_text(&context, "boom", "src/x.rs:1:1", &backtrace);

        let records = read_crash_records(&dir);
        assert_eq!(records.len(), 1, "one record");
        let record = &records[0];
        assert_eq!(record.suspects, vec!["hooks-example".to_string()]);
        assert_eq!(
            record.version, context.version,
            "the record describes the build that crashed"
        );
        assert!(!record.notified);
        assert_eq!(record.session, None);

        // The human report names the same suspect, flagged as a suspect.
        let report = report_text(&context, "boom", "src/x.rs:1:1", &backtrace);
        assert!(
            report.contains("suspects: hooks-example (suspect, not verdict)"),
            "{report}"
        );
    }

    // Verifies: gh #403 gap 5 item 1 - **the live session is read at crash time**,
    // not copied at startup: the source is consulted when the record is built, so a
    // `/resume` before the crash is what the record names.
    #[test]
    fn the_record_reads_the_session_from_the_live_source() {
        let dir = root("session-source");
        let mut context = context(&dir, &[]);
        let session = std::sync::Arc::new(std::sync::Mutex::new(
            "/data/sessions/p/1796830839991-cd78415a".to_string(),
        ));
        let live = session.clone();
        context.session = Some(std::sync::Arc::new(move || {
            Some(std::path::PathBuf::from(live.lock().unwrap().clone()))
        }));
        record_from_text(&context, "boom", "l", "");
        assert_eq!(
            read_crash_records(&dir)[0].session.as_deref(),
            Some("/data/sessions/p/1796830839991-cd78415a")
        );
        // The switch after the context was built is reflected, because the answer is
        // a closure rather than a copy.
        *session.lock().unwrap() = "/data/sessions/p/other".to_string();
        record_from_text(&context, "boom again", "l", "");
        let records = read_crash_records(&dir);
        assert_eq!(
            records[1].session.as_deref(),
            Some("/data/sessions/p/other")
        );
    }

    // Verifies: gh #403 gap 5 item 2's storage half - the store is bounded like pi's
    // (five records) and `take_unnotified` announces the **newest** once, marking the
    // pending set so one startup cannot print five notices.
    #[test]
    fn the_store_keeps_five_and_announces_once() {
        let dir = root("store");
        let context = context(&dir, &[]);
        for index in 0..7 {
            record_from_text(&context, &format!("crash {index}"), "l", "");
        }
        let records = read_crash_records(&dir);
        assert_eq!(records.len(), CRASH_RECORDS_KEPT, "bounded like pi's");
        assert_eq!(
            records.last().unwrap().message,
            "crash 6",
            "the newest is last"
        );

        let now = records.last().unwrap().ts_ms;
        let taken = take_unnotified(&dir, now).expect("the newest is announced");
        assert_eq!(taken.message, "crash 6");
        assert!(
            take_unnotified(&dir, now).is_none(),
            "and only once: the pending set was marked with it"
        );
    }

    // Verifies: gh #403 gap 5 - a record older than pi's week is **not** announced: a
    // crash from last month describes a build and a session nobody is looking for.
    #[test]
    fn an_expired_record_is_not_announced() {
        let dir = root("expired");
        let context = context(&dir, &[]);
        record_from_text(&context, "old", "l", "");
        let now = read_crash_records(&dir)[0].ts_ms + CRASH_MAX_AGE_MS + 1;
        assert!(take_unnotified(&dir, now).is_none());
        assert!(
            !read_crash_records(&dir)[0].notified,
            "and it is left unmarked, because it was never shown"
        );
    }
}
