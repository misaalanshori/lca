//! Git package sources (gh #59, ADR-0010's fourth kind): a `git+<url>`
//! reference clones into a scratch dir, pins the commit, and resolves
//! the checkout with the same shape rules as an archive (one top-level
//! `extension.toml`, at most one top-level `*.wasm`, `resources/**`).
//! The lockfile keeps the typed ref (branches advance on update) and
//! the pin separately, mirroring OCI's ref-plus-digest split.
//!
//! The `git` CLI does the transport (no new dependency); tests use
//! local-path repos, so they run fully offline.

use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

use super::{Error, RemoveOnDrop, Resolved, manifest_declares_resources, read_resource_dir};

/// The git-subprocess ceiling: a clone/checkout that has not finished by
/// then is killed, so a stalled transport cannot wedge `lca ext install`
/// forever. Named (not inlined) so the guard test and the docs agree.
pub(crate) const GIT_TIMEOUT: Duration = Duration::from_secs(60);

/// Split a `git+...` source into its URL and optional `#rev`.
/// `None` when the source is not a valid git source: not `git+`-prefixed,
/// an empty url, or a url/rev git would read as an option (gh #349).
pub fn parse_git_source(source: &str) -> Option<(String, Option<String>)> {
    let rest = source.strip_prefix("git+")?;
    if rest.is_empty() {
        return None;
    }
    let (url, rev) = match rest.rsplit_once('#') {
        Some((url, rev)) if !url.is_empty() && !rev.is_empty() => (url, Some(rev)),
        _ => (rest, None),
    };
    // gh #349: a url or rev that git reads as an option (`-`-prefixed
    // after trimming) or is empty never reaches git as a positional. The
    // clone also passes `--` (see `resolve_git`); this validation is the
    // gate that covers checkout, where `--` cannot be used.
    if !is_usable_git_value(url) || rev.is_some_and(|rev| !is_usable_git_value(rev)) {
        return None;
    }
    Some((url.to_string(), rev.map(str::to_string)))
}

/// Whether a url/rev is safe to hand to git as a positional argument: not
/// empty, and not option-shaped. The leading-whitespace trim is
/// deliberately stricter than git (which reads a ` --x` token literally):
/// no legitimate url or rev begins with whitespace, so refusing one costs
/// nothing and closes the "looks like a flag" reading.
fn is_usable_git_value(value: &str) -> bool {
    !value.is_empty() && !value.trim_start().starts_with('-')
}

/// Whether git can be started on this target: the web build has no process
/// table, so a git source is refused by name instead of failing in spawn.
fn require_processes(can_run: bool) -> Result<(), Error> {
    if can_run {
        Ok(())
    } else {
        Err(Error::Fetch(
            "git sources need the git program, which the web build cannot run".to_string(),
        ))
    }
}

/// Run `git` with `args`, in `dir` when given (the clone inherits the
/// process cwd; the in-scratch commands run in the checkout), returning
/// stdout on success **within `timeout`** (gh #631's ceiling; the tests pass
/// a short one).
///
/// Two properties are load-bearing here (gh #349):
///
/// * **The pipes are drained while the child runs.** A reader thread per
///   pipe is spawned before the wait loop, because a child that writes
///   more than the OS pipe buffer (~64 KiB) blocks in `write()` until
///   someone reads; a poll-then-read shape would deadlock a perfectly
///   healthy git. `Command::output` happens to do this, but the timeout
///   below needs a spawn, so the drain is explicit.
/// * **A stalled transport cannot wedge the install forever.** The wait
///   loop enforces the ceiling and stops the child **and its process group**
///   on expiry (gh #631: a clone's transport helper is a grandchild, so
///   stopping only `git` left it holding the connection, the credential and
///   the pipes).
///
/// The spawn is `lca_tools::spawn_direct_with_env`, not a bare `Command`: it is
/// the house process-tree seam, so this fetch gets its own process group *and*
/// the gh #617 death-of-owner floor, which is what keeps a group the caller can
/// kill from becoming an orphan when LCA itself is killed.
///
/// ponytail: on the timeout path the reader threads are detached, not
/// joined — a killed git can leave a remote helper holding the pipe, and
/// blocking the install on that would defeat the timeout. A leaked
/// short-lived reader thread is the cheaper failure for a one-shot CLI.
fn git_within(args: &[&str], dir: Option<&Path>, timeout: Duration) -> Result<String, Error> {
    let cwd = match dir {
        Some(dir) => dir.to_path_buf(),
        None => std::env::current_dir()
            .map_err(|err| Error::Fetch(format!("cannot read the working directory: {err}")))?,
    };
    let argv: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
    let mut env = std::collections::BTreeMap::new();
    env.insert("GIT_TERMINAL_PROMPT".to_string(), "0".to_string());
    let mut child = lca_tools::spawn_direct_with_env("git", &argv, &cwd, &env)
        .map_err(|err| Error::Fetch(format!("git needs the `git` command on PATH: {err}")))?;
    // git reads no stdin; a closed pipe is what `Stdio::null` used to mean.
    drop(child.stdin());
    // Drain both pipes on their own threads (see the doc comment).
    let stdout = child.stdout();
    let stderr = child.stderr();
    #[allow(clippy::disallowed_methods)] // not reached on wasm: resolve_git refuses first (#685)
    let out_thread = std::thread::spawn(move || read_all(stdout));
    #[allow(clippy::disallowed_methods)] // not reached on wasm: resolve_git refuses first (#685)
    let err_thread = std::thread::spawn(move || read_all(stderr));
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(code)) => break Some(code),
            Ok(None) if Instant::now() >= deadline => {
                // The whole tree, not the one process (gh #631), and reaped.
                child.kill_tree();
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => {
                child.kill_tree();
                break None;
            }
        }
    };
    let Some(code) = status else {
        return Err(Error::Fetch(format!(
            "git {} timed out after {}s and was stopped, along with anything it started",
            args.join(" "),
            timeout.as_secs()
        )));
    };
    let stdout = out_thread.join().unwrap_or_default();
    let stderr = err_thread.join().unwrap_or_default();
    if code != 0 {
        return Err(Error::Fetch(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&stdout).trim().to_string())
}

