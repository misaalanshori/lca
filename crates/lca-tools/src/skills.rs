//! Host-side skills (FR-CTX-2, ADR-0030): the three-source merge.
//!
//! Skills are prompt-assembly data, so the host reads them (ADR-0030's
//! reader table): the workspace's `.lca/skills/<name>/SKILL.md`, the
//! user's skills directory, and every installed extension package's
//! `resources/skills/<name>/SKILL.md`. Project beats user beats extension,
//! first name wins; every injected skill names its source so a model can
//! weigh a project instruction above a packaged one.
//!
//! The `SKILL.md` format is the standard Claude one: leading `key: value`
//! header lines (the first is the name, a `match:` line lists
//! comma-separated trigger words), then a `---` line, then the body.
//!
//! The frontmatter parser is **not** this crate's any more: both this host merge and
//! the `skills` extension call `lca_protocol::skills::parse_skill_text` (gh #156,
//! gh #304), which is why the old `ponytail:` note about a duplicated parser was
//! deleted here (gh #339 finding 7) - it described a copy that no longer exists.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use lca_protocol::{ChatMessage, ContentBlock, MessageRole};

/// Where a project's skills live, relative to the workspace root.
pub const SKILLS_DIR: &str = ".lca/skills";

/// What a withheld project contribution says, once per session (gh #634).
///
/// Silence would be indistinguishable from "this project has no skills", and
/// only one of those is the reader's to fix.
pub const UNTRUSTED_NOTICE: &str =
    "workspace skills are not loaded because this folder is not trusted (run /trust to allow them)";

/// The three skill sources, highest precedence first.
#[derive(Debug, Clone, Default)]
pub struct SkillsRoots {
    /// The workspace root; `.lca/skills` inside it is the project source.
    pub project: PathBuf,
    /// Whether the workspace is trusted (ADR-0039).
    ///
    /// Defaults to **false** (deny by default): the project source then
    /// contributes nothing and its directory is never read, which is what keeps
    /// a cloned repository from pinning its own instructions into the prompt
    /// (gh #634 - the class slice 1 closed for memory and rules). The other
    /// sources are the user's own files and installed packages, which the user
    /// chose, so they are not gated here.
    pub project_trusted: bool,
    /// The user's skills directory (`<config>/skills`).
    pub user: PathBuf,
    /// The extension install tree; each package may carry
    /// `resources/skills/<name>/SKILL.md`.
    pub extensions: PathBuf,
    /// Extension names disabled for this project (FR-PROV-9): a disabled
    /// package contributes no skills, per the threat model's promise that
    /// disabling removes its skill pack.
    pub disabled: Vec<String>,
    /// One-run `--skill` paths (gh #70): files or directories, highest
    /// precedence (explicit beats discovered).
    pub extra: Vec<PathBuf>,
    /// Per-package resource selections for this project (gh #59):
    /// extension name -> its `+path`/`-path`/`!glob` rules. Absent
    /// means unfiltered; only package skills consult it.
    pub resource_selection: std::collections::BTreeMap<String, ResourceSelection>,
}

/// One package's resource selection (gh #59, pi's `packages.md`
/// resource narrowing): rules over resource rel-paths
/// (`skills/foo/SKILL.md`). `+path` includes a file exactly or a
/// directory subtree, `-path` excludes the same shapes, `!pattern`
/// excludes glob matches (`*` stays in its segment, via
/// [`crate::glob_matcher`]).
#[derive(Debug, Clone, Default)]
pub struct ResourceSelection {
    include: Vec<String>,
    exclude: Vec<String>,
    exclude_globs: Vec<globset::GlobMatcher>,
    /// The `!` rules in the order they parsed, so a hidden row can name the
    /// original pattern (a matcher cannot be printed back).
    exclude_glob_rules: Vec<String>,
}

