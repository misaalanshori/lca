//! The daily background update check (FR-CFG-6): at most once a day,
//! never on the startup path, and in headless mode no request at all
//! unless the user switched the option on. The request's answer is
//! only ever parsed as a release tag and shown as text - nothing here
//! installs anything (release policy, "Update checks").

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime};

use lca_registry::Channel;

/// The window between checks.
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// The stamp file's name inside the data directory; its mtime is the stamp.
const STAMP: &str = "last-update-check";
/// The repository the release feeds and compare links belong to.
const REPOSITORY: &str = "https://github.com/misaalanshori/lca";

/// Where a channel's newest build is described.
fn feed_url(channel: Channel) -> &'static str {
    match channel {
        Channel::Release => "https://api.github.com/repos/misaalanshori/lca/releases/latest",
        Channel::Unstable => {
            "https://api.github.com/repos/misaalanshori/lca/releases/tags/unstable"
        }
    }
}

/// Whether another check is allowed yet: no stamp or a day-old stamp
/// is due, anything fresher is not, and a stamp in the future never
/// grants a second check - the requirement says "at most", so clock
/// skew fails closed rather than buying an extra request.
pub fn due(last: Option<SystemTime>, now: SystemTime) -> bool {
    match last {
        None => true,
        Some(last) => now
            .duration_since(last)
            .map(|age| age >= DAY)
            .unwrap_or(false),
    }
}

/// A three-part version out of whatever tag shape a release carries:
/// `0.1.0`, `v0.1.0`, and the repo's decorated `phase5-0.1.0` all
/// parse. Anything else is incomparable, which the caller turns into
/// "not newer".
pub fn semver_of(text: &str) -> Option<(u64, u64, u64)> {
    let text = text.trim();
    // Decorated tags carry the semver after the last dash; when there
    // is no dash, the whole string is the candidate.
    let core = text
        .rsplit('-')
        .find(|part| part.contains('.'))
        .unwrap_or(text);
    let mut parts = core.trim_start_matches('v').split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// True when `candidate` names a strictly newer release than
/// `current`. A side that does not parse answers no: a check that
/// cannot compare must not nag.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    // 0.8.0-rc.1 comes before 0.8.0.
    let (base, prerelease) = match current.split_once('-') {
        Some((base, _)) if semver_of(base).is_some() => (base, true),
        _ => (current, false),
    };
    match (semver_of(candidate), semver_of(base)) {
        (Some(candidate), Some(base)) => candidate > base || (prerelease && candidate == base),
        _ => false,
    }
}

/// The newest build of a channel, compared with this one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Latest {
    /// `v0.8.0`, or `unstable b1234567`.
    pub label: String,
    /// `None`: the answer does not say which build it is.
    pub newer: Option<bool>,
    /// For `--changelog`.
    pub notes: String,
}

/// Read the feed's answer for the build `product` (`X.Y.Z` or `X.Y.Z.b<commit>`).
///
/// # Errors
///
/// When the answer has no tag on the release channel.
pub fn latest_from(product: &str, feed: &serde_json::Value) -> Result<Latest, String> {
    if Channel::from_product_version(product) == Channel::Unstable {
        let body = feed
            .get("body")
            .and_then(|body| body.as_str())
            .unwrap_or_default();
        let own = product.split_once(".b").map_or("", |(_base, sha)| sha);
        return match commit_from_notes(body) {
            Some(commit) => {
                let short = &commit[..7];
                Ok(Latest {
                    label: format!("unstable b{short}"),
                    newer: Some(!commit.starts_with(own)),
                    notes: format!(
                        "the unstable channel has no release notes; changes: {REPOSITORY}/compare/{own}...{short}"
                    ),
                })
            }
            None => Ok(Latest {
                label: "unstable".to_string(),
                newer: None,
                notes: condense_notes(body),
            }),
        };
    }
    let tag = feed
        .get("tag_name")
        .and_then(|tag| tag.as_str())
        .ok_or_else(|| "the release feed names no tag".to_string())?;
    let body = feed
        .get("body")
        .and_then(|body| body.as_str())
        .unwrap_or_default();
    Ok(Latest {
        label: tag.to_string(),
        newer: Some(is_newer(tag, product)),
        notes: condense_notes(body),
    })
}

