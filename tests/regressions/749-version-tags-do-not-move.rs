//! Gh #749: a published extension version never changes its content.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg_attr(not(unix), allow(dead_code, unused_imports))]

use lca_testkit::{LoopbackResponse, LoopbackServer};
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

type Tags = Arc<Mutex<HashMap<String, Vec<u8>>>>;

fn registry() -> (LoopbackServer, Tags) {
    let tags: Tags = Arc::new(Mutex::new(HashMap::new()));
    let state = tags.clone();
    let server = LoopbackServer::start(move |req| {
        let path = req.path().to_string();
        if path == "/token" {
            return LoopbackResponse::json(&json!({"token": "t"}));
        }
        if req.method == "POST" && path.contains("/blobs/uploads/") {
            return LoopbackResponse::new(201, "text/plain", Vec::new());
        }
        if let Some(at) = path.find("/manifests/") {
            let image = &path["/v2/".len()..at];
            let tag = &path[at + "/manifests/".len()..];
            let key = format!("{image}:{tag}");
            if req.method == "PUT" {
                lock(&state).insert(key, req.body.clone());
                return LoopbackResponse::new(201, "text/plain", Vec::new());
            }
            if req.method == "GET" {
                if let Some(body) = lock(&state).get(&key) {
                    return LoopbackResponse::new(
                        200,
                        "application/vnd.oci.image.manifest.v1+json",
                        body.clone(),
                    );
                }
                return LoopbackResponse::new(404, "text/plain", Vec::new());
            }
        }
        LoopbackResponse::new(404, "text/plain", b"not found".to_vec())
    });
    (server, tags)
}

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn run(program: &Path, args: &[&str], cwd: &Path, registry: Option<&LoopbackServer>) -> Output {
    let mut command = Command::new("bash");
    command.arg(program).args(args).current_dir(cwd);
    command.env("GH_TOKEN", "x");
    command.env("LCA_OCI_USER", "test");
    if let Some(server) = registry {
        command.env("LCA_OCI_REGISTRY", server.url());
    }
    command.output().expect("run script")
}

fn script(name: &str) -> PathBuf {
    repo().join("scripts").join(name)
}

fn write_fixture(root: &Path, wasm: &[u8]) -> (PathBuf, PathBuf) {
    let component = root.join("demo.wasm");
    let manifest = root.join("extension.toml");
    std::fs::write(&component, wasm).expect("write component");
    std::fs::write(
        &manifest,
        "version = \"1.0.0\"\nabi = \"0.7\"\n[capabilities]\n",
    )
    .expect("write manifest");
    (component, manifest)
}

fn push_oci(
    image: &str,
    tag: &str,
    component: &Path,
    manifest: &Path,
    server: &LoopbackServer,
) -> Output {
    run(
        &script("publish-oci.sh"),
        &[
            image,
            tag,
            component.to_str().expect("utf8"),
            manifest.to_str().expect("utf8"),
        ],
        &repo(),
        Some(server),
    )
}

fn write_count(server: &LoopbackServer) -> usize {
    server
        .requests()
        .iter()
        .filter(|req| req.method == "POST" || req.method == "PUT")
        .count()
}