/// Read a child pipe to EOF (or empty when it was not piped).
fn read_all(pipe: Option<impl Read>) -> Vec<u8> {
    let mut buffer = Vec::new();
    if let Some(mut pipe) = pipe {
        let _ = pipe.read_to_end(&mut buffer);
    }
    buffer
}

/// Clone `url`, check out `rev` (HEAD when absent), and resolve the
/// checkout. The scratch dir is removed on every path out, success or
/// failure, so a failed clone leaves nothing behind.
pub fn resolve_git(source: &str) -> Result<Resolved, Error> {
    resolve_git_within(source, GIT_TIMEOUT)
}

/// [`resolve_git`] with an explicit ceiling for each git command (the tests'
/// seam; gh #631). One code path: `resolve_git` is this function with the
/// shipped `GIT_TIMEOUT` (60 s), so a row that exercises the timeout exercises
/// what ships.
pub fn resolve_git_within(source: &str, timeout: Duration) -> Result<Resolved, Error> {
    let (url, rev) = parse_git_source(source)
        .ok_or_else(|| Error::Invalid(format!("not a git source: {source}")))?;
    require_processes(cfg!(any(unix, windows)))?;
    let scratch = lca_protocol::temp_root().join(format!(
        "lca-git-{}-{}",
        lca_protocol::instance_id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0)
    ));
    // Gh #631: a guard rather than cleanup at each return, so a path added
    // later cannot forget it - and so the removal happens **after** a timed-out
    // git's whole group is dead, not while a helper is still writing here.
    let _scratch = RemoveOnDrop(scratch.clone());
    // A full clone (no `--depth`): a pinned SHA may point anywhere in
    // history, and correctness beats one saved round-trip here.
    //
    // `--` before the positionals: the belt next to the `parse_git_source`
    // braces (gh #349), so a url we failed to anticipate still cannot be
    // read as a clone option.
    git_within(
        &[
            "clone",
            "--quiet",
            "--",
            &url,
            &scratch.display().to_string(),
        ],
        None,
        timeout,
    )?;
    let checkout = rev.as_deref().unwrap_or("HEAD");
    // No `--` here on purpose: `git checkout -- <rev>` reads `<rev>` as a
    // pathspec (the path-restore form), so `git checkout --quiet -- v1.0`
    // would fail on every ordinary rev. The `-`-reject in
    // `parse_git_source` is what makes this position safe.
    git_within(&["checkout", "--quiet", checkout], Some(&scratch), timeout)?;
    let commit = git_within(&["rev-parse", "HEAD"], Some(&scratch), timeout)?;
    let mut resolved = resolve_checkout(&scratch)?;
    resolved.source = source.to_string();
    resolved.commit = commit;
    Ok(resolved)
}