/// The commit line gh #748 writes into the unstable release notes, if any.
fn commit_from_notes(body: &str) -> Option<&str> {
    for line in body.lines() {
        let Some(rest) = line.strip_prefix("Built from commit `") else {
            continue;
        };
        let commit = rest.get(..40)?;
        let hex = commit
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        if hex && rest.as_bytes().get(40) == Some(&b'`') {
            return Some(commit);
        }
    }
    None
}

/// The last check's stamp: the file's modification time, if it exists.
pub fn read_last(dir: &Path) -> Option<SystemTime> {
    std::fs::metadata(dir.join(STAMP)).ok()?.modified().ok()
}

/// Record that today's attempt is being made. Called before the
/// request, so a hanging request cannot become a second one.
pub fn write_last(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    std::fs::write(dir.join(STAMP), b"daily check ran\n")
}

/// Start today's check when it is enabled and due. The stamp is laid
/// down first, then the request runs on a background task, so nothing
/// here blocks the caller (FR-CFG-6: the check never holds up
/// startup). `notify` is the status line's cell in interactive mode;
/// a headless run that explicitly enabled the option reports on
/// stderr instead. Failures stay silent - a background nicety must
/// not surface as an error during someone's session.
pub fn spawn(enabled: bool, notify: Option<Arc<OnceLock<String>>>) {
    if !enabled {
        return;
    }
    let dir = crate::data_dir();
    if !due(read_last(&dir), SystemTime::now()) {
        return;
    }
    // A stamp failure degrades to "checked anyway" rather than
    // silence: an unwritable data directory is already a bigger
    // problem than one extra request.
    write_last(&dir).ok();

    let _background = tokio::spawn(async move {
        let product = env!("PRODUCT_VERSION");
        let channel = Channel::from_product_version(product);
        let latest =
            match tokio::time::timeout(Duration::from_secs(5), latest_release(product)).await {
                Ok(Ok(latest)) => latest,
                _ => return, // offline, slow, or refusing: say nothing
            };
        if latest.newer != Some(true) {
            return;
        }
        // The label arrives from the network: it goes through the
        // display choke point (FR-UI-2) and stays short, because the
        // status line has one row to spend.
        let label = lca_ui::sanitize_text(&latest.label);
        let label: String = label.chars().take(48).collect();
        // Gh #131: point at the changelog with the news in it - after
        // the update, `/changelog` in the new binary tells the story.
        let notice = match channel {
            Channel::Release => {
                format!("update available: lca {label} (see /changelog after updating)")
            }
            Channel::Unstable => format!("update available: lca {label}"),
        };
        match notify {
            Some(cell) => {
                cell.set(notice).ok();
            }
            None => eprintln!("{notice}"),
        }
    });
}

/// What `lca update` runs (gh #50, pi's `pi update` flags): the plan is
/// pure so every flag combination is a unit row; the jobs below run it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct UpdatePlan {
    /// Report only: no install, no extension writes, no refetch.
    pub check_only: bool,
    /// The binary itself, through the installer path.
    pub this_binary: bool,
    /// Installed extensions (`ext update --all`).
    pub extensions: bool,
    /// Catalog documents (provider/model metadata), refetched.
    pub models: bool,
    /// Reinstall even when no newer release compares.
    pub force: bool,
    /// Print the condensed release notes.
    pub changelog: bool,
}

