//! Gh #647: `lca-ui` and `lca-ext-host` declared `anyhow` in their manifests long
//! after their last use was removed (gh #575).
//!
//! The #575 guard in `lca-ui` pins the *source* side (`run` is infallible and no
//! `anyhow::Result` returns to the library). This row pins the manifest side the
//! leftover declaration slipped past: the house rule in `docs/lca-srdd.md` is
//! "`thiserror` for library crates and `anyhow` in the binary only", so only
//! `lca-cli` may declare it, and neither library's source may name it in code.
//!
//! Verifies: gh #647, docs/lca-srdd.md error-handling rule.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

// Verifies: gh #647 - no library crate declares `anyhow`, and the two crates that
// carried the leftover declarations name it nowhere in production code.
#[test]
fn only_the_binary_declares_anyhow_and_libraries_have_no_anyhow_in_code() {
    let mut checked = 0usize;
    for entry in std::fs::read_dir(root().join("crates"))
        .expect("crates directory")
        .flatten()
    {
        let dir = entry.path();
        let manifest_path = dir.join("Cargo.toml");
        if !manifest_path.is_file() {
            continue;
        }
        let name = dir
            .file_name()
            .and_then(|name| name.to_str())
            .expect("crate directory name")
            .to_string();
        let manifest = std::fs::read_to_string(&manifest_path).expect("read manifest");
        let declares = manifest.lines().any(|line| {
            let trimmed = line.trim_start();
            trimmed.starts_with("anyhow") && trimmed.contains('=')
        });
        if name == "lca-cli" {
            assert!(declares, "the binary is where anyhow is allowed");
        } else {
            assert!(
                !declares,
                "library crate `{name}` must not declare anyhow: only the binary may \
                 (docs/lca-srdd.md); got:\n{manifest}"
            );
            checked += 1;
        }
    }
    assert!(checked >= 10, "the crate walk saw only {checked} libraries");

    for crate_name in ["lca-ui", "lca-ext-host"] {
        let mut files = Vec::new();
        rust_files(
            &root().join("crates").join(crate_name).join("src"),
            &mut files,
        );
        assert!(!files.is_empty(), "{crate_name} has source files");
        for file in files {
            // Test-only siblings name the type they guard against (run_575_tests.rs).
            if file
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with("_tests.rs"))
            {
                continue;
            }
            let text = std::fs::read_to_string(&file).expect("read source");
            for (index, line) in text.lines().enumerate() {
                if line.trim_start().starts_with("//") {
                    continue;
                }
                assert!(
                    !line.contains("anyhow"),
                    "{}:{} names anyhow in code: {line}",
                    file.display(),
                    index + 1
                );
            }
        }
    }
}