/// Why a package's resource-selection rules were refused (gh #571).
#[derive(Debug, thiserror::Error)]
pub enum ResourceSelectionError {
    /// The rule string was empty.
    #[error("empty resource rule")]
    Empty,
    /// The rule had a sigil but no path.
    #[error("empty resource rule `{0}`")]
    EmptyNamed(String),
    /// The glob after `!` did not compile.
    #[error("bad glob `{rule}`: {glob}")]
    BadGlob {
        /// The full rule as written.
        rule: String,
        /// Why the glob did not compile.
        glob: crate::GlobPatternError,
    },
    /// The rule did not start with `+`, `-` or `!`.
    #[error("resource rule `{0}` needs a `+`, `-`, or `!` prefix")]
    MissingSigil(String),
}

/// Parse rule strings; `Err` names the bad rule (the `ext config`
/// seam refuses it before anything is written).
pub fn parse_resource_selection(
    rules: &[String],
) -> Result<ResourceSelection, ResourceSelectionError> {
    let mut selection = ResourceSelection::default();
    for rule in rules {
        let mut chars = rule.chars();
        let Some(sigil) = chars.next() else {
            return Err(ResourceSelectionError::Empty);
        };
        let path = chars.as_str();
        if path.is_empty() {
            return Err(ResourceSelectionError::EmptyNamed(rule.clone()));
        }
        match sigil {
            '+' => selection.include.push(path.to_string()),
            '-' => selection.exclude.push(path.to_string()),
            '!' => {
                selection
                    .exclude_globs
                    .push(crate::glob_matcher(path).map_err(|glob| {
                        ResourceSelectionError::BadGlob {
                            rule: rule.clone(),
                            glob,
                        }
                    })?);
                selection.exclude_glob_rules.push(path.to_string());
            }
            _ => {
                return Err(ResourceSelectionError::MissingSigil(rule.clone()));
            }
        }
    }
    Ok(selection)
}

/// Whether resource `path` loads under `selection`: with no `+`
/// rules, everything loads unless a `-`/`!` rule hits; with `+`
/// rules, a path must sit under one (then still dodge `-`/`!`). A
/// rule names a file exactly or a directory subtree (`+skills` opens
/// the whole kind); `!` globs match whole paths.
/// Filters narrow the package manifest: they never expose a path
/// the package does not ship.
pub fn resource_allowed(selection: &ResourceSelection, path: &str) -> bool {
    resource_hiding_rule(selection, path).is_none()
}

/// The rule string (sigil included) that keeps `path` from loading under
/// `selection`, or `None` when it loads. The same predicate as
/// [`resource_allowed`], read backwards so a `/config` row can say which
/// pattern hid a resource instead of showing an unexplained absence.
#[must_use]
pub fn resource_hiding_rule(selection: &ResourceSelection, path: &str) -> Option<String> {
    fn under(rule: &str, path: &str) -> bool {
        path == rule || path.starts_with(&format!("{rule}/"))
    }
    if let Some(rule) = selection.exclude.iter().find(|rule| under(rule, path)) {
        return Some(format!("-{rule}"));
    }
    for (rule, glob) in selection
        .exclude_glob_rules
        .iter()
        .zip(&selection.exclude_globs)
    {
        if glob.is_match(path) {
            return Some(format!("!{rule}"));
        }
    }
    if !selection.include.is_empty() && !selection.include.iter().any(|rule| under(rule, path)) {
        return Some(format!("+{}", selection.include.join(" +")));
    }
    None
}

/// Where a skill came from, for attribution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillSource {
    /// The workspace's `.lca/skills`.
    Project,
    /// The user's skills directory.
    User,
    /// A package's `resources/skills`, named.
    Extension(String),
    /// A `--skill` path (gh #70).
    Cli,
}

impl SkillSource {
    /// The attribution phrase: "project", "user", or "extension `name`".
    pub fn label(&self) -> String {
        match self {
            SkillSource::Project => "project".to_string(),
            SkillSource::User => "user".to_string(),
            SkillSource::Extension(name) => format!("extension `{name}`"),
            SkillSource::Cli => "command line".to_string(),
        }
    }
}

