//! The skill-scan cache (gh #153): the turn's per-round assembly
//! reuses scans until the skill trees change, so `assemble_request`
//! never blocks on directory walks.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use lca_tools::skills::{SkillCache, SkillsRoots};
use std::sync::Mutex;

fn roots(dir: &std::path::Path) -> SkillsRoots {
    SkillsRoots {
        project: dir.join("project"),
        project_trusted: true,
        user: dir.join("user"),
        extensions: dir.join("ext"),
        ..Default::default()
    }
}

fn write_skill(dir: &std::path::Path, name: &str) {
    let skill = dir.join(name);
    std::fs::create_dir_all(&skill).expect("mkdir");
    std::fs::write(skill.join("SKILL.md"), "# hi\n---\nbody\n").expect("write");
}

// Verifies: gh #153 - the cache collects what `collect` finds, serves
// it unchanged while the trees are still, and notices a new skill
// (invalidation by content change, not by timer).
#[tokio::test]
async fn the_skill_cache_collects_and_notices_change() {
    let base = lca_testkit::scratch_path("skill-cache");
    std::fs::create_dir_all(base.join("project").join(".lca/skills")).expect("mkdir");
    std::fs::create_dir_all(base.join("user")).expect("mkdir");
    std::fs::create_dir_all(base.join("ext")).expect("mkdir");
    write_skill(&base.join("project").join(".lca/skills"), "alpha");
    let roots = roots(&base);

    let cache = Mutex::new(SkillCache::new());
    let first = SkillCache::collect_cached(&cache, &roots).await;
    assert_eq!(first.len(), 1, "the cache collects");
    assert!(cache.lock().expect("lock").is_fresh(&roots));

    // A new skill lands: the next collect sees it.
    write_skill(&base.join("user"), "beta");
    assert!(
        !cache.lock().expect("lock").is_fresh(&roots),
        "a new skill dirties the cache"
    );
    // Mtime granularity can hide a same-tick write; the content check
    // below is what the turn relies on either way.
    let second = SkillCache::collect_cached(&cache, &roots).await;
    assert_eq!(second.len(), 2, "invalidation re-scans");
    assert!(second.iter().any(|skill| skill.name == "beta"));
}

// Verifies: gh #59 - a per-package selection narrows which skill
// dirs load: `+` keeps, `-`/`!` drops, unlisted packages load whole.
#[test]
fn package_selection_narrows_which_skills_load() {
    use lca_tools::skills::{ResourceSelection, SkillsRoots, collect, parse_resource_selection};
    let base = lca_testkit::scratch_path("skill-selection");
    let ext = base
        .join("ext")
        .join("pack")
        .join("resources")
        .join("skills");
    for name in ["keep", "drop", "tmp-1"] {
        let dir = ext.join(name);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(dir.join("SKILL.md"), "# hi\n---\nbody\n").expect("write");
    }
    let rules = |list: &[&str]| {
        parse_resource_selection(&list.iter().map(|rule| rule.to_string()).collect::<Vec<_>>())
            .expect("valid rules")
    };
    let mut roots = SkillsRoots {
        project: base.join("project"),
        project_trusted: true,
        user: base.join("user"),
        extensions: base.join("ext"),
        disabled: Vec::new(),
        extra: Vec::new(),
        resource_selection: [(
            "pack".to_string(),
            rules(&["+skills", "-skills/drop", "!skills/tmp*/**"]),
        )]
        .into_iter()
        .collect(),
    };
    let names = |skills: Vec<lca_tools::skills::Skill>| {
        let mut names: Vec<String> = skills.into_iter().map(|skill| skill.name).collect();
        names.sort();
        names
    };
    assert_eq!(names(collect(&roots)), vec!["keep".to_string()]);
    roots.resource_selection = std::collections::BTreeMap::new();
    let _ = ResourceSelection::default();
    assert_eq!(
        names(collect(&roots)),
        vec!["drop".to_string(), "keep".to_string(), "tmp-1".to_string()],
        "no selection loads everything"
    );
}

