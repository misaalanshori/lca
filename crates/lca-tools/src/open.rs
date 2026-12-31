//! Launch a URL in the platform's browser with no shell in the path (R3).
//!
//! One implementation for both callers: the OAuth flow's `oauth.open`
//! host import (`Capabilities::oauth_open`) and the interface's OSC-8
//! link opener (`lca-cli`'s `open_url`).
//!
//! The Windows trap this exists to close: `cmd /C start "" <url>` puts
//! `cmd`'s own command-line parser between the caller and the browser, and
//! `cmd` splits at the first `&`. An OAuth authorize URL is exactly a
//! `&`-separated query string, so the browser opened with only the part
//! before the first `&` — Google's "Required parameter is missing:
//! response_type". `rundll32 url.dll,FileProtocolHandler` is a direct exec
//! parsed by `CommandLineToArgvW`, where `&` is not special. macOS `open`
//! and Linux `xdg-open` are already direct execs.
//!
//! The same trap is not Windows-only in principle: any URL with shell
//! metacharacters routed through a shell launcher has it. The rule here is
//! structural — the URL is a single argument to a directly-executed
//! program, and no candidate takes a shell.

use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// One URL launcher: the program and its fixed arguments. The URL is
/// appended as the final argument by [`open_url`], never interpolated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UrlLauncher {
    /// The executable.
    pub program: &'static str,
    /// Arguments that precede the URL.
    pub args: &'static [&'static str],
}

/// The Windows launcher plan, kept platform-independent so any host's test
/// can assert the `&`-safety of the chosen invocation (R3).
pub fn windows_url_launcher() -> UrlLauncher {
    UrlLauncher {
        program: "rundll32",
        args: &["url.dll,FileProtocolHandler"],
    }
}

/// The current platform's URL-launcher candidates, in order.
pub fn url_launchers() -> Vec<UrlLauncher> {
    #[cfg(target_os = "macos")]
    {
        vec![UrlLauncher {
            program: "open",
            args: &[],
        }]
    }
    #[cfg(target_os = "windows")]
    {
        vec![windows_url_launcher()]
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        vec![
            UrlLauncher {
                program: "xdg-open",
                args: &[],
            },
            UrlLauncher {
                program: "x-www-browser",
                args: &[],
            },
        ]
    }
}

/// How long the reaper waits for a launcher to exit before killing it
/// (gh #629 §3).
///
/// `xdg-open`, macOS's `open`, and `rundll32` normally return within a second.
/// A launcher that has not returned in 30 seconds is stuck; killing it and
/// reaping is better than leaving the child (and the waiter) for the life of a
/// long session.
const OPENER_REAP_BUDGET: Duration = Duration::from_secs(30);

/// Why opening a URL in the browser failed (gh #571).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum OpenUrlError {
    /// This build has no operating-system launcher.
    #[error("this build cannot open a browser; copy the link instead")]
    NoOs,
    /// Every platform launcher candidate failed to start.
    #[error("no web browser found to open link")]
    NoLauncher,
}

/// Open `url` in the platform browser. `Ok` once a launcher process has spawned,
/// `Err` with the reason when no candidate could start.
///
/// The launcher is **reaped on a detached thread** (gh #629 §3): nothing awaited
/// `xdg-open`/`open` before, so on macOS the exited process stayed a
/// `<defunct>` entry in a long session. The waiter polls `try_wait` and kills the
/// launcher at the 30-second budget, so even an opener that never exits costs
/// one bounded thread rather than a permanent zombie. Opening returns as soon as
/// the launcher spawns; the browser itself is the launcher's child, not ours.
pub fn open_url(url: &str) -> Result<(), OpenUrlError> {
    if !crate::platform::has_os() {
        return Err(OpenUrlError::NoOs);
    }
    let mut tried: Vec<String> = Vec::new();
    for launcher in url_launchers() {
        let mut command = Command::new(launcher.program);
        command
            .args(launcher.args)
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Ok(child) = command.spawn() {
            let _ = reap_in_background(child, OPENER_REAP_BUDGET);
            return Ok(());
        }
        tried.push(launcher.program.to_string());
    }
    Err(OpenUrlError::NoLauncher)
}

