//! Gh #745: every build offers only extensions that are published for it.
//!
//! The released list (`extensions/catalog.toml`) names only rows installable
//! from its own `abi-*` tag; `scripts/catalog-check.py` is what notices when
//! the registry no longer holds what a list names. The per-channel catalog,
//! `min_host` filter, newer-image acceptance and capability completeness rows
//! live beside the code they pin (`lca-registry`, `lca-cli` `hub.rs`).
//!
//! Verifies: docs/release-policy.md, gh #745.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::PathBuf;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
    let path = root().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {path:?}: {err}"))
}

// Verifies: gh #745 - the list v0.7.0 reads from `main` is only its own line:
// every row names `abi = "0.7"`, resolves through `:abi-0.7`, and carries no
// `min_host` (a v0.7.0 binary ignores that key).
#[test]
fn the_released_list_names_only_the_line_it_serves() {
    let text = read("extensions/catalog.toml");
    let value: toml::Value = toml::from_str(&text).expect("catalog.toml parses");
    let rows = value["extension"].as_array().expect("[[extension]] rows");
    assert_eq!(rows.len(), 12, "the v0.7.0 list holds its 12 rows");
    for row in rows {
        let name = row["name"].as_str().expect("row name");
        assert_eq!(row["abi"].as_str(), Some("0.7"), "{name} names abi 0.7");
        let oci_ref = row["oci_ref"].as_str().expect("row oci_ref");
        assert!(
            oci_ref.ends_with(":abi-0.7"),
            "{name} resolves through its line tag: {oci_ref}"
        );
        assert!(
            row.get("min_host").is_none(),
            "{name} carries no min_host in the v0.7.0 list"
        );
    }
}

// Verifies: gh #745 - the check script names every row a user cannot install:
// a private/missing package, an absent tag, a version mismatch, and a manifest
// reaching past the row's capabilities.
#[test]
#[cfg(target_os = "linux")]
fn the_check_names_every_row_a_user_cannot_install() {
    use lca_testkit::{LoopbackResponse, LoopbackServer};

    let server = LoopbackServer::start(|request| {
        let path = request.path().to_string();
        if path == "/token" {
            if request.target.contains("private") {
                return LoopbackResponse::new(403, "text/plain", "forbidden");
            }
            return LoopbackResponse::json(&serde_json::json!({"token": "t"}));
        }
        if let Some(rest) = path.strip_prefix("/v2/misaalanshori/lca/") {
            if let Some((image, _tag)) = rest.split_once("/manifests/") {
                if image == "no-tag" {
                    return LoopbackResponse::new(404, "text/plain", "not found");
                }
                return LoopbackResponse::json(&serde_json::json!({
                    "config": {"digest": format!("sha256:cfg-{image}")}
                }));
            }
            if let Some((image, _digest)) = rest.split_once("/blobs/") {
                let body = match image {
                    "wrong-version" => format!("name = \"{image}\"\nversion = \"2.0.0\"\n"),
                    "extra-cap" => format!(
                        "name = \"{image}\"\nversion = \"1.0.0\"\n[capabilities.net]\n[capabilities.env]\nenv = [\"X\"]\n"
                    ),
                    _ => format!("name = \"{image}\"\nversion = \"1.0.0\"\n[capabilities.net]\n"),
                };
                return LoopbackResponse::text(body);
            }
        }
        LoopbackResponse::new(404, "text/plain", "not found")
    });

    let scratch = lca_testkit::ScratchDir::new("catalog-check-745");
    let catalog_path = scratch.join("catalog.toml");
    let mut rows = String::from("[version]\nformat = 1\n");
    for name in ["good", "no-tag", "private", "wrong-version", "extra-cap"] {
        rows.push_str(&format!(
            "\n[[extension]]\nname = \"{name}\"\nversion = \"1.0.0\"\nabi = \"0.7\"\ncategory = \"tool\"\ndescription = \"probe\"\noci_ref = \"ghcr.io/misaalanshori/lca/{name}:abi-0.7\"\ncapabilities = [\"net\"]\n"
        ));
    }
    std::fs::write(&catalog_path, rows).expect("write catalog");

    let output = std::process::Command::new("python3")
        .arg(root().join("scripts/catalog-check.py"))
        .arg(&catalog_path)
        .env("LCA_OCI_REGISTRY", server.url())
        .output()
        .expect("run catalog-check.py");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(1),
        "the check exits 1 when a row cannot be installed\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    let errors: Vec<&str> = stdout
        .lines()
        .filter(|line| line.starts_with("::error"))
        .collect();
    assert_eq!(errors.len(), 4, "four bad rows, four errors:\n{stdout}");
    for (name, needle) in [
        ("no-tag", "has no tag abi-0.7 (HTTP 404)"),
        ("private", "is missing or private"),
        ("wrong-version", "holds version 2.0.0, the list says 1.0.0"),
        ("extra-cap", "needs env, which the row does not name"),
    ] {
        assert!(
            stdout.lines().any(|line| line.starts_with("::error")
                && line.contains(name)
                && line.contains(needle)),
            "{name} error must say {needle:?}:\n{stdout}"
        );
    }
    assert!(
        stdout.contains("1 of 5 can be installed"),
        "the summary counts one installable row:\n{stdout}"
    );
    assert!(
        stdout.contains("ok good 1.0.0"),
        "the installable row is reported:\n{stdout}"
    );
}
