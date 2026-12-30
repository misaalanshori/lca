//! Gh #684: the web target's check gate. The workspace tokio base is the
//! wasm-safe feature set, proptest does not pull wait-timeout, the portable
//! crates are listed for `scripts/web-check.sh`, and CI runs that script.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

/// The ten crates that check clean for wasm32-wasip2 after the manifest
/// change. The list only grows as later issues port more crates.
const PORTABLE_CRATES: &[&str] = &[
    "lca-config",
    "lca-debug",
    "lca-protocol",
    "lca-ext-abi",
    "lca-permissions",
    "lca-provider",
    "lca-session",
    "lca-tui",
    "lca-wire-openai",
    "lca-wire-anthropic",
];

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
    let path = root().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {path:?}: {err}"))
}

fn workspace_dep<'a>(doc: &'a toml::Table, name: &str) -> &'a toml::Table {
    doc.get("workspace")
        .and_then(toml::Value::as_table)
        .and_then(|workspace| workspace.get("dependencies"))
        .and_then(toml::Value::as_table)
        .and_then(|deps| deps.get(name))
        .and_then(toml::Value::as_table)
        .unwrap_or_else(|| panic!("[workspace.dependencies].{name} is a table"))
}

fn features(dep: &toml::Table) -> Vec<String> {
    let mut features: Vec<String> = dep
        .get("features")
        .and_then(toml::Value::as_array)
        .expect("features array")
        .iter()
        .map(|value| value.as_str().expect("feature is a string").to_string())
        .collect();
    features.sort();
    features
}

fn web_crates(text: &str) -> Vec<(String, Vec<String>)> {
    text.lines()
        .filter_map(|line| {
            let line = line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                return None;
            }
            let mut parts = line.split_whitespace();
            let name = parts.next()?.to_string();
            Some((name, parts.map(str::to_string).collect()))
        })
        .collect()
}

#[test]
fn the_workspace_tokio_base_is_the_wasm_safe_feature_set() {
    let doc: toml::Table = toml::from_str(&read("Cargo.toml")).expect("workspace manifest parses");
    let tokio = workspace_dep(&doc, "tokio");
    assert_eq!(
        tokio.get("default-features").and_then(toml::Value::as_bool),
        Some(false),
        "the workspace tokio base must turn default features off"
    );
    assert_eq!(
        features(tokio),
        ["io-util", "macros", "rt", "sync", "time"],
        "the workspace tokio base must be exactly the feature set wasm32-wasip2 accepts"
    );
}

#[test]
fn the_workspace_proptest_dependency_has_no_fork_or_timeout() {
    let doc: toml::Table = toml::from_str(&read("Cargo.toml")).expect("workspace manifest parses");
    let proptest = workspace_dep(&doc, "proptest");
    assert_eq!(
        proptest
            .get("default-features")
            .and_then(toml::Value::as_bool),
        Some(false),
        "proptest's default fork/timeout features do not build on wasm"
    );
    assert_eq!(
        features(proptest),
        ["bit-set", "std"],
        "proptest must keep only the wasm-safe std and bit-set features"
    );
}

#[test]
fn the_web_check_job_exists_and_checks_the_portable_crates() {
    let script = root().join("scripts/web-check.sh");
    assert!(
        script.is_file(),
        "the web-check script must exist: {script:?}"
    );
    let script_text = std::fs::read_to_string(&script).expect("read scripts/web-check.sh");
    assert!(
        script_text.contains("scripts/web-crates.txt"),
        "web-check.sh must read scripts/web-crates.txt"
    );
    assert!(
        script_text.contains("wasm32-wasip2"),
        "web-check.sh must check for wasm32-wasip2"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&script)
            .expect("stat web-check.sh")
            .permissions()
            .mode();
        assert_ne!(mode & 0o111, 0, "scripts/web-check.sh must be executable");
    }

    let listed = web_crates(&read("scripts/web-crates.txt"));
    let mut names: Vec<&str> = listed.iter().map(|(name, _)| name.as_str()).collect();
    let before = names.len();
    names.sort_unstable();
    names.dedup();
    assert_eq!(
        names.len(),
        before,
        "scripts/web-crates.txt has a duplicate"
    );
    for crate_name in PORTABLE_CRATES {
        assert!(
            names.contains(crate_name),
            "scripts/web-crates.txt must name {crate_name}: {names:?}"
        );
    }

    let workflow = read(".github/workflows/ci.yml");
    let mut in_job = false;
    let mut job = String::new();
    for line in workflow.lines() {
        if line == "  web-check:" {
            in_job = true;
            job.push_str(line);
            job.push('\n');
        } else if in_job {
            if line.is_empty() || line.starts_with("    ") {
                job.push_str(line);
                job.push('\n');
            } else {
                break;
            }
        }
    }
    assert!(!job.is_empty(), "ci.yml must define the web-check job");
    for needle in [
        "name: web target checks",
        "rustup target add wasm32-wasip2",
        "key: web-check",
        "bash scripts/web-check.sh",
    ] {
        assert!(
            job.contains(needle),
            "web-check job is missing {needle:?}:\n{job}"
        );
    }
}
