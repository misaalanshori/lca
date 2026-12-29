//! Gh #753: the timing gate builds and runs only the timing file, in two steps.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

fn ci() -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(".github/workflows/ci.yml");
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {path:?}: {err}"))
}

// Verifies: gh #753 - the timing tests are selected by file, never by name, so
// ordinary tests are not hidden from the normal jobs.
#[test]
fn timing_tests_are_selected_by_file_and_never_by_name() {
    let yaml = ci();
    assert!(
        !yaml.contains("test(/nfr"),
        "no job selects timing tests by name: {yaml}"
    );
    assert_eq!(
        yaml.matches("binary_id(=lca-ext-host::nfr)").count(),
        2,
        "the Windows suite and the Linux/macOS engines group exclude the timing file"
    );
}

// Verifies: gh #753 - the timing gate builds the timing file under its own
// limit before running it, so a slow compiler and a slow test fail separately.
#[test]
fn the_timing_gate_builds_before_it_runs() {
    let yaml = ci();
    assert_eq!(
        yaml.matches("--test nfr --no-run").count(),
        2,
        "both the Windows and gates timing builds compile only nfr.rs"
    );
    let build = yaml.find("--test nfr --no-run").expect("a timing build");
    let run = yaml.find("--test-threads=1").expect("a timing run");
    assert!(build < run, "the timing file is built before it is run");
    let last_build = yaml
        .rfind("--test nfr --no-run")
        .expect("the second timing build");
    let last_run = yaml
        .rfind("--test-threads=1")
        .expect("the second timing run");
    assert!(
        last_build < last_run,
        "the second timing build also precedes its run"
    );
    for marker in ["timing gate - build", "timing gate - run"] {
        let start = yaml
            .find(marker)
            .unwrap_or_else(|| panic!("missing {marker}"));
        let step = &yaml[start..start + 500];
        assert!(
            step.contains("timeout-minutes:"),
            "{marker} has its own limit: {step}"
        );
    }
}