/// One parsed skill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    /// The `name:` header, else the directory name.
    pub name: String,
    /// The one-line `description:` header (the routing line the catalog
    /// advertises; empty when the file has none).
    pub description: String,
    /// Lowercase trigger words from `match:`.
    pub match_words: Vec<String>,
    /// False when `disable-model-invocation: true`: explicit `/skill:`
    /// invocation only, never the catalog, the model paths, or matched
    /// injection (pi parity).
    pub model_invocable: bool,
    /// The instruction body after the `---` line.
    pub body: String,
    /// Where it came from.
    pub source: SkillSource,
}

/// Parse one `SKILL.md` (the standard Claude format): the shared
/// frontmatter parser (`lca-protocol`), plus this merge's source.
pub fn parse_skill(fallback_name: &str, source: SkillSource, text: &str) -> Skill {
    let parsed = lca_protocol::skills::parse_skill_text(fallback_name, text);
    Skill {
        name: parsed.name,
        description: parsed.description,
        match_words: parsed.match_words,
        model_invocable: parsed.model_invocable,
        body: parsed.body,
        source,
    }
}

/// A directory the scan could not read, with the OS's reason (gh #629 §2).
///
/// The scan skips what it cannot read - a skill tree is best-effort - but an empty
/// source that is empty *because* of a permission error must not look like a source
/// with no skills, which is why the reason is carried instead of dropped.
pub type Unreadable = Vec<(PathBuf, String)>;

/// Every `SKILL.md` under one directory's immediate subdirectories.
fn skills_in(
    dir: &Path,
    source: impl Fn(&str) -> SkillSource,
    unreadable: &mut Unreadable,
) -> Vec<Skill> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        // A missing directory is normal (most sources do not exist); a directory
        // that exists and cannot be listed is the case worth naming.
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(err) => {
            unreadable.push((dir.to_path_buf(), err.to_string()));
            return Vec::new();
        }
    };
    let mut names: Vec<String> = entries
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
        .into_iter()
        .filter_map(|name| {
            let text = std::fs::read_to_string(dir.join(&name).join("SKILL.md")).ok()?;
            Some(parse_skill(&name, source(&name), &text))
        })
        .collect()
}

/// One `--skill` path as skills (gh #70): a directory reads like
/// any skill dir; a `.md` file reads as one skill named by its stem
/// (`SKILL.md` takes its parent's name). Anything else contributes
/// nothing (bad paths refuse up front, in `run`).
fn skills_at(path: &Path, unreadable: &mut Unreadable) -> Vec<Skill> {
    if path.is_dir() {
        // The directory is usually the skill itself (`SKILL.md`
        // inside, named by the directory); otherwise it reads as a
        // container of skills, like every discovery dir.
        if let Ok(text) = std::fs::read_to_string(path.join("SKILL.md"))
            && let Some(name) = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .filter(|name| !name.is_empty())
        {
            return vec![parse_skill(&name, SkillSource::Cli, &text)];
        }
        return skills_in(path, |_| SkillSource::Cli, unreadable);
    }
    if !path.is_file() || !path.extension().is_some_and(|ext| ext == "md") {
        return Vec::new();
    }
    let name = if path.file_name().is_some_and(|name| name == "SKILL.md") {
        path.parent()
            .and_then(|parent| parent.file_name())
            .map(|name| name.to_string_lossy().into_owned())
    } else {
        path.file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
    };
    let (Some(name), Ok(text)) = (name, std::fs::read_to_string(path)) else {
        return Vec::new();
    };
    if name.is_empty() {
        return Vec::new();
    }
    vec![parse_skill(&name, SkillSource::Cli, &text)]
}

