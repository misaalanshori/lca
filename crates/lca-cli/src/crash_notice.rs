//! The next-launch crash notice (gh #403 gap 5): what a crash says on the *next*
//! start, where the user who saw it is now reading.
//!
//! Three facts decide the copy, and each exists because the alternative is a lie:
//!
//! 1. **who is implicated** - the record's `suspects`, which the panic hook built
//!    from the crash text and the loaded extension names. The copy says
//!    "suspect, not verdict" and gives the one command that tests the hypothesis,
//!    because a wrong blame is worse than none;
//! 2. **which build it describes** - the record's `version` against this process's
//!    `--version` text. If they differ, the backtrace is evidence about code that
//!    is gone: the notice says so and asks for a reproduction instead of a
//!    `/bug` bundle. One string, and it is *enough* in this architecture: a WASM
//!    guest cannot appear in a host backtrace (a trap is an `Error`, handled,
//!    and it disables the extension), so no extension change can alter the
//!    meaning of those frames - and the one native extension is linked into the
//!    binary, making its change a version change too;
//! 3. **how to get back** - the session the crash recorded, through
//!    [`lca_ui::resume_command`], the same formatter the exit hint uses.
//!
//! Everything here is pure except `take`, which reads and marks the record.

/// What one record says, given this process's build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// The lines to show, in order.
    pub lines: Vec<String>,
}

/// Build the notice for one record, or `None` when there is nothing honest to say
/// (a record from another install's data dir has no version to compare, but that
/// cannot happen: the record is read from *this* data dir).
#[must_use]
pub fn notice(record: &lca_tui::CrashRecord, running_version: &str, now_ms: u64) -> Option<Notice> {
    let when = when_text(record.ts_ms, now_ms);
    let message = record.message.trim();
    let message = if message.is_empty() {
        "no message"
    } else {
        message
    };
    let mut lines = Vec::new();

    if record.version != running_version {
        // The build changed: the backtrace is about a binary that is gone, so a
        // `/bug` bundle built from it would be evidence about the wrong code.
        let crashed = first_line(&record.version);
        let now = first_line(running_version);
        lines.push(format!("lca exited abnormally {when}: {message}"));
        lines.push(format!(
            "the build has changed since that exit ({crashed} then, {now} now), so \
             the old backtrace describes code that is gone"
        ));
        match resume_line(record) {
            Some(resume) => lines.push(format!(
                "reproduce it on this build, then run /bug: {resume}"
            )),
            None => lines.push(
                "reproduce it on this build, then run /bug (the crashed run left no session)"
                    .to_string(),
            ),
        }
        return Some(Notice { lines });
    }

    lines.push(format!("lca crashed {when}: {message}"));
    lines.push("run /bug to report it".to_string());
    match record.suspects.as_slice() {
        [] => {}
        [only] => lines.push(format!(
            "the crash names `{only}` - a suspect, not a verdict. To test it: \
             lca ext disable {only}, then rerun"
        )),
        suspects => {
            let names = suspects.join("`, `");
            let commands: Vec<String> = suspects
                .iter()
                .map(|name| format!("lca ext disable {name}"))
                .collect();
            lines.push(format!(
                "the crash names `{names}` - suspects, not verdicts. To test them: {}",
                commands.join("; ")
            ));
        }
    }
    if let Some(resume) = resume_line(record) {
        lines.push(resume);
    }
    Some(Notice { lines })
}

/// The way back, through the one formatter (gh #403 gap 2's rule, which the crash
/// path is the third caller of).
///
/// `None` when the crashed run recorded no session, or the session's directory is
/// gone (a wiped install): a command that cannot run is the lie the exit hint
/// already refuses to tell.
fn resume_line(record: &lca_tui::CrashRecord) -> Option<String> {
    let dir = std::path::PathBuf::from(record.session.as_deref()?);
    if !dir.is_dir() {
        return None;
    }
    let id = dir.file_name()?.to_str()?.to_string();
    // A session under the default data home needs only `--resume <id>`; anywhere
    // else needs `--session <dir>`, the same rule the exit hint applies.
    let relocated = !dir.starts_with(crate::data_dir());
    let command = lca_ui::resume_command::resume_command(&id, relocated.then_some(dir.as_path()));
    Some(format!("resume that session with: {command}"))
}