/// Route the flags to jobs: bare `update` is the binary itself,
/// `--all` adds both catalog jobs, `--check` reports everywhere.
pub fn plan(
    check: bool,
    extensions: bool,
    models: bool,
    all: bool,
    force: bool,
    changelog: bool,
) -> UpdatePlan {
    let scoped = extensions || models || all;
    UpdatePlan {
        check_only: check,
        this_binary: !scoped || all,
        extensions: extensions || all,
        models: models || all,
        force,
        changelog,
    }
}

/// The installer the self job runs (docs/installation.md's one-liner
/// source): fetched fresh, then executed, so verification is the
/// installer's own verify-then-move path, never the binary's.
#[cfg(unix)]
const INSTALLER_BASE: &str = "https://raw.githubusercontent.com/misaalanshori/lca/main/install.sh";
#[cfg(windows)]
const INSTALLER_BASE: &str = "https://raw.githubusercontent.com/misaalanshori/lca/main/install.ps1";

/// What to run when the updater script cannot be executed (gh #729).
fn one_liner(target: Option<&InstallTarget>, unstable: bool) -> String {
    #[cfg(unix)]
    {
        if target.is_none() && !unstable {
            return format!("curl -fsSL {INSTALLER_BASE} | sh");
        }
        let mut args = Vec::new();
        if let Some(target) = target {
            let folder = target.folder.display().to_string().replace('\'', "'\\''");
            args.push(format!("--install-dir '{folder}'"));
        }
        if unstable {
            args.push("--unstable".to_string());
        }
        format!("curl -fsSL {INSTALLER_BASE} | sh -s -- {}", args.join(" "))
    }
    #[cfg(windows)]
    {
        if target.is_none() && !unstable {
            return format!("irm {INSTALLER_BASE} | iex");
        }
        let mut args = Vec::new();
        if let Some(target) = target {
            let folder = target.folder.display().to_string().replace('\'', "''");
            args.push(format!("-InstallDir '{folder}'"));
        }
        if unstable {
            args.push("-Unstable".to_string());
        }
        format!(
            "& ([scriptblock]::Create((irm {INSTALLER_BASE}))) {}",
            args.join(" ")
        )
    }
}

/// The script's name on disk. Windows PowerShell runs a file only when it ends
/// in `.ps1` (gh #729).
const INSTALLER_NAME: &str = if cfg!(windows) {
    "install.ps1"
} else {
    "install.sh"
};

/// The newest build of this product's channel.
async fn latest_release(product: &str) -> Result<Latest, String> {
    let channel = Channel::from_product_version(product);
    let body = lca_registry::plain_get(feed_url(channel))
        .await
        .map_err(|err| format!("cannot reach the release feed: {err}"))?;
    let value: serde_json::Value =
        serde_json::from_slice(&body).map_err(|_| "the release feed is not JSON".to_string())?;
    latest_from(product, &value)
}

/// The program to replace, as the installer has to be told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallTarget {
    /// The folder that holds the running program.
    pub folder: PathBuf,
    /// Whether the running build belongs to the unstable channel.
    pub unstable: bool,
}

/// The folder of the program that is running. Refuses what the installer cannot replace.
///
/// # Errors
///
/// When the program is a local cargo build or is not named `lca`.
pub fn install_target(exe: &Path, product: &str) -> Result<InstallTarget, String> {
    #[cfg(unix)]
    let exe = std::fs::canonicalize(exe)
        .map_err(|err| format!("cannot find the running program: {err}"))?;
    #[cfg(not(unix))]
    let exe = exe.to_path_buf();
    let unstable = Channel::from_product_version(product) == Channel::Unstable;
    let folder = exe
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    if folder.join(".cargo-lock").exists() {
        return Err(format!(
            "{} is a local build. Build it again, or install a release: {}",
            exe.display(),
            one_liner(None, unstable)
        ));
    }
    let name = exe.file_name().and_then(|name| name.to_str()).unwrap_or("");
    let named_right = if cfg!(windows) {
        name.eq_ignore_ascii_case("lca.exe")
    } else {
        name == "lca"
    };
    if !named_right {
        return Err(format!(
            "the installer writes a file called lca, but this program is {}. Rename it, or install lca beside it: {}",
            exe.display(),
            one_liner(None, unstable)
        ));
    }
    Ok(InstallTarget { folder, unstable })
}