/// Collect the sources with precedence (gh #70: command line first,
/// then project > user > extension), first name wins, sorted by name
/// within a source for determinism.
pub fn collect(roots: &SkillsRoots) -> Vec<Skill> {
    collect_with_report(roots).skills
}

/// What one scan found, and the directories it could not read (gh #629 §2).
#[derive(Debug, Default, Clone)]
pub struct Scan {
    /// The skills, in precedence order.
    pub skills: Vec<Skill>,
    /// Directories that could not be listed, with the OS's reason.
    pub unreadable: Unreadable,
}

/// [`collect`] with the reason a source contributed nothing: the cache keeps it so
/// a caller can say why a skill is missing instead of silently offering fewer.
pub fn collect_with_report(roots: &SkillsRoots) -> Scan {
    let mut skills: Vec<Skill> = Vec::new();
    let mut unreadable: Unreadable = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    let mut add = |found: Vec<Skill>, seen: &mut HashSet<String>| {
        for skill in found {
            if seen.insert(skill.name.clone()) {
                skills.push(skill);
            }
        }
    };
    // gh #70: explicit `--skill` paths win over everything
    // discovered. Bad paths never reach here (`run` refuses them up
    // front), so a file that vanished mid-run reads like any other
    // unreadable skill: skipped, like `skills_in` skips.
    for path in &roots.extra {
        add(skills_at(path, &mut unreadable), &mut seen);
    }

    // Gh #634: an untrusted project contributes nothing, and its files are not
    // opened at all - the gate is before the read, not after it.
    if roots.project_trusted && !roots.project.as_os_str().is_empty() {
        add(
            skills_in(
                &roots.project.join(SKILLS_DIR),
                |_| SkillSource::Project,
                &mut unreadable,
            ),
            &mut seen,
        );
    }
    if !roots.user.as_os_str().is_empty() {
        add(
            skills_in(&roots.user, |_| SkillSource::User, &mut unreadable),
            &mut seen,
        );
    }
    if !roots.extensions.as_os_str().is_empty() {
        let mut names: Vec<String> = std::fs::read_dir(&roots.extensions)
            .map(|entries| {
                entries
                    .filter_map(|entry| entry.ok())
                    .filter(|entry| entry.path().is_dir())
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        for name in names {
            if roots.disabled.iter().any(|disabled| disabled == &name) {
                continue;
            }
            let dir = roots
                .extensions
                .join(&name)
                .join("resources")
                .join("skills");
            let source = SkillSource::Extension(name.clone());
            // Gh #59: the project's per-package selection narrows
            // which skill files load, decided on the full `SKILL.md`
            // path: `+skills` opens a kind, `+skills/foo` a subtree,
            // `-`/`!` punch holes through either shape.
            let selected = roots.resource_selection.get(&name);
            let mut skills: Vec<String> = match std::fs::read_dir(&dir) {
                Ok(entries) => entries
                    .filter_map(|entry| entry.ok())
                    .filter(|entry| entry.path().is_dir())
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .filter(|skill| {
                        selected.is_none_or(|rules| {
                            resource_allowed(rules, &format!("skills/{skill}/SKILL.md"))
                        })
                    })
                    .collect(),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
                Err(err) => {
                    unreadable.push((dir.clone(), err.to_string()));
                    Vec::new()
                }
            };
            skills.sort();
            for skill in skills {
                let text = std::fs::read_to_string(dir.join(&skill).join("SKILL.md")).ok();
                if let Some(text) = text {
                    add(vec![parse_skill(&skill, source.clone(), &text)], &mut seen);
                }
            }
            continue;
        }
    }
    Scan { skills, unreadable }
}

/// Whether an untrusted project is withholding skills: the two facts a notice
/// needs, so a folder that ships no skills stays silent (gh #634).
pub fn project_skills_withheld(roots: &SkillsRoots) -> bool {
    !roots.project_trusted
        && !roots.project.as_os_str().is_empty()
        && roots.project.join(SKILLS_DIR).is_dir()
}

/// Whether a skill matches: any trigger word appears in the latest user message
/// as a **whole word**, case-insensitively.
///
/// Gh #634: this used to be substring containment, so a skill keyed `git` was
/// offered for `digital`. The rule is
/// [`lca_protocol::skills::contains_word`]'s, and it is shared with the
/// `skills` extension so the host merge and the sandboxed form cannot disagree.
pub fn skill_matches(skill: &Skill, latest_user: &str) -> bool {
    let haystack = latest_user.to_lowercase();
    skill
        .match_words
        .iter()
        .any(|word| lca_protocol::skills::contains_word(&haystack, word))
}

/// One fingerprinted spot: a path plus its mtime millis (`None` when
/// the path is absent) and, for directories, the child count (an
/// add/remove changes the count even on coarse-mtime filesystems).
/// Sorted by path, so equality is order-free.
type Fingerprint = Vec<(PathBuf, Option<u128>, Option<usize>)>;

/// The scan cache (gh #153): per-round `collect` walks the same trees
/// the turn just walked. The fingerprint (mtimes plus child counts,
/// no file reads) decides freshness; a stale cache re-scans off the
/// runtime threads via `rt::blocking`.
#[derive(Debug, Default)]
pub struct SkillCache {
    fingerprint: Fingerprint,
    skills: Vec<Skill>,
    /// Directories the last scan could not read, with the OS's reason (gh #629
    /// §2). Carried so a caller can say why a skill is missing - a permission
    /// error is not "this source has no skills".
    unreadable: Unreadable,
}

impl SkillCache {
    /// An empty cache: the first collect always scans.
    pub fn new() -> Self {
        Self::default()
    }

    /// Directories the last scan could not read, with the OS's reason (gh #629
    /// §2). Empty when every source was readable.
    pub fn unreadable(&self) -> &[(PathBuf, String)] {
        &self.unreadable
    }

    /// Whether the cache matches the trees right now (blocking stat
    /// calls: tests and sync callers; the async turn uses
    /// [`SkillCache::collect_cached`], whose freshness probe runs on
    /// `rt::fs`).
    pub fn is_fresh(&self, roots: &SkillsRoots) -> bool {
        self.fingerprint == fingerprint_sync(roots)
    }

    /// The cached skills when fresh, else a re-scan: the turn's
    /// per-round entry point. Freshness probes run on `rt::fs`; the
    /// scan itself runs on `rt::blocking`, never a runtime thread.
    pub async fn collect_cached(
        cache: &std::sync::Mutex<SkillCache>,
        roots: &SkillsRoots,
    ) -> Vec<Skill> {
        let fingerprint = fingerprint_async(roots).await;
        {
            let guard = cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if guard.fingerprint == fingerprint {
                return guard.skills.clone();
            }
        }
        let owned = roots.clone();
        let scan = crate::rt::blocking(move || collect_with_report(&owned))
            .await
            .unwrap_or_default();
        if let Ok(mut guard) = cache.lock() {
            guard.fingerprint = fingerprint;
            guard.skills = scan.skills.clone();
            guard.unreadable = scan.unreadable;
        }
        scan.skills
    }
}
fn candidate_dirs(roots: &SkillsRoots) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for path in &roots.extra {
        dirs.push(path.clone());
    }
    if roots.project_trusted && !roots.project.as_os_str().is_empty() {
        dirs.push(roots.project.join(SKILLS_DIR));
    }
    if !roots.user.as_os_str().is_empty() {
        dirs.push(roots.user.clone());
    }
    if !roots.extensions.as_os_str().is_empty() {
        // Package skill dirs, mirroring `collect`'s traversal minus
        // the file reads (a blocking `read_dir` here would defeat
        // the cache; the sync twin below walks the same list).
        if let Ok(entries) = std::fs::read_dir(&roots.extensions) {
            let mut names: Vec<String> = entries
                .filter_map(|entry| entry.ok())
                .filter(|entry| entry.path().is_dir())
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            for name in names {
                if roots.disabled.iter().any(|disabled| disabled == &name) {
                    continue;
                }
                dirs.push(
                    roots
                        .extensions
                        .join(&name)
                        .join("resources")
                        .join("skills"),
                );
            }
        }
    }
    dirs
}

/// Fingerprint one tree: its own stat plus every entry's name and
/// stat (file content changes move file mtimes; adds/removes move
/// the dir mtime and count).
fn fingerprint_sync(roots: &SkillsRoots) -> Fingerprint {
    let mut fingerprint = Vec::new();
    for dir in candidate_dirs(roots) {
        fingerprint.push((dir.clone(), mtime_sync(&dir), count_sync(&dir)));
        if let Ok(entries) = std::fs::read_dir(&dir) {
            let mut names: Vec<String> = entries
                .filter_map(|entry| entry.ok())
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            for name in names {
                let path = dir.join(&name);
                fingerprint.push((path.clone(), mtime_sync(&path), count_sync(&path)));
                // Skill bodies are one level down (`<name>/SKILL.md`).
                if path.is_dir()
                    && let Ok(inner) = std::fs::read_dir(&path)
                {
                    let mut files: Vec<String> = inner
                        .filter_map(|entry| entry.ok())
                        .map(|entry| entry.file_name().to_string_lossy().into_owned())
                        .collect();
                    files.sort();
                    for file in files {
                        let child = path.join(&file);
                        fingerprint.push((child.clone(), mtime_sync(&child), None));
                    }
                }
            }
        }
    }
    fingerprint
}

fn mtime_sync(path: &Path) -> Option<u128> {
    std::fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|age| age.as_millis())
}