/// "on 2026-12-10 07:12 (UTC)" for a fresh record, "on … (7 hours ago)" inside the
/// week: a reader who crashed yesterday reads a time, one who crashed a minute ago
/// reads an interval. Both are UTC because the report's own timestamps are.
fn when_text(ts_ms: u64, now_ms: u64) -> String {
    let age = now_ms.saturating_sub(ts_ms);
    let stamp = utc_stamp(ts_ms);
    let (count, unit) = if age < 60 * 60 * 1000 {
        (age / 60_000, "minute")
    } else if age < 24 * 60 * 60 * 1000 {
        (age / 3_600_000, "hour")
    } else {
        (age / 86_400_000, "day")
    };
    // "1 minutes" is the slop this copy is read under stress; the count is
    // singular at one and plural above it.
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{plural} ago ({stamp})")
}

/// `YYYY-MM-DD HH:MM` in UTC, from epoch milliseconds, without a date crate.
fn utc_stamp(ts_ms: u64) -> String {
    let secs = ts_ms / 1000;
    let days = secs / 86_400;
    let rem = secs % 86_400;
    let (hour, minute) = (rem / 3600, (rem % 3600) / 60);
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02} UTC")
}

/// Days since 1970-01-01 to a civil date (Howard Hinnant's `civil_from_days`): ten
/// lines and no dependency, which is why the notice owns its own clock.
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}

/// The first line of a `--version` text: the product version, which is the part a
/// reader compares by eye.
fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or(text)
}

/// Read the newest unannounced crash record and mark it announced.
///
/// The read and the mark are `lca_tui`'s (the writer is the panic hook, so the
/// store has one owner); this only knows the clock.
pub fn take(data_dir: &std::path::Path) -> Option<lca_tui::CrashRecord> {
    lca_tui::take_unnotified(data_dir, lca_session::now_ms())
}