/// Read a git checkout with the archive's shape rules: one top-level
/// `extension.toml`, at most one top-level `*.wasm` (absent means a
/// data-only package, which must declare `resources`), `resources/**`
/// below it. Anything else a repo carries (README, CI configs,
/// `.gitignore`) is ignored - unlike an archive, a checkout is not
/// an exact file list. `.git` itself never leaks into the bag (only
/// files match, and only `resources/` is walked).
fn resolve_checkout(dir: &Path) -> Result<Resolved, Error> {
    let manifest_path = dir.join("extension.toml");
    let manifest = std::fs::read_to_string(&manifest_path).map_err(|_| {
        Error::Invalid("the git checkout carries no top-level extension.toml".to_string())
    })?;
    let mut component_path = None;
    let mut entries: Vec<String> = std::fs::read_dir(dir)
        .map_err(|err| Error::Io(err.to_string()))?
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.path().is_file())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    entries.sort();
    for name in entries {
        if name == "extension.toml" {
            continue;
        }
        if name.ends_with(".wasm") {
            if component_path.is_some() {
                return Err(Error::Invalid(
                    "the git checkout carries more than one top-level component".to_string(),
                ));
            }
            component_path = Some(dir.join(&name));
        }
        // Anything else (README, configs): a checkout is not an exact
        // file list like an archive is.
    }
    let resources = read_resource_dir(&dir.join("resources"))?;
    match component_path {
        Some(path) => {
            let component = std::fs::read(&path).map_err(|err| Error::Io(err.to_string()))?;
            Ok(Resolved {
                digest: Resolved::digest_of(&component),
                source: String::new(),
                manifest,
                component,
                commit: String::new(),
                resources,
            })
        }
        None if manifest_declares_resources(&manifest) => Ok(Resolved {
            digest: Resolved::digest_of_package(&manifest, &resources),
            source: String::new(),
            manifest,
            component: Vec::new(),
            commit: String::new(),
            resources,
        }),
        None => Err(Error::Invalid(
            "the git checkout carries extension.toml and no component".to_string(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    #[test]
    fn a_git_source_is_refused_by_name_where_processes_cannot_start() {
        assert!(
            require_processes(true).is_ok(),
            "a native build can spawn git"
        );
        let err = require_processes(false).expect_err("no processes on wasm");
        assert_eq!(
            err.to_string(),
            "fetch failed: git sources need the git program, which the web build cannot run"
        );
    }

    // gh #349: the parse gate rejects anything git would read as an
    // option (or an empty positional), and keeps the ordinary grammar.
    #[test]
    fn parse_git_source_rejects_option_shaped_and_empty_values() {
        // Option-injected url: never a valid source.
        for source in [
            "git+--upload-pack=touch /tmp/x",
            "git+-c",
            "git+ -u", // leading space before the dash
            "git+https://h/r.git#--force",
            "git+https://h/r.git#-b",
            "git+https://h/r.git# -x",
        ] {
            assert!(
                parse_git_source(source).is_none(),
                "{source:?} must be refused"
            );
        }
        assert!(
            parse_git_source("git+").is_none(),
            "an empty url is refused"
        );
    }

    #[test]
    fn parse_git_source_accepts_ordinary_sources() {
        assert_eq!(
            parse_git_source("git+https://host/r.git"),
            Some(("https://host/r.git".to_string(), None))
        );
        assert_eq!(
            parse_git_source("git+https://host/r.git#v1"),
            Some(("https://host/r.git".to_string(), Some("v1".to_string())))
        );
        assert_eq!(
            parse_git_source("git+/tmp/scratch/repo"),
            Some(("/tmp/scratch/repo".to_string(), None))
        );
        assert_eq!(parse_git_source("not-git"), None);
    }

    // gh #349 AC2: a git command emitting more than the ~64 KiB pipe
    // buffer completes instead of deadlocking. `git log -p` over a blob
    // larger than the buffer is the cheap real invocation.
    #[test]
    fn a_git_command_larger_than_the_pipe_buffer_completes() {
        if Command::new("git").arg("--version").output().is_err() {
            eprintln!("skip: git is not installed");
            return;
        }
        let root = lca_testkit::scratch_path("lca-registry-git-bigout");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("mkdir");
        let run = |args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(&root)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@t")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@t")
                .output()
                .expect("git runs");
            assert!(out.status.success(), "git {args:?}: {:?}", out.stderr);
        };
        run(&["init", "-q"]);
        // ~256 KiB of incompressible-enough text: four times the buffer.
        let big = "0123456789abcdef".repeat(16 * 1024);
        std::fs::write(root.join("big.txt"), &big).expect("write");
        run(&["add", "."]);
        run(&["commit", "-qm", "big"]);
        // `git show` streams the blob; the old poll-then-read shape would
        // block past the buffer. The new runner must return it whole.
        let shown = git_within(&["show", "HEAD:big.txt"], Some(&root), GIT_TIMEOUT)
            .expect("no timeout, output returned");
        assert!(shown.len() >= big.len(), "the full stream came back");
        let _ = std::fs::remove_dir_all(&root);
    }
}