fn count_sync(path: &Path) -> Option<usize> {
    // Exactly `count_async`'s shape (gh #629 §2): a path that cannot be listed is
    // `None`, not `Some(0)`. The old `is_dir()` pre-check plus `unwrap_or(0)`
    // reported an **unreadable** directory as an **empty** one, so the sync and
    // async fingerprints disagreed on the same tree - the sync one called a
    // permission error "no children", the async one called it "not a directory" -
    // and a cache built by one never matched the other.
    std::fs::read_dir(path).ok().map(|entries| entries.count())
}

/// The async twin of [`fingerprint_sync`], on `rt::fs`: same
/// paths, same shape, no blocking call. The two must not drift: both
/// walk `candidate_dirs` plus two levels, dir counts included.
async fn fingerprint_async(roots: &SkillsRoots) -> Fingerprint {
    let mut fingerprint = Vec::new();
    for dir in candidate_dirs_async(roots).await {
        fingerprint.push((
            dir.clone(),
            mtime_async(&dir).await,
            count_async(&dir).await,
        ));
        if let Ok(entries) = crate::rt::fs::read_dir(&dir).await {
            let mut names: Vec<String> = entries.into_iter().map(|entry| entry.name).collect();
            names.sort();
            for name in names {
                let path = dir.join(&name);
                fingerprint.push((
                    path.clone(),
                    mtime_async(&path).await,
                    count_async(&path).await,
                ));
                if count_async(&path).await.is_some()
                    && let Ok(inner) = crate::rt::fs::read_dir(&path).await
                {
                    let mut files: Vec<String> =
                        inner.into_iter().map(|entry| entry.name).collect();
                    files.sort();
                    for file in files {
                        let child = path.join(&file);
                        fingerprint.push((child.clone(), mtime_async(&child).await, None));
                    }
                }
            }
        }
    }
    fingerprint
}

