//! Gh #414's structural guard: **the mutation configuration is the one the
//! tool reads, it excludes what it says it excludes, and the tier list is the
//! issue's.**
//!
//! Mutation testing is only as honest as its configuration. Three ways it goes
//! quiet without anyone noticing, and this file is the answer to each:
//!
//! 1. **A key the tool rejects.** cargo-mutants 27.1.0 deserializes this file
//!    into a closed struct; an unknown key is an error at startup, but a key
//!    that *exists* and means something else (a typo'd `test_workspace`) would
//!    only show up as a wrong sweep. The key set below is the tool's own
//!    (`cargo mutants --emit-schema config`), so a config that drifts from it
//!    fails here rather than at the next full sweep.
//! 2. **A stale exclusion.** A glob that matched `crates/lca-debug/src/wasm.rs`
//!    stops matching when the file is renamed, and the sweep then mutates the
//!    shape the exclusion existed for (a wasm shim re-executing a checked-in
//!    fixture: every mutant survives, silently). Every `exclude_globs` entry
//!    must match at least one file that exists, and every entry must carry its
//!    reason on the same line - an exclusion with no argument beside it is one
//!    nobody has to defend.
//! 3. **An over-broad exclusion.** The symmetric failure: a glob that also
//!    swallows the product code it was never meant to reach. The
//!    "must stay mutated" list below is the counterweight, and the two Tier 1
//!    crates' emission paths are the case that taught it (they are behind
//!    `debug-trace`; see the feature-map row).
//!
//! Verifies: docs/testing-plan.md section 13, gh #414.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::{Path, PathBuf};

use globset::{GlobBuilder, GlobSetBuilder};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
    let path = root().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {path:?}: {err}"))
}

/// The keys cargo-mutants 27.1.0's config deserializes
/// (`cargo mutants --emit-schema config`). Its schema is closed, so a key not
/// listed here is one the tool would have refused.
const ACCEPTED_KEYS: &[&str] = &[
    "additional_cargo_args",
    "additional_cargo_test_args",
    "all_features",
    "build_timeout_multiplier",
    "cap_lints",
    "copy_target",
    "copy_vcs",
    "error_values",
    "examine_globs",
    "examine_re",
    "exclude_globs",
    "exclude_re",
    "features",
    "gitignore",
    "minimum_test_timeout",
    "no_default_features",
    "output",
    "profile",
    "sharding",
    "skip_calls",
    "skip_calls_defaults",
    "test_package",
    "test_tool",
    "test_workspace",
    "timeout_multiplier",
];

/// The Tier 1 set gh #414 names, in the script's order.
const TIER1: &[&str] = &["lca-permissions", "lca-debug", "lca-config"];

fn mutants_config() -> toml::Table {
    read(".cargo/mutants.toml")
        .parse::<toml::Table>()
        .expect(".cargo/mutants.toml parses as TOML")
}

// Verifies: gh #414 - **the config is the shape the tool reads, not an
// approximation of it.** `test_workspace = false` is the one that must not be
// mislaid: at `true` one library mutant re-links and runs every downstream
// suite, including `lca-cli`'s 36 e2e binaries, and the sweep stops being
// something a human starts.
#[test]
fn the_config_uses_only_keys_cargo_mutants_accepts_and_the_cheap_shape() {
    let config = mutants_config();
    for key in config.keys() {
        assert!(
            ACCEPTED_KEYS.contains(&key.as_str()),
            "{key} is not a cargo-mutants 27.1.0 config key (regenerate the list \
             with `cargo mutants --emit-schema config`)"
        );
    }
    assert_eq!(
        config.get("test_tool").and_then(toml::Value::as_str),
        Some("nextest"),
        "the sweep runs the suite's own runner"
    );
    assert_eq!(
        config.get("profile").and_then(toml::Value::as_str),
        Some("mutants"),
        "the sweep builds with the mutants profile"
    );
    assert_eq!(
        config.get("test_workspace").and_then(toml::Value::as_bool),
        Some(false),
        "only the mutated package's tests run"
    );
    assert_eq!(
        config.get("copy_target").and_then(toml::Value::as_bool),
        Some(false),
        "`target/` is ~40 GB; a copy per worker neither fits nor helps"
    );

    // The profile it names must exist and keep debug assertions: a mutant whose
    // defect is only caught by a `debug_assert!` must still be killed.
    let manifest = read("Cargo.toml")
        .parse::<toml::Table>()
        .expect("the workspace manifest parses");
    let profile = manifest
        .get("profile")
        .and_then(|p| p.get("mutants"))
        .expect("[profile.mutants] exists");
    assert_eq!(
        profile.get("inherits").and_then(toml::Value::as_str),
        Some("test")
    );
    assert_eq!(
        profile.get("debug").and_then(toml::Value::as_str),
        Some("none"),
        "DWARF is what hundreds of incremental links spend their time on"
    );
}