/// The startup lines for a crash, if there is one nobody has seen.
#[must_use]
pub fn startup_lines(data_dir: &std::path::Path, running_version: &str) -> Vec<String> {
    let Some(record) = take(data_dir) else {
        return Vec::new();
    };
    notice(&record, running_version, lca_session::now_ms())
        .map(|notice| notice.lines)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

    use super::*;

    fn record() -> lca_tui::CrashRecord {
        lca_tui::CrashRecord {
            ts_ms: lca_session::now_ms(),
            version: "0.7.0\nabi 0.7\ncrate 0.7.0\ntarget x86_64-unknown-linux-gnu".to_string(),
            message: "index out of bounds".to_string(),
            location: "src/lib.rs:12:5".to_string(),
            suspects: Vec::new(),
            session: None,
            notified: false,
        }
    }

    // Verifies: gh #403 gap 5 item 1 - a suspect is named with the one command that
    // tests the hypothesis, and the copy calls it a suspect rather than a verdict.
    #[test]
    fn a_named_extension_is_a_suspect_with_the_command_that_tests_it() {
        let mut record = record();
        record.suspects = vec!["hooks-example".to_string()];
        let shown = notice(&record, &record.version, record.ts_ms).expect("a notice");
        let text = shown.lines.join("\n");
        assert!(text.contains("`hooks-example`"), "{text}");
        assert!(
            text.contains("suspect, not a verdict"),
            "the word that keeps it honest: {text}"
        );
        assert!(
            text.contains("lca ext disable hooks-example"),
            "one command to test it: {text}"
        );
        assert!(text.contains("run /bug to report it"), "{text}");
    }

    // Verifies: gh #403 gap 5 item 1, the inverse - **an unrelated crash names no
    // extension**, so the notice cannot guess.
    #[test]
    fn an_unrelated_crash_names_no_extension() {
        let record = record();
        let notice = notice(&record, &record.version, record.ts_ms).expect("a notice");
        let text = notice.lines.join("\n");
        assert!(!text.contains("suspect"), "{text}");
        assert!(!text.contains("ext disable"), "{text}");
        assert!(text.contains("run /bug to report it"), "{text}");
        // And **nothing else**: the line count is what catches a "helpful" third line,
        // which the two word checks above would let through.
        assert_eq!(
            notice.lines.len(),
            2,
            "the crash line and the /bug line, no suspect line at all: {text}"
        );
    }

    // Verifies: gh #403 gap 5 item 2 - **a changed build refuses the /bug
    // invitation** and asks for a reproduction instead: the old backtrace describes
    // code that is gone, so bundling it would package evidence about the wrong
    // binary.
    #[test]
    fn a_changed_install_suppresses_the_bug_invitation() {
        let record = record();
        let now = "0.7.1\nabi 0.7\ncrate 0.7.1\ntarget x86_64-unknown-linux-gnu";
        let notice = notice(&record, now, record.ts_ms).expect("a notice");
        let text = notice.lines.join("\n");
        assert!(text.contains("build has changed"), "{text}");
        assert!(
            text.contains("0.7.0") && text.contains("0.7.1"),
            "both builds are named, so the reader can see what moved: {text}"
        );
        assert!(
            !text.contains("run /bug to report it"),
            "the crash under the old build is not reported from this notice: {text}"
        );
        assert!(
            text.contains("then run /bug"),
            "it asks for a reproduction first: {text}"
        );
        // And the invitation is not offered even when a suspect exists.
        let mut suspected = record.clone();
        suspected.suspects = vec!["hooks-example".to_string()];
        let text = super::notice(&suspected, now, record.ts_ms)
            .expect("a notice")
            .lines
            .join("\n");
        assert!(
            !text.contains("ext disable"),
            "a stale backtrace's suspect is not worth a command either: {text}"
        );
    }

    // Verifies: gh #403 gap 5 - **the copy reads right at one.** "1 minutes ago" was
    // the first rendering a pane showed, and a crash notice is read under stress:
    // the singular is a row rather than a habit.
    #[test]
    fn the_age_is_singular_at_one_and_plural_above_it() {
        let now = 1_000_000_000_000u64;
        assert!(when_text(now - 90_000, now).starts_with("1 minute ago"));
        assert!(when_text(now - 3 * 60_000, now).starts_with("3 minutes ago"));
        assert!(when_text(now - 90 * 60_000, now).starts_with("1 hour ago"));
        assert!(when_text(now - 5 * 3_600_000, now).starts_with("5 hours ago"));
        assert!(when_text(now - 2 * 86_400_000, now).starts_with("2 days ago"));
        // And it names the wall clock too, so a report pasted days later is datable.
        assert!(when_text(now - 90_000, now).contains(" UTC)"));
    }

    // Verifies: gh #403 gap 5 item 2, the inverse - the same build still invites the
    // bundle, so the detector does not swallow every crash.
    #[test]
    fn an_unchanged_install_still_invites_a_bug() {
        let record = record();
        let text = notice(&record, &record.version, record.ts_ms)
            .expect("a notice")
            .lines
            .join("\n");
        assert!(text.contains("run /bug to report it"), "{text}");
        assert!(!text.contains("build has changed"), "{text}");
    }

    // Verifies: gh #403 gap 5 item 3 - **the crash copy calls the one resume
    // formatter** rather than spelling a command, and it uses the same
    // relocated-session rule the exit hint applies.
    #[test]
    fn the_resume_line_is_the_one_formatter() {
        let root = lca_testkit::scratch_path("lca-crash-resume");
        let _ = std::fs::remove_dir_all(&root);
        let dir = root
            .join("sessions")
            .join("p")
            .join("1796830839991-cd78415a");
        std::fs::create_dir_all(&dir).expect("session dir");
        let mut record = record();
        record.session = Some(dir.display().to_string());

        let text = notice(&record, &record.version, record.ts_ms)
            .expect("a notice")
            .lines
            .join("\n");
        // A relocated session (not under the running data home) is named by path,
        // which is `resume_command`'s own rule - not a second `format!` here.
        assert!(
            text.contains("lca --session"),
            "a relocated session is named by path: {text}"
        );
        assert!(
            text.contains("1796830839991-cd78415a"),
            "and the command names the crashed session: {text}"
        );
    }

    // Verifies: gh #403 gap 5 - a recorded session whose directory is **gone** names
    // no command: a hint that cannot run is the lie the exit hint refuses to tell.
    #[test]
    fn a_vanished_session_names_no_resume_command() {
        let mut record = record();
        record.session = Some("/nonexistent/lca/sessions/p/gone".to_string());
        let text = notice(&record, &record.version, record.ts_ms)
            .expect("a notice")
            .lines
            .join("\n");
        assert!(!text.contains("resume that session"), "{text}");
    }
}