/// The async twin of [`candidate_dirs`]: same list, but the
/// extensions packages list through `rt::fs`.
async fn candidate_dirs_async(roots: &SkillsRoots) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for path in &roots.extra {
        dirs.push(path.clone());
    }
    if roots.project_trusted && !roots.project.as_os_str().is_empty() {
        dirs.push(roots.project.join(SKILLS_DIR));
    }
    if !roots.user.as_os_str().is_empty() {
        dirs.push(roots.user.clone());
    }
    if !roots.extensions.as_os_str().is_empty()
        && let Ok(entries) = crate::rt::fs::read_dir(&roots.extensions).await
    {
        let mut names: Vec<String> = entries
            .into_iter()
            .filter(|entry| entry.is_dir)
            .map(|entry| entry.name)
            .collect();
        names.sort();
        for name in names {
            if roots.disabled.iter().any(|disabled| disabled == &name) {
                continue;
            }
            dirs.push(
                roots
                    .extensions
                    .join(&name)
                    .join("resources")
                    .join("skills"),
            );
        }
    }
    dirs
}

async fn mtime_async(path: &Path) -> Option<u128> {
    crate::rt::fs::metadata(path)
        .await
        .ok()?
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|age| age.as_millis())
}

async fn count_async(path: &Path) -> Option<usize> {
    // `is_dir` would block: list instead, and read absence as not-a-dir.
    crate::rt::fs::read_dir(path)
        .await
        .ok()
        .map(|entries| entries.len())
}

