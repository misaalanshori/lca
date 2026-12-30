//! Gh #682: the web target is in active development under gh #681, not
//! cut. The four requirement ids stay deferred by name until gh #697
//! lands their tests, and no current-status sentence still calls the
//! target deferred, cut or unsupported.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
    let path = root().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {path:?}: {err}"))
}

#[test]
fn the_deferred_list_still_names_the_web_ids_and_says_in_development() {
    let text = read("scripts/deferred-requirements.txt");
    for id in ["FR-WEB-1", "FR-WEB-2", "FR-WEB-3", "NFR-11"] {
        assert!(
            text.lines().any(|line| line == id),
            "{id} must stay deferred by name until gh #697"
        );
    }
    assert!(
        text.contains("in active development under gh #681"),
        "the deferral header must name active development:\n{text}"
    );
    assert!(
        !text.contains("the web target is cut"),
        "the deferral header must not call the web target cut"
    );
}

#[cfg(unix)]
#[test]
fn traceability_prints_the_four_web_ids_as_deferred() {
    let output = std::process::Command::new("bash")
        .arg(root().join("scripts/traceability.sh"))
        .output()
        .expect("run scripts/traceability.sh");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "traceability must pass:\n{stdout}\n{stderr}"
    );
    assert!(
        stdout.contains("deferred (see scripts/deferred-requirements.txt):"),
        "the deferred list header must be printed:\n{stdout}"
    );
    for id in ["FR-WEB-1", "FR-WEB-2", "FR-WEB-3", "NFR-11"] {
        assert!(
            stdout.lines().any(|line| line.trim() == id),
            "{id} must be printed as deferred, not silently dropped:\n{stdout}"
        );
    }
}

#[test]
fn current_status_docs_say_the_web_target_is_in_development() {
    let stale = [
        ("README.md", "designed, deferred"),
        ("scripts/traceability.sh", "Deferred by the sanctioned cut"),
        // ADR-0027 keeps its original sentence; the dated annotation on it
        // carries the current status.
        ("docs/release-policy.md", "is deferred with NFR-11"),
        ("docs/release-policy.md", "Deferred with NFR-11"),
        (
            "crates/lca-sdk/src/lib.rs",
            "ride the web target this release deferred",
        ),
    ];
    for (file, needle) in stale {
        assert!(!read(file).contains(needle), "{file} still says {needle:?}");
    }

    let current = [
        (
            "README.md",
            "| Web/browser target | in development ([#681](https://github.com/misaalanshori/lca/issues/681)); not released |",
        ),
        (
            "docs/release-policy.md",
            "The seventh row is in development with NFR-11 (gh #681)",
        ),
        (
            "docs/release-policy.md",
            "| `wasm32-wasip2` | In development with NFR-11 (gh #681)",
        ),
        (
            "docs/platform-notes.md",
            "*Annotation (2026-12-30, gh #681):* the web target is in active development.",
        ),
        (
            "docs/adr/0027-unsigned-artifacts-provenance-attestation.md",
            "The web target is in development again, so its row is no longer deferred.",
        ),
        (
            "crates/lca-sdk/src/lib.rs",
            "The same API's WASM build and the\n//! JavaScript module around it are in development (gh #681) and not\n//! released.",
        ),
        (
            "docs/lca-srdd.md",
            "*Annotation (2026-12-30, gh #681):* the JavaScript build is in active development and not released.",
        ),
        (
            "docs/lca-srdd.md",
            "*Annotation (2026-12-30, gh #681):* the lever \"Cut the web target\" was used for 0.1 and is withdrawn.",
        ),
        (
            "docs/lca-srdd.md",
            "*Annotation (2026-12-30, gh #681):* this phase was cut from 0.1 and is active again.",
        ),
    ];
    for (file, needle) in current {
        assert!(
            read(file).contains(needle),
            "{file} must state the current status as {needle:?}"
        );
    }
}