/// Wait for `child` on a detached thread, killing it once `budget` has passed.
///
/// Returns the waiter's handle so a test can join it; `open_url` drops it (the
/// waiter must not keep the caller waiting).
#[allow(clippy::disallowed_methods)] // not reached: open_url refused when !has_os()
fn reap_in_background(mut child: Child, budget: Duration) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let deadline = Instant::now() + budget;
        loop {
            match child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Ok(None) | Err(_) => {
                    // The opener is stuck (or its status is unreadable): kill
                    // it and reap what is left, so no zombie survives.
                    let _ = child.kill();
                    let _ = child.wait();
                    return;
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Verifies: gh #687 - with no operating system, opening a link refuses
    // with the copy-the-link text and never tries to spawn a launcher.
    #[test]
    fn open_url_refuses_without_an_os() {
        let _no_os = crate::platform::without_os();
        let err = open_url("https://example.com/").expect_err("no browser can start");
        assert_eq!(
            err.to_string(),
            "this build cannot open a browser; copy the link instead"
        );
    }

    /// The OAuth authorize URL shape with everything a shell would mangle:
    /// `&`, `?`, a space, quotes, and `%`-encoding.
    const TRICKY: &str = "https://accounts.example.com/o/oauth2/v2/auth?client_id=abc\
&response_type=code&redirect_uri=http://127.0.0.1:9/callback&state=x\"y&scope=a%20b#frag";

    // Verifies: R3 - the URL reaches the launcher as one unmodified
    // argument. Direct exec means no shell parser can split it at `&`.
    #[test]
    fn a_url_with_metacharacters_round_trips_as_one_argument() {
        for launcher in url_launchers() {
            let mut command = Command::new(launcher.program);
            command.args(launcher.args).arg(TRICKY);
            let args: Vec<String> = command
                .get_args()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect();
            assert_eq!(
                args.last().map(String::as_str),
                Some(TRICKY),
                "the URL is the final argument, unchanged"
            );
            assert_eq!(
                args.len(),
                launcher.args.len() + 1,
                "the URL is one argument, not split"
            );
        }
    }

    // Verifies: R3 - the Windows candidate is a shell-free direct exec with
    // the URL appended whole, on every host the test runs on.
    #[test]
    fn the_windows_launcher_is_shell_free() {
        let launcher = windows_url_launcher();
        assert_eq!(launcher.program, "rundll32");
        assert_eq!(launcher.args, &["url.dll,FileProtocolHandler"]);
        assert!(
            !launcher.program.contains("cmd"),
            "cmd's parser must not sit between the URL and the browser"
        );
        let mut command = Command::new(launcher.program);
        command.args(launcher.args).arg(TRICKY);
        let args: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args.last().map(String::as_str), Some(TRICKY));
    }
    // Verifies: gh #629 §3 - a launched opener is reaped, not left as a
    // `<defunct>` child in a long session (macOS was where the zombie showed).
    // A launcher that never exits is killed at the budget, so the waiter is
    // bounded instead of living for the process.
    #[cfg(unix)]
    #[test]
    fn the_browser_opener_does_not_linger() {
        let quick = Command::new("sh")
            .arg("-c")
            .arg("exit 0")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn a quick opener");
        reap_in_background(quick, Duration::from_secs(5))
            .join()
            .expect("the quick opener is reaped");

        let stuck = Command::new("sh")
            .arg("-c")
            .arg("sleep 3")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn a stuck opener");
        let started = Instant::now();
        reap_in_background(stuck, Duration::from_millis(100))
            .join()
            .expect("the stuck opener is killed and reaped");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "an opener that never exits does not keep the waiter alive"
        );
    }
}