/// The skill catalog: one advertised line per model-invocable skill -
/// name, one-line description, source attribution. Bodies never ride it
/// (gh #43: advertise by default, load bodies on demand). The model's
/// way in names the loader: the `skill` tool, or `/skill:name`.
pub fn catalog(skills: &[Skill]) -> String {
    let mut out =
        String::from("Available skills (load one with the `skill` tool or `/skill:name`):\n");
    for skill in skills.iter().filter(|skill| skill.model_invocable) {
        out.push_str("- ");
        out.push_str(&skill.name);
        if !skill.description.is_empty() {
            out.push_str(" — ");
            out.push_str(&skill.description);
        }
        out.push_str(" (from ");
        out.push_str(&skill.source.label());
        out.push_str(")\n");
    }
    out
}

/// A skill's full body by name, through the same files the merge reads:
/// precedence first, so a project body shadows a user one with its name.
/// Explicit invocation always loads, restricted or not - the flag gates
/// the model's paths, never `/skill:`.
pub fn load_body(roots: &SkillsRoots, name: &str) -> Option<String> {
    collect(roots)
        .into_iter()
        .find(|skill| skill.name == name)
        .map(|skill| skill.body)
}

/// The injection: every matched skill becomes one appended message, each
/// naming its source. Appended, never edited in place, so the stable cache
/// region is untouched by construction (Phase 4 exit clause 4).
///
/// The role is `User` for the reason gh #299 records: every provider
/// builder joins all `System` messages into the vendor's top-level
/// `system` / `systemInstruction`, so a trailing `System` message is not
/// appended at all - it is hoisted into the ROOT prompt, which grows on a
/// match and shrinks on the next turn that matches nothing (a KV-cache
/// bust in both directions; ADR-0017, FR-CACHE-5/6). The
/// `[skill instructions]` wrapper is the shape the model reads as
/// injected context.
pub fn injection(matched: &[&Skill]) -> Option<ChatMessage> {
    if matched.is_empty() {
        return None;
    }
    let mut text = String::new();
    for skill in matched {
        text.push_str("[skill ");
        text.push_str(&skill.name);
        text.push_str(" from ");
        text.push_str(&skill.source.label());
        text.push_str("]\n");
        text.push_str(&skill.body);
        text.push_str("\n\n");
    }
    Some(ChatMessage::text(
        MessageRole::User,
        format!("[skill instructions]\n{}", text.trim_end()),
    ))
}