/// Whether the suite runs as root, where a `chmod 0o000` directory is still
/// readable and the row below would be vacuous.
#[cfg(unix)]
fn running_as_root() -> bool {
    std::process::Command::new("id")
        .arg("-u")
        .output()
        .ok()
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .map(|text| text.trim() == "0")
        .unwrap_or(false)
}

// Verifies: gh #629 §2 - an unreadable skill directory is reported with its
// reason, and the cache does not record a false-empty tree.
//
// The defect this replaces is the fingerprint's: `count_sync` pre-checked
// `is_dir()` and then `unwrap_or(0)`, so a directory that existed and could not be
// listed counted as **empty**, while `count_async` answered `None` for the same
// tree. The two twins disagreed, so a cache built by the turn's async probe never
// matched the sync one - and, worse, "permission denied" read exactly like "no
// skills here". Both now answer `None` on any listing failure, and the scan
// carries the OS reason to the caller instead of dropping it.
#[cfg(unix)]
#[tokio::test]
async fn an_unwritable_skill_cache_reports_why() {
    use std::os::unix::fs::PermissionsExt;
    if running_as_root() {
        eprintln!("skip: running as root, `chmod 0o000` is not enforced");
        return;
    }
    let base = lca_testkit::scratch_path("skill-cache-eacces");
    std::fs::create_dir_all(&base).expect("mkdir");
    let roots = roots(&base);
    write_skill(&roots.user, "demo");
    let cache = Mutex::new(SkillCache::new());

    // Present, but unlistable: the source contributes nothing.
    std::fs::set_permissions(&roots.user, std::fs::Permissions::from_mode(0o000))
        .expect("chmod 0o000");
    let skills = SkillCache::collect_cached(&cache, &roots).await;
    assert!(
        skills.is_empty(),
        "the unreadable source contributes nothing"
    );
    let report = {
        let guard = cache.lock().expect("cache");
        guard.unreadable().to_vec()
    };
    assert!(
        report
            .iter()
            .any(|(path, why)| path == &roots.user && why.to_lowercase().contains("permission")),
        "the scan says why `{}` was skipped: {report:?}",
        roots.user.display()
    );

    // Readable again: the cache must not have recorded "this tree is empty", or
    // the skill would stay invisible for the rest of the session.
    std::fs::set_permissions(&roots.user, std::fs::Permissions::from_mode(0o755))
        .expect("chmod 0o755");
    let skills = SkillCache::collect_cached(&cache, &roots).await;
    assert_eq!(
        skills.len(),
        1,
        "a readable scan finds the skill the unreadable one could not see"
    );
}

// Verifies: gh #629 §2's named defect - `count_sync` and `count_async` must answer
// the same thing for the same tree. They did not: an unreadable directory was
// `Some(0)` to the sync twin (a lie: "empty") and `None` to the async one, so a
// cache primed by the turn's async probe never looked fresh to the sync `is_fresh`
// and every round re-scanned (or, worse, a permission error read as "no skills").
#[cfg(unix)]
#[tokio::test]
async fn the_sync_and_async_fingerprints_agree_on_an_unreadable_tree() {
    use std::os::unix::fs::PermissionsExt;
    if running_as_root() {
        eprintln!("skip: running as root, `chmod 0o000` is not enforced");
        return;
    }
    let base = lca_testkit::scratch_path("skill-cache-twins");
    std::fs::create_dir_all(&base).expect("mkdir");
    let roots = roots(&base);
    write_skill(&roots.user, "demo");
    let cache = Mutex::new(SkillCache::new());

    std::fs::set_permissions(&roots.user, std::fs::Permissions::from_mode(0o000))
        .expect("chmod 0o000");
    let _ = SkillCache::collect_cached(&cache, &roots).await;
    let fresh = { cache.lock().expect("cache").is_fresh(&roots) };
    std::fs::set_permissions(&roots.user, std::fs::Permissions::from_mode(0o755))
        .expect("chmod 0o755");
    assert!(
        fresh,
        "the sync fingerprint agrees with the async one on an unreadable tree"
    );
}