/// The condensed notes (gh #50's condensed-changelog option): the
/// first twelve non-empty lines, capped, for `--changelog`.
pub fn condense_notes(body: &str) -> String {
    body.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take(12)
        .collect::<Vec<_>>()
        .join("\n")
        .chars()
        .take(1500)
        .collect()
}

/// Run the plan: check, self, extensions, models, in that order. The
/// install step shells out to the installer (verification stays the
/// installer's verify-then-move path); every other job reuses the
/// in-process paths (`ext update --all`, catalog refetch).
///
/// Gh #673: every update job needs the network, so `--offline` refuses the
/// whole invocation before any request - the same posture `lca ext` already
/// enforces for remote installs and updates.
pub async fn run(plan: UpdatePlan, offline: bool) -> i32 {
    if offline {
        eprintln!(
            "error: --offline refuses update checks, catalog refreshes, and remote installs; run without --offline"
        );
        return crate::exit::USAGE;
    }
    let mut code = crate::exit::OK;
    if plan.this_binary
        && let Err(failure) = run_self(plan).await
    {
        eprintln!("error: {failure}");
        code = crate::exit::INTERNAL;
    }
    if plan.extensions {
        code = run_extensions().await.max(code);
    }
    if plan.models {
        code = run_models().await.max(code);
    }
    code
}

async fn run_self(plan: UpdatePlan) -> Result<(), String> {
    let current = env!("PRODUCT_VERSION");
    let latest = latest_release(current).await?;
    let label = lca_ui::sanitize_text(&latest.label);
    if plan.changelog {
        if latest.notes.is_empty() {
            println!("lca {label}: no notes");
        } else {
            println!("lca {label}:\n{}", latest.notes);
        }
    }
    if plan.check_only {
        match latest.newer {
            Some(true) => println!("update available: lca {current} -> {label}"),
            Some(false) => println!("lca {current} is current"),
            None => println!(
                "the unstable release does not say which commit it holds; lca update installs it"
            ),
        }
        return Ok(());
    }
    let newer = match latest.newer {
        Some(newer) => newer,
        None => true,
    };
    if !plan.force && !newer {
        println!("lca {current} is current");
        return Ok(());
    }
    let exe =
        std::env::current_exe().map_err(|err| format!("cannot find the running program: {err}"))?;
    let target = install_target(&exe, current)?;
    #[cfg(unix)]
    let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
    println!("updating {}", exe.display());
    install_binary(&target).await?;
    Ok(())
}

/// Fetch the installer and execute it with inherited stdio: the
/// `lca <old> -> <new>` line and the checksum verification are the
/// installer's own (gate 10 covers that script, not this caller).
async fn install_binary(target: &InstallTarget) -> Result<(), String> {
    let script = lca_registry::plain_get(INSTALLER_BASE)
        .await
        .map_err(|err| format!("cannot fetch the installer: {err}"))?;
    run_installer(&script, target)
}