/// The whole host-side transform: find the latest user message, select the
/// matches, append the attributed injection - but only when the caller
/// opted into matched injection (gh #43: the default is the catalog,
/// not full text). Restricted skills never inject, opted in or not.
pub fn transform(
    mut messages: Vec<ChatMessage>,
    skills: &[Skill],
    inject_matched: bool,
) -> Vec<ChatMessage> {
    if !inject_matched {
        return messages;
    }
    let latest_user = messages
        .iter()
        .rev()
        .find(|message| message.role == MessageRole::User)
        .map(|message| {
            message
                .content
                .iter()
                .filter_map(|block| match block {
                    ContentBlock::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default();
    let matched: Vec<&Skill> = skills
        .iter()
        .filter(|skill| skill.model_invocable && skill_matches(skill, &latest_user))
        .collect();
    if let Some(injection) = injection(&matched) {
        messages.push(injection);
    }
    messages
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(list: &[&str]) -> ResourceSelection {
        parse_resource_selection(&list.iter().map(|rule| rule.to_string()).collect::<Vec<_>>())
            .expect("valid rules")
    }

    // Verifies: gh #59 - rule parsing: `+`/`-` exact paths, `!` globs;
    // anything else is a named error for the `ext config` seam.
    #[test]
    fn resource_rules_parse_and_reject() {
        assert!(parse_resource_selection(&[]).is_ok());
        assert!(parse_resource_selection(&["x".to_string()]).is_err());
        assert!(parse_resource_selection(&["".to_string()]).is_err());
        assert!(parse_resource_selection(&["+".to_string()]).is_err());
        assert!(parse_resource_selection(&["![invalid".to_string()]).is_err());
        let parsed = rules(&["+skills/keep", "-skills/drop", "!skills/tmp*"]);
        assert_eq!(parsed.include, vec!["skills/keep".to_string()]);
        assert_eq!(parsed.exclude, vec!["skills/drop".to_string()]);
        assert_eq!(parsed.exclude_globs.len(), 1);
    }

    // Verifies: gh #59 - matching: unfiltered loads all; `+` narrows
    // to exact paths; `-`/`!` punch holes through either shape.
    #[test]
    fn resource_rules_allow_and_deny() {
        let open = rules(&[]);
        assert!(resource_allowed(&open, "skills/a/SKILL.md"));
        let narrowed = rules(&["+skills/a", "+skills/b/SKILL.md"]);
        assert!(resource_allowed(&narrowed, "skills/a/SKILL.md"));
        assert!(resource_allowed(&narrowed, "skills/b/SKILL.md"));
        assert!(!resource_allowed(&narrowed, "skills/c/SKILL.md"));
        let holed = rules(&["-skills/a/SKILL.md", "!skills/tmp*/**"]);
        assert!(!resource_allowed(&holed, "skills/a/SKILL.md"));
        assert!(!resource_allowed(&holed, "skills/tmp-1/SKILL.md"));
        assert!(resource_allowed(&holed, "skills/b/SKILL.md"));
        let both = rules(&["+skills/a", "-skills/a/SKILL.md"]);
        assert!(!resource_allowed(&both, "skills/a/SKILL.md"));
    }

    // Verifies: gh #397 - the hiding rule keeps its sigil and text, so a
    // `/config` row names the exact `-`/`!` entry that hid the resource (a
    // matcher cannot be printed back), and an allowed path names none.
    #[test]
    fn a_hiding_rule_names_the_minus_and_bang_patterns() {
        let holed = rules(&["-skills/a/SKILL.md", "!skills/tmp*/**"]);
        assert_eq!(
            resource_hiding_rule(&holed, "skills/a/SKILL.md").as_deref(),
            Some("-skills/a/SKILL.md")
        );
        assert_eq!(
            resource_hiding_rule(&holed, "skills/tmp-1/SKILL.md").as_deref(),
            Some("!skills/tmp*/**")
        );
        assert_eq!(resource_hiding_rule(&holed, "skills/b/SKILL.md"), None);
        let narrowed = rules(&["+skills/a"]);
        assert_eq!(
            resource_hiding_rule(&narrowed, "skills/b/SKILL.md").as_deref(),
            Some("+skills/a")
        );
    }
}