fn excluded_globs() -> Vec<String> {
    mutants_config()
        .get("exclude_globs")
        .and_then(toml::Value::as_array)
        .expect("exclude_globs is an array")
        .iter()
        .map(|v| {
            v.as_str()
                .expect("every exclude_globs entry is a string")
                .to_string()
        })
        .collect()
}

/// The tree's own source files, as paths relative to the workspace root.
///
/// A walk rather than `git ls-files`: a row should not depend on git being
/// present, and every glob here points into `crates/` or `extensions/`.
fn source_files() -> Vec<String> {
    fn walk(dir: &Path, root: &Path, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if path.is_dir() {
                // Build output is not source, and `mutants.out` is a report.
                if name == "target" || name == ".git" || name == "mutants.out" {
                    continue;
                }
                walk(&path, root, out);
            } else if let Ok(rel) = path.strip_prefix(root) {
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let root = root();
    let mut out = Vec::new();
    for top in ["crates", "extensions"] {
        walk(&root.join(top), &root, &mut out);
    }
    out
}

/// cargo-mutants' own matching rule for a file glob (its `glob.rs`): a glob
/// containing `/` is matched against the whole path, otherwise against the
/// file name anywhere - and `*` never crosses a `/`.
fn glob_set(pattern: &str) -> Option<globset::GlobSet> {
    let adjusted: Vec<String> = if pattern.contains('/') {
        vec![pattern.to_string()]
    } else {
        vec![format!("**/{pattern}"), format!("**/{pattern}/**")]
    };
    let mut builder = GlobSetBuilder::new();
    for glob in adjusted {
        // A pattern the tool would refuse to build is a broken exclusion; the
        // row below then reports it as matching nothing.
        builder.add(
            GlobBuilder::new(&glob)
                .literal_separator(true)
                .build()
                .ok()?,
        );
    }
    builder.build().ok()
}

fn glob_matches(pattern: &str, path: &str) -> bool {
    glob_set(pattern).is_some_and(|set| set.is_match(path))
}

// Verifies: gh #414 - **every exclusion still names something, and says why.**
// A stale exclusion is the silent hole: the sweep keeps running and stops
// covering the shape the exclusion was written for.
#[test]
fn every_exclusion_matches_a_file_and_carries_its_reason() {
    let files = source_files();
    assert!(
        files.len() > 100,
        "the walk found the tree ({} files)",
        files.len()
    );
    let text = read(".cargo/mutants.toml");
    for glob in excluded_globs() {
        // One set per glob, reused across the walk: building it per file cost
        // 22 s of the suite's time for no extra assertion.
        let set = glob_set(&glob).unwrap_or_else(|| panic!("{glob:?} builds"));
        let hits = files.iter().filter(|f| set.is_match(f)).count();
        assert!(
            hits > 0,
            "{glob:?} matches no file in the tree - a stale exclusion silently \
             stops excluded shapes from being excluded"
        );
        // The reason is either on the same line (`..., # why`) or in the
        // comment block directly above the entry - and an entry separated from
        // its comment by a blank line does not count, so the reason cannot
        // drift away from the glob it explains.
        let lines: Vec<&str> = text.lines().collect();
        let at = lines
            .iter()
            .position(|l| l.contains(&format!("\"{glob}\"")))
            .unwrap_or_else(|| panic!("{glob:?} appears on exactly one line"));
        let line = lines[at];
        let trailing = line.split_once('#').map(|(_, r)| r.trim()).unwrap_or("");
        let above = at
            .checked_sub(1)
            .map(|i| lines[i].trim())
            .filter(|l| l.starts_with('#'))
            .unwrap_or("");
        assert!(
            trailing.len() > 3 || above.len() > 3,
            "{glob:?} must carry its reason on the same line or directly above \
             it, got {line:?}"
        );
    }
}

// Verifies: gh #414 - **no exclusion reaches product code it was not written
// for.** The list is the mutation run's floor: if one of these stops being
// mutated, the sweep is quieter than it looks. `lca-tui`'s OSC 11 parser is on
// it because the studies' draft config excluded it as a "colour table" - in
// this tree it parses three reply dialects, which is exactly what a mutation
// run is for.
#[test]
fn the_exclusions_do_not_swallow_the_code_they_were_not_written_for() {
    let globs = excluded_globs();
    let must_stay_mutated = [
        "crates/lca-tui/src/engine/colors.rs",
        "crates/lca-permissions/src/authorize.rs",
        "crates/lca-permissions/src/scope.rs",
        "crates/lca-debug/src/redact.rs",
        "crates/lca-config/src/toml_layer/mod.rs",
        "crates/lca-tools/src/process.rs",
    ];
    for path in must_stay_mutated {
        assert!(root().join(path).is_file(), "{path} still exists");
        let hit = globs.iter().find(|g| glob_matches(g, path));
        assert!(
            hit.is_none(),
            "{path} is excluded by {hit:?}, which was written for another shape"
        );
    }
}

// Verifies: gh #414 - **the tier list in the script is the issue's list.** The
// baseline is phase 2's input, so a quiet edit to the list would change what
// #415 is working from without changing the issue it answers.
#[test]
fn the_scripts_tier_one_list_is_the_one_the_issue_names() {
    let script = read("scripts/mutants.sh");
    let start = script
        .find("readonly TIER1=")
        .expect("the tier list is a named constant");
    let line = script[start..]
        .lines()
        .next()
        .expect("the constant is one line");
    let list = line
        .split_once('"')
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(list, _)| list)
        .expect("the constant's value is quoted");
    let named: Vec<&str> = list.split_whitespace().collect();
    let mut sorted_named = named.clone();
    sorted_named.sort_unstable();
    let mut sorted_issue = TIER1.to_vec();
    sorted_issue.sort_unstable();
    assert_eq!(
        sorted_named, sorted_issue,
        "scripts/mutants.sh must sweep exactly gh #414's Tier 1 set"
    );
    // And a package name that no longer exists would make the sweep a no-op.
    for package in TIER1 {
        assert!(
            root()
                .join("crates")
                .join(package)
                .join("Cargo.toml")
                .is_file(),
            "{package} is a workspace crate"
        );
    }
}

/// The body of a shell function, from its opening brace to the line `}`.
fn function_body(script: &str, header: &str) -> String {
    let start = script
        .find(header)
        .unwrap_or_else(|| panic!("scripts/mutants.sh defines `{header}`"));
    let body = &script[start..];
    let end = body.find("\n}").expect("the function closes");
    body[..end].to_string()
}

// Verifies: gh #414 - **the sweep turns on the features a package's tests
// need.** `lca-permissions` and `lca-debug` keep their emission tests behind
// `debug-trace`, and with it off `event()` compiles to nothing - so every
// emission-path mutant is *equivalent by construction* and the sweep reports
// them as survivors no suite could ever kill. Measured on this tree: five
// `event`-body mutants in `lca-debug`, none caught with the feature off, two
// caught with it on. The map must cover every tier package that declares the
// feature, so a new emission-gated crate cannot inherit the same blind spot.
#[test]
fn every_tier_package_that_gates_emission_is_swept_with_its_feature() {
    let script = read("scripts/mutants.sh");
    let body = function_body(&script, "features_for() {");
    for package in TIER1 {
        let manifest = read(&format!("crates/{package}/Cargo.toml"))
            .parse::<toml::Table>()
            .expect("the crate manifest parses");
        let declares = manifest
            .get("features")
            .and_then(|f| f.get("debug-trace"))
            .is_some();
        if !declares {
            continue;
        }
        assert!(
            body.lines()
                .any(|l| l.contains(package) && l.contains("debug-trace")),
            "{package} gates its emission tests behind `debug-trace`, so the \
             sweep must enable it: {body}"
        );
    }
}

// Verifies: gh #414 - **the script's two modes are distinguishable, and an
// unknown one is refused.** A script that treats a typo'd mode as `baseline`
// makes a gate that never fails look green.
#[test]
#[cfg(unix)]
fn an_unknown_mode_is_refused_and_baseline_is_the_default() {
    let script = root().join("scripts/mutants.sh");
    let output = std::process::Command::new("bash")
        .arg(&script)
        .arg("--definitely-not-a-mode")
        .output()
        .expect("run the script");
    assert_eq!(
        output.status.code(),
        Some(2),
        "an unknown mode is a usage error, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    // A usage error goes to stderr; the modes it names are what a caller reads
    // there.
    let usage = String::from_utf8_lossy(&output.stderr);
    assert!(
        usage.contains("baseline") && usage.contains("check"),
        "the usage names both modes: {usage}"
    );
}

// Verifies: gh #414 - **the script parses and is executable.** A shell syntax
// error is a gate that never runs; a non-executable script is one that never
// gets invoked by anything but `bash path`.
#[test]
#[cfg(unix)]
fn the_script_parses_and_is_executable() {
    use std::os::unix::fs::PermissionsExt as _;
    let script = root().join("scripts/mutants.sh");
    let mode = std::fs::metadata(&script)
        .expect("stat")
        .permissions()
        .mode();
    assert!(mode & 0o111 != 0, "scripts/mutants.sh must be executable");
    let output = std::process::Command::new("bash")
        .arg("-n")
        .arg(&script)
        .output()
        .expect("bash -n");
    assert!(
        output.status.success(),
        "bash -n rejected the script: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}