/// Run the installer from a new folder that only this user can read, and
/// remove the folder afterwards (gh #761, gh #729).
///
/// The folder is created exclusively by `tempfile` with a random name and
/// `0700` on Unix; the script is created through `create_private`, synced, and
/// its handle dropped before the shell starts. The temp folder removes itself
/// on every path.
pub fn run_installer(script: &[u8], target: &InstallTarget) -> Result<(), String> {
    use std::io::Write as _;
    let stage = |err: std::io::Error| format!("cannot stage the installer: {err}");
    let mut builder = tempfile::Builder::new();
    builder.prefix("lca-update-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let dir = builder.tempdir().map_err(stage)?;
    let path = dir.path().join(INSTALLER_NAME);
    {
        let mut file = lca_permissions::create_private(&path).map_err(stage)?;
        file.write_all(script)
            .and_then(|()| file.sync_all())
            .map_err(stage)?;
    }
    let status = installer_command(&path, target)
        .status()
        .map_err(|err| format!("cannot run the installer: {err}"))?;
    let retry = one_liner(Some(target), target.unstable);
    match status.code() {
        Some(0) => Ok(()),
        Some(code) => Err(format!(
            "the installer exited with code {code}. To run it yourself: {retry}"
        )),
        None => Err(format!(
            "the installer was stopped by a signal. To run it yourself: {retry}"
        )),
    }
}

#[cfg(unix)]
fn installer_command(script: &Path, target: &InstallTarget) -> std::process::Command {
    let mut command = std::process::Command::new("sh");
    command.arg(script);
    command.arg("--install-dir").arg(&target.folder);
    command.arg("--no-path");
    if target.unstable {
        command.arg("--unstable");
    }
    command
}

#[cfg(windows)]
fn installer_command(script: &Path, target: &InstallTarget) -> std::process::Command {
    let mut command = std::process::Command::new("powershell");
    command
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(script)
        .arg("-InstallDir")
        .arg(&target.folder)
        .arg("-NoPath");
    if target.unstable {
        command.arg("-Unstable");
    }
    // Started from PowerShell 7, lca inherits that version's module folders.
    // Windows PowerShell then finds modules it cannot load, Get-FileHash
    // among them. Without the variable it uses its own (gh #729).
    command.env_remove("PSModulePath");
    command
}

async fn run_extensions() -> i32 {
    let tree = lca_registry::InstallTree::new(crate::data_dir().join("extensions"));
    crate::ext::update_all(&tree).await
}

async fn run_models() -> i32 {
    // Gh #50: LCA keeps no versioned models catalog on disk (provider
    // lists are live); what refreshes is the catalog documents the
    // provider metadata rides: the official document plus configured
    // customs, refetched past the read cache. This also warms the
    // `/extensions` hub cache.
    let data = crate::data_dir();
    let user_file = data.join("config.toml");
    let customs = match lca_config::Config::load(&lca_config::LoadInput {
        user_file: user_file.is_file().then_some(user_file),
        ..Default::default()
    }) {
        Ok(config) => config.extensions_catalogs().to_vec(),
        Err(err) => {
            eprintln!("error: cannot read the configuration: {err}");
            return crate::exit::INTERNAL;
        }
    };
    let mut sources = vec![crate::tui::official_source()];
    sources.extend(customs.iter().map(|custom| lca_registry::CatalogSource {
        id: custom.id.clone(),
        name: custom.name.clone(),
        url: Some(custom.url.clone()),
    }));
    let mut code = crate::exit::OK;
    for source in &sources {
        // Gh #348: the id is untrusted configuration; an invalid one is
        // reported and skipped, never joined onto a path.
        let cache = match lca_registry::source_cache_path(&data, source) {
            Ok(cache) => cache,
            Err(err) => {
                eprintln!("error: {}: {err}", source.name);
                code = crate::exit::INTERNAL;
                continue;
            }
        };
        match lca_registry::fetch_catalog(source, &cache, true).await {
            Ok(entries) => println!("{}: {} entries", source.name, entries.len()),
            Err(err) => {
                eprintln!("error: {}: {err}", source.name);
                code = crate::exit::INTERNAL;
            }
        }
    }
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    // Verifies: gh #50 - every flag combination routes to its jobs;
    // bare `update` is the binary itself, `--all` is everything.
    #[test]
    fn update_flags_route_to_their_jobs() {
        assert_eq!(
            plan(false, false, false, false, false, false),
            UpdatePlan {
                check_only: false,
                this_binary: true,
                extensions: false,
                models: false,
                force: false,
                changelog: false,
            }
        );
        assert!(plan(false, true, false, false, false, false).extensions);
        assert!(
            !plan(false, true, false, false, false, false).this_binary,
            "a scoped update leaves the binary alone"
        );
        let all = plan(false, false, false, true, false, false);
        assert!(all.this_binary && all.extensions && all.models);
        let scoped = plan(false, true, true, false, false, false);
        assert!(!scoped.this_binary && scoped.extensions && scoped.models);
        assert!(plan(true, false, false, false, false, false).check_only);
        assert!(plan(false, false, false, false, true, false).force);
        assert!(plan(false, false, false, false, false, true).changelog);
    }

    // Verifies: gh #50 - the condensed notes are the first lines,
    // capped; an empty body says so by being empty.
    #[test]
    fn condensed_notes_take_the_head_and_cap() {
        let body = "\n# 0.7.0\n\n- one\n- two\n";
        assert_eq!(condense_notes(body), "# 0.7.0\n- one\n- two");
        assert!(condense_notes("").is_empty());
        assert!(condense_notes(&"x\n".repeat(2000)).len() <= 1500);
    }

    // Verifies: gh #673 - `--offline update` (and every scoped/all form)
    // refuses before any request with the CLI's actionable copy.
    #[tokio::test]
    async fn offline_update_refuses_every_plan_before_any_request() {
        for plan in [
            plan(true, false, false, false, false, false),
            plan(false, true, false, false, false, false),
            plan(false, false, true, false, false, false),
            plan(false, false, false, true, false, false),
        ] {
            assert_eq!(
                run(plan, true).await,
                crate::exit::USAGE,
                "offline refuses the update plan"
            );
        }
    }

    // Verifies: gh #765 - each channel asks its own feed.
    #[test]
    fn every_channel_has_its_own_feed() {
        assert!(
            feed_url(Channel::Release).ends_with("/releases/latest"),
            "a release asks for the newest release"
        );
        assert!(
            feed_url(Channel::Unstable).ends_with("/releases/tags/unstable"),
            "an unstable build asks for the rolling release"
        );
    }

    // Verifies: gh #765 - the retry command names the folder and channel and
    // quotes a single quote in the folder for its shell.
    #[test]
    fn the_one_line_command_quotes_the_folder() {
        let target = InstallTarget {
            folder: PathBuf::from("/tmp/opt's tools"),
            unstable: true,
        };
        let line = one_liner(Some(&target), true);
        #[cfg(unix)]
        {
            assert!(
                line.contains("--install-dir '/tmp/opt'\\''s tools'"),
                "{line}"
            );
            assert!(line.ends_with("--unstable"), "{line}");
            assert_eq!(
                one_liner(None, false),
                "curl -fsSL https://raw.githubusercontent.com/misaalanshori/lca/main/install.sh | sh"
            );
        }
        #[cfg(windows)]
        {
            assert!(line.contains("-InstallDir '/tmp/opt''s tools'"), "{line}");
            assert!(line.ends_with("-Unstable"), "{line}");
        }
    }

    // Verifies: gh #729 - starting the Windows updater from PowerShell 7 does
    // not hand Windows PowerShell 5.1 that version's module folders, so
    // Get-FileHash resolves to the shell's own module.
    #[cfg(windows)]
    #[test]
    fn the_installer_does_not_inherit_module_folders() {
        let target = InstallTarget {
            folder: PathBuf::from("C:/tools"),
            unstable: false,
        };
        let mut found = false;
        for (key, value) in super::installer_command(Path::new("install.ps1"), &target).get_envs() {
            if key.to_string_lossy().eq_ignore_ascii_case("PSModulePath") {
                assert!(value.is_none(), "PSModulePath is removed for the child");
                found = true;
            }
        }
        assert!(
            found,
            "the installer command names PSModulePath for removal"
        );
    }
}
