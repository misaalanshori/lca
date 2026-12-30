//! Crash reports (gh #81, pi's `crash-log.ts` row): the context the host registers
//! and the report the panic hook writes.
//!
//! Gh #403 gap 5 splits this in two at one seam: **what is captured** (here - the
//! panic's message, location and backtrace, the human `crash-*.log`, and the
//! process-global context) versus **what is decided and stored**
//! ([`super::crash_records`] - who is implicated, which build, which session, and the
//! five-record store a next launch reads).
//!
//! The split is also a mutation-testing seam: this file is excluded from
//! `cargo mutants` because a mutant panic hook eats the report it writes, and that
//! exclusion was written when the file was *only* the hook. The logic that moved to
//! the sibling is ordinary code with rows, so it is back in the sweep.
//!
//! Plain data only, so the engine keeps its zero-agent-imports boundary.

use std::sync::Mutex;

/// Where the live session is *now* (gh #403 gap 5): a closure rather than a
/// string, because a `/resume`, a `/tree` jump and a tab switch all move it and a
/// copied string would be stale exactly when a crash makes it matter.
///
/// `None` = the run has no session yet (`--help`-shaped paths never reach the
/// interface) or the cell is poisoned mid-crash.
pub type SessionSource = std::sync::Arc<dyn Fn() -> Option<std::path::PathBuf> + Send + Sync>;

/// The crash report's context (gh #81): plain data the host registers (version,
/// data dir, loaded extension names) plus the live-session source.
///
/// `Debug` is not derived: the session source is a closure.
#[derive(Clone, Default)]
pub struct CrashContext {
    /// The product version line for the report's head: `--version`'s own text,
    /// which is what makes a crash record describe a **build**.
    pub version: String,
    /// The directory that receives `crash-*.log` and `crashes.json`.
    pub data_dir: std::path::PathBuf,
    /// The loaded extensions a crash hint names.
    pub extensions: Vec<String>,
    /// The live session's directory, read at crash time (see [`SessionSource`]).
    pub session: Option<SessionSource>,
}

static CRASH_CONTEXT: Mutex<Option<CrashContext>> = Mutex::new(None);

/// Register the crash report's context (gh #81): the host calls this at startup
/// (version, data dir) and after extension loads (names). Best effort by design: a
/// missing context means no file, never a second failure inside the hook.
pub fn set_crash_context(context: CrashContext) {
    *CRASH_CONTEXT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(context);
}

/// Refresh the loaded extension names (gh #81): the registry calls this after every
/// assembly, so the file names what was actually loaded, not what startup guessed.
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
/// current through every switch, which is the reason it is a closure and not a path.
pub fn set_crash_session_source(source: SessionSource) {
    let mut guard = CRASH_CONTEXT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(context) = guard.as_mut() {
        context.session = Some(source);
    }
}

/// Crash files kept per data directory: a crashing loop must not fill the disk one
/// report at a time.
const CRASH_KEEP: usize = 10;
/// Backtrace frames per report: the faulting frames, not the runtime's
/// autobiography.
const CRASH_FRAMES: usize = 40;

/// Clone the registered context for the hook: the hook's own write happens outside
/// the lock.
pub(super) fn context_clone() -> Option<CrashContext> {
    CRASH_CONTEXT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// Write one crash report for `info` under the registered context (gh #81, pi's
/// `crash-log.ts` row): version, extensions, suspects, the panic message with its
/// location, and the faulting frames. Rows are identifiers and frames only - no
/// secrets by construction. Every failure is swallowed: the hook must never fail.
pub(super) fn write_crash_log(context: &CrashContext, info: &std::panic::PanicHookInfo<'_>) {
    // Gh #403 gap 5: the *machine* record first, because it is the one the next
    // launch reads. Both halves are best effort, so the order only decides which one
    // survives a disk that fills between them.
    record_crash(context, info);
    let report = crash_report(context, info);
    let dir = &context.data_dir;
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let name = format!(
        "crash-{}-{}.log",
        lca_protocol::instance_id(),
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

/// Capture the machine record for one panic (gh #403 gap 5) and hand the text to
/// the store. A panic hook must not fail, so every step is best effort and the
/// *decision* (suspects) is a pure function of the text the report already carries.
fn record_crash(context: &CrashContext, info: &std::panic::PanicHookInfo<'_>) {
    let message = one_line(&panic_message(info));
    let location = info
        .location()
        .map(ToString::to_string)
        .unwrap_or_else(|| "(no location)".to_string());
    let frames = std::backtrace::Backtrace::force_capture().to_string();
    super::crash_records::record_crash_from_text(context, &message, &location, &frames);
}

/// The panic payload as one line (a message may carry newlines, and every field of
/// the record is a line).
fn one_line(text: &str) -> String {
    text.replace(['\r', '\n'], " ")
}

/// The panic payload as text, shared by the human report and the record.
fn panic_message(info: &std::panic::PanicHookInfo<'_>) -> String {
    info.payload()
        .downcast_ref::<&str>()
        .map(|message| (*message).to_string())
        .or_else(|| info.payload().downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "(non-string panic payload)".to_string())
}

/// The report text, split for the guard: rows are asserted, the file is the hook's
/// business.
fn crash_report(context: &CrashContext, info: &std::panic::PanicHookInfo<'_>) -> String {
    let message = panic_message(info);
    let location = info
        .location()
        .map(|location| location.to_string())
        .unwrap_or_else(|| "(no location)".to_string());
    let frames = std::backtrace::Backtrace::force_capture().to_string();
    report_text(context, &message, &location, &frames)
}

/// The human report for one crash's text (gh #81, extended by gh #403 gap 5 with the
/// suspects line). Split from the hook so the format is a row's business.
pub(super) fn report_text(
    context: &CrashContext,
    message: &str,
    location: &str,
    frames: &str,
) -> String {
    let frames: Vec<&str> = frames.lines().take(CRASH_FRAMES).collect();
    // Gh #403 gap 5: the human file names the suspects too, so a report pasted into
    // an issue says who to look at without the reader re-running the matcher.
    let suspects = super::crash_records::suspects_in(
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

/// Keep the newest `CRASH_KEEP` reports: a crashing loop must not fill the disk one
/// report at a time.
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