// Verifies: gh #749 - publishing changed bytes under an existing version fails
// with exit 3, names the image and tag, and leaves the stored manifest alone.
#[cfg(unix)]
#[test]
fn publishing_an_existing_version_with_new_bytes_is_refused() {
    let root = lca_testkit::ScratchDir::new("gh749-refuse");
    let (server, tags) = registry();
    let (component, manifest) = write_fixture(&root, b"first bytes");
    let first = push_oci(
        "misaalanshori/lca/demo",
        "1.0.0",
        &component,
        &manifest,
        &server,
    );
    assert!(
        first.status.success(),
        "first push succeeds: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    let stored = lock(&tags)
        .get("misaalanshori/lca/demo:1.0.0")
        .cloned()
        .expect("manifest stored");

    std::fs::write(&component, b"second bytes").expect("change component");
    let second = push_oci(
        "misaalanshori/lca/demo",
        "1.0.0",
        &component,
        &manifest,
        &server,
    );
    assert_eq!(second.status.code(), Some(3), "changed content refuses");
    let stderr = String::from_utf8_lossy(&second.stderr);
    assert!(stderr.contains("misaalanshori/lca/demo:1.0.0"), "{stderr}");
    assert!(stderr.contains("other content"), "{stderr}");
    assert_eq!(
        lock(&tags).get("misaalanshori/lca/demo:1.0.0").cloned(),
        Some(stored),
        "the stored manifest is the first one"
    );
}

// Verifies: gh #749 - pushing the same bytes again succeeds, says unchanged,
// and writes nothing.
#[cfg(unix)]
#[test]
fn publishing_the_same_bytes_again_succeeds_and_writes_nothing() {
    let root = lca_testkit::ScratchDir::new("gh749-same");
    let (server, _tags) = registry();
    let (component, manifest) = write_fixture(&root, b"same bytes");
    let first = push_oci(
        "misaalanshori/lca/demo",
        "1.0.0",
        &component,
        &manifest,
        &server,
    );
    assert!(first.status.success());
    let second = push_oci(
        "misaalanshori/lca/demo",
        "1.0.0",
        &component,
        &manifest,
        &server,
    );
    assert!(second.status.success());
    let stdout = String::from_utf8_lossy(&second.stdout);
    assert!(stdout.contains("unchanged"), "{stdout}");
    let puts = server
        .requests()
        .iter()
        .filter(|req| req.method == "PUT")
        .count();
    assert_eq!(puts, 1, "only the first push wrote the manifest");
}

// Verifies: gh #749 - rolling tags still move to the second content.
#[cfg(unix)]
#[test]
fn rolling_tags_still_move() {
    let root = lca_testkit::ScratchDir::new("gh749-rolling");
    let (server, tags) = registry();
    for tag in ["abi-0.7", "latest", "unstable", "b1234567"] {
        let (component, manifest) = write_fixture(&root, b"generation one");
        let first = push_oci(
            "misaalanshori/lca/demo",
            tag,
            &component,
            &manifest,
            &server,
        );
        assert!(
            first.status.success(),
            "{tag}: {}",
            String::from_utf8_lossy(&first.stderr)
        );
        let key = format!("misaalanshori/lca/demo:{tag}");
        let before = lock(&tags)
            .get(&key)
            .cloned()
            .expect("first manifest stored");
        std::fs::write(&component, b"generation two").expect("change component");
        let second = push_oci(
            "misaalanshori/lca/demo",
            tag,
            &component,
            &manifest,
            &server,
        );
        assert!(
            second.status.success(),
            "{tag}: {}",
            String::from_utf8_lossy(&second.stderr)
        );
        let after = lock(&tags)
            .get(&key)
            .cloned()
            .expect("second manifest stored");
        assert_ne!(before, after, "{tag} moved to the second content");
    }
}

// Verifies: gh #749 - `--check` reports new, equal and different without any
// POST or PUT.
#[cfg(unix)]
#[test]
fn a_check_writes_nothing() {
    let root = lca_testkit::ScratchDir::new("gh749-check");
    let (server, _tags) = registry();
    let (component, manifest) = write_fixture(&root, b"base bytes");
    let seed = push_oci(
        "misaalanshori/lca/demo",
        "1.0.0",
        &component,
        &manifest,
        &server,
    );
    assert!(seed.status.success());
    let writes_before = write_count(&server);

    let check = |tag: &str| {
        run(
            &script("publish-oci.sh"),
            &[
                "--check",
                "misaalanshori/lca/demo",
                tag,
                component.to_str().expect("utf8"),
                manifest.to_str().expect("utf8"),
            ],
            &repo(),
            Some(&server),
        )
    };
    let equal = check("1.0.0");
    assert_eq!(equal.status.code(), Some(0), "equal is 0");
    assert!(String::from_utf8_lossy(&equal.stdout).contains("unchanged"));
    let new = check("2.0.0");
    assert_eq!(new.status.code(), Some(0), "new is 0");
    assert!(String::from_utf8_lossy(&new.stdout).contains("new "));
    std::fs::write(&component, b"changed bytes").expect("change component");
    let different = check("1.0.0");
    assert_eq!(different.status.code(), Some(3), "different is 3");
    assert_eq!(
        write_count(&server),
        writes_before,
        "checks wrote nothing to the registry"
    );
}

// Verifies: gh #749 - one changed extension stops the whole push before any
// rolling tag moves.
#[cfg(unix)]
#[test]
fn one_changed_extension_stops_the_whole_push() {
    let root = lca_testkit::ScratchDir::new("gh749-push");
    let scripts = root.join("scripts");
    std::fs::create_dir_all(&scripts).expect("scripts dir");
    for name in [
        "publish-extensions.sh",
        "publish-oci.sh",
        "release-flags.sh",
    ] {
        std::fs::copy(script(name), scripts.join(name)).expect("copy script");
    }
    for name in ["alpha", "beta"] {
        let ext = root.join("extensions").join(name);
        std::fs::create_dir_all(&ext).expect("extension dir");
        std::fs::write(
            ext.join("extension.toml"),
            "version = \"0.1.0\"\nabi = \"0.7\"\n",
        )
        .expect("manifest");
        let out = root.join("target/wasm32-wasip2/release");
        std::fs::create_dir_all(&out).expect("wasm dir");
        std::fs::write(out.join(format!("{name}.wasm")), format!("{name} old")).expect("wasm");
    }
    let (server, tags) = registry();
    let push = || {
        run(
            &scripts.join("publish-extensions.sh"),
            &["push", "alpha", "beta"],
            &root,
            Some(&server),
        )
    };
    let first = push();
    assert!(
        first.status.success(),
        "first push succeeds: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    let writes_before = write_count(&server);
    let beta_latest = lock(&tags)
        .get("misaalanshori/lca/beta:latest")
        .cloned()
        .expect("beta latest stored");
    let beta_line = lock(&tags)
        .get("misaalanshori/lca/beta:abi-0.7")
        .cloned()
        .expect("beta line stored");

    std::fs::write(
        root.join("target/wasm32-wasip2/release/beta.wasm"),
        b"beta changed",
    )
    .expect("change beta");
    let second = push();
    assert_eq!(second.status.code(), Some(1), "changed beta stops the push");
    let stderr = String::from_utf8_lossy(&second.stderr);
    assert!(
        stderr.contains("beta") && stderr.contains("0.1.0"),
        "{stderr}"
    );
    assert_eq!(
        write_count(&server),
        writes_before,
        "no rolling tag was written"
    );
    assert_eq!(
        lock(&tags).get("misaalanshori/lca/beta:latest").cloned(),
        Some(beta_latest)
    );
    assert_eq!(
        lock(&tags).get("misaalanshori/lca/beta:abi-0.7").cloned(),
        Some(beta_line)
    );
}

fn git(root: &Path, args: &[&str]) -> Output {
    let mut command = Command::new("git");
    command
        .arg("-c")
        .arg("user.name=test")
        .arg("-c")
        .arg("user.email=test@example.invalid")
        .args(args)
        .current_dir(root);
    command.output().expect("run git")
}

fn write_file(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("mkdir");
    }
    std::fs::write(path, text).expect("write file");
}

// Verifies: gh #749 - a changed extension without a new version fails, and a
// bump or a test-only change passes.
#[cfg(unix)]
#[test]
fn a_changed_extension_needs_a_new_version() {
    let root = lca_testkit::ScratchDir::new("gh749-version-check");
    write_file(
        &root.join("scripts/extension-versions.sh"),
        &std::fs::read_to_string(script("extension-versions.sh")).expect("read script"),
    );
    write_file(
        &root.join(".github/workflows/publish.yml"),
        "env:\n  EXTENSIONS: demo\n",
    );
    write_file(
        &root.join(".github/workflows/publish-extensions.yml"),
        "env:\n  EXTENSIONS: demo\n",
    );
    write_file(
        &root.join("extensions/demo/extension.toml"),
        "version = \"0.1.0\"\nabi = \"0.7\"\n",
    );
    write_file(&root.join("extensions/demo/src/lib.rs"), "old source\n");
    write_file(&root.join("extensions/demo/tests/demo.rs"), "old test\n");
    assert!(git(&root, &["init", "-q"]).status.success());
    assert!(git(&root, &["add", "."]).status.success());
    assert!(
        git(&root, &["commit", "-q", "-m", "initial"])
            .status
            .success()
    );
    assert!(git(&root, &["tag", "v0.1.0"]).status.success());

    let check = || {
        run(
            &root.join("scripts/extension-versions.sh"),
            &[],
            &root,
            None,
        )
    };

    write_file(&root.join("extensions/demo/src/lib.rs"), "new source\n");
    let changed = check();
    assert_eq!(changed.status.code(), Some(1), "changed source fails");
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&changed.stdout),
        String::from_utf8_lossy(&changed.stderr)
    );
    assert!(said.contains("extensions/demo/extension.toml"), "{said}");
    assert!(said.contains("still version 0.1.0"), "{said}");

    write_file(
        &root.join("extensions/demo/extension.toml"),
        "version = \"0.1.1\"\nabi = \"0.7\"\n",
    );
    let bumped = check();
    assert_eq!(
        bumped.status.code(),
        Some(0),
        "a new version passes: {}",
        String::from_utf8_lossy(&bumped.stderr)
    );

    write_file(&root.join("extensions/demo/src/lib.rs"), "old source\n");
    write_file(
        &root.join("extensions/demo/extension.toml"),
        "version = \"0.1.0\"\nabi = \"0.7\"\n",
    );
    write_file(&root.join("extensions/demo/tests/demo.rs"), "new test\n");
    let test_only = check();
    assert_eq!(
        test_only.status.code(),
        Some(0),
        "a test-only change passes: {}",
        String::from_utf8_lossy(&test_only.stderr)
    );
}

// Verifies: gh #749 - every row of the next catalog names its manifest version.
#[test]
fn the_next_catalog_names_the_version_of_each_manifest() {
    let catalog_path = repo().join("extensions/catalog-next.toml");
    let catalog: toml::Value = std::fs::read_to_string(&catalog_path)
        .expect("read catalog-next")
        .parse()
        .expect("parse catalog-next");
    let rows = catalog["extension"].as_array().expect("extension rows");
    assert!(!rows.is_empty());
    for row in rows {
        let name = row["name"].as_str().expect("name");
        let version = row["version"].as_str().expect("version");
        let manifest_path = repo().join("extensions").join(name).join("extension.toml");
        let manifest: toml::Value = std::fs::read_to_string(&manifest_path)
            .unwrap_or_else(|err| panic!("read {}: {err}", manifest_path.display()))
            .parse()
            .unwrap_or_else(|err| panic!("parse {}: {err}", manifest_path.display()));
        assert_eq!(
            manifest["version"].as_str(),
            Some(version),
            "{name}: catalog-next says {version}, extension.toml disagrees"
        );
    }
}
