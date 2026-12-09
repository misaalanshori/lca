//! The fixtures these rows share: a probe component, an install tree, the two
//! loopback mock registries, and the git-fixture helpers.
//!
//! Gh #561 split `tests/registry.rs` (1,140 lines) by the subjects it and the crate
//! already had. These were the only shared items in the file, so they live here;
//! `component` in `tests/archive_ceilings.rs` is a *different* fixture (a 3-line
//! magic blob for the bomb rows), so this is not a dedupe of a copy - it is one
//! file's own fixtures being shared inside its new siblings.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

pub(super) const MANIFEST: &str = r#"name = "word-count"
version = "1.0.0"
abi = "0.4"
worlds = ["tool"]
description = "Counts words."

[capabilities.process]
reason = "Runs wc for you."
"#;

pub(super) const MANIFEST_REORDERED: &str = r#"abi = "0.4"
description = "Counts words."
name = "word-count"
version = "1.0.0"
worlds = ["tool"]

[capabilities.process]
reason = "Runs wc for you."
"#;

pub(super) const MANIFEST_WIDENED: &str = r#"name = "word-count"
version = "1.1.0"
abi = "0.4"
worlds = ["tool"]
description = "Counts words."

[capabilities.process]
reason = "Runs wc for you."

[capabilities.net]
hosts = ["api.example.com"]
"#;

pub(super) const MANIFEST_WITH_RESOURCES: &str = r#"name = "word-count"
version = "1.0.0"
abi = "0.4"
worlds = ["tool"]
description = "Counts words."
resources = ["presets", "skills"]

[capabilities.process]
reason = "Runs wc for you."
"#;

// Gh #631's consent rows: the same extension, one authority dimension at a
// time. Each differs from [`MANIFEST`] in exactly the way its row names.

/// `[MANIFEST]` plus a skill pack - a new `resources` kind, which reaches the
/// model's prompt and is therefore authority.
pub(super) const MANIFEST_WITH_SKILLS: &str = r#"name = "word-count"
version = "1.1.0"
abi = "0.4"
worlds = ["tool"]
description = "Counts words."
resources = ["skills"]

[capabilities.process]
reason = "Runs wc for you."
"#;

/// `[MANIFEST]` plus a second world - a new hook into the turn.
pub(super) const MANIFEST_WITH_WORLD: &str = r#"name = "word-count"
version = "1.1.0"
abi = "0.4"
worlds = ["tool", "hooks-tool-call"]
description = "Counts words."

[capabilities.process]
reason = "Runs wc for you."
"#;

/// A `fs` grant to the workspace, writable.
pub(super) const MANIFEST_FS_READ_WRITE: &str = r#"name = "word-count"
version = "1.1.0"
abi = "0.4"
worlds = ["tool"]
description = "Counts words."

[capabilities.fs]
workspace = "read-write"
"#;

/// The same grant, narrowed to reading.
pub(super) const MANIFEST_FS_READ: &str = r#"name = "word-count"
version = "1.2.0"
abi = "0.4"
worlds = ["tool"]
description = "Counts words."

[capabilities.fs]
workspace = "read"
"#;

/// [`MANIFEST`] with a comment and reordered keys: parses to the same
/// authority, so it must not ask.
pub(super) const MANIFEST_COMMENTED: &str = r#"# Counts words in the workspace.
abi = "0.4"
name = "word-count"
version = "1.0.0"
worlds = ["tool"]
description = "Counts words."

[capabilities.process]
reason = "Runs wc for you." # unchanged authority
"#;

pub(super) fn component() -> Vec<u8> {
    // Not a real component: the resolvers treat it as opaque bytes with
    // a content digest, which is all the rules under test care about.
    b"\0asm\x01\0\0\0-lca-test-component".to_vec()
}

pub(super) fn tree(name: &str) -> lca_registry::InstallTree {
    let root = lca_testkit::scratch_path(&format!("lca-registry-{name}"));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("mkdir");
    lca_registry::InstallTree::new(root)
}

/// A **two-layer** artifact (gh #631): `extension.toml` rides in `layers[1]` and
/// the config blob is not served at all - the layout the resolver's fallback
/// exists for, and the one no row exercised.
///
/// `broken_second_layer` claims a digest that does not describe the bytes it
/// serves, so a row can prove the fallback *verifies* rather than accepts.
pub(super) async fn mock_oci_two_layer(
    broken_second_layer: bool,
) -> (String, tokio::task::JoinHandle<()>) {
    use sha2::{Digest, Sha256};
    let manifest_toml = MANIFEST.as_bytes().to_vec();
    let component_bytes = component();
    let layer_digest = format!("sha256:{:x}", Sha256::digest(&component_bytes));
    let toml_digest = format!("sha256:{:x}", Sha256::digest(&manifest_toml));
    let claimed_toml = if broken_second_layer {
        format!("sha256:{:x}", Sha256::digest(b"not the manifest"))
    } else {
        toml_digest
    };
    // A config digest nothing serves: a two-layer artifact has no config blob,
    // which is exactly the `404` that puts the resolver on the fallback.
    let absent_config = format!("sha256:{:x}", Sha256::digest(b"no config blob"));
    let image_manifest = serde_json::json!({
        "schemaVersion": 2,
        "mediaType": "application/vnd.oci.image.manifest.v1+json",
        "config": {
            "mediaType": "text/plain",
            "digest": absent_config,
            "size": 0,
        },
        "layers": [{
            "mediaType": "application/wasm",
            "digest": layer_digest,
            "size": component_bytes.len(),
        }, {
            "mediaType": "text/plain",
            "digest": claimed_toml,
            "size": manifest_toml.len(),
        }],
    })
    .to_string();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let handle = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 16384];
            let mut read = 0;
            loop {
                match stream.read(&mut buf[read..]).await {
                    Ok(0) => break,
                    Ok(n) => {
                        read += n;
                        if buf[..read].windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let request = String::from_utf8_lossy(&buf[..read]).into_owned();
            let target = request.split_whitespace().nth(1).unwrap_or("/").to_string();
            let answer: Option<(Vec<u8>, &str)> = if target.contains("/manifests/") {
                Some((
                    image_manifest.clone().into_bytes(),
                    "application/vnd.oci.image.manifest.v1+json",
                ))
            } else if target.contains(&layer_digest) {
                Some((component_bytes.clone(), "application/wasm"))
            } else if target.contains(&claimed_toml) {
                Some((manifest_toml.clone(), "text/plain"))
            } else {
                None
            };
            let (status, body, content_type) = match answer {
                Some((body, content_type)) => ("200 OK", body, content_type),
                None => ("404 Not Found", Vec::new(), "text/plain"),
            };
            let head = format!(
                "HTTP/1.1 {status}\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes()).await;
            let _ = stream.write_all(&body).await;
        }
    });
    (format!("{addr}/example/word-count"), handle)
}

/// A local anonymous OCI registry: config blob carries the manifest,
/// layer0 the component, digests honored (our publishing convention).
pub(super) async fn mock_oci(broken_digests: bool) -> (String, tokio::task::JoinHandle<()>) {
    mock_oci_serving(MANIFEST, broken_digests).await
}

/// A registry that reports what it served and what it was asked for, for the
/// rows that need the *bytes* (a digest pin is a claim about them) or the
/// *request line* (a pin must be sent as a digest, not a tag) - gh #631.
pub(super) struct Pinned {
    /// `addr/example/word-count`: neither a tag nor a digest.
    pub(super) reference: String,
    /// The manifest document exactly as served, so a row can name its digest.
    pub(super) manifest_bytes: String,
    /// Every request target, in order (`/v2/example/word-count/manifests/...`).
    pub(super) requests: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    /// The serving task; the row aborts it when done.
    pub(super) server: tokio::task::JoinHandle<()>,
}

impl Pinned {
    /// The `@sha256:` form of the manifest this mock serves.
    pub(super) fn manifest_digest(&self) -> String {
        use sha2::{Digest, Sha256};
        format!(
            "sha256:{:x}",
            Sha256::digest(self.manifest_bytes.as_bytes())
        )
    }

    /// The request targets the mock saw.
    pub(super) fn paths(&self) -> Vec<String> {
        self.requests.lock().expect("requests").clone()
    }
}

/// [`mock_oci`], but recording request targets and handing back the manifest
/// bytes (gh #631).
pub(super) async fn mock_oci_pinned() -> Pinned {
    use sha2::{Digest, Sha256};
    let manifest_toml = MANIFEST.as_bytes().to_vec();
    let component_bytes = component();
    let config_digest = format!("sha256:{:x}", Sha256::digest(&manifest_toml));
    let layer_digest = format!("sha256:{:x}", Sha256::digest(&component_bytes));
    let manifest_bytes = serde_json::json!({
        "schemaVersion": 2,
        "mediaType": "application/vnd.oci.image.manifest.v1+json",
        "config": {
            "mediaType": "text/plain",
            "digest": config_digest,
            "size": manifest_toml.len(),
        },
        "layers": [{
            "mediaType": "application/wasm",
            "digest": layer_digest,
            "size": component_bytes.len(),
        }],
    })
    .to_string();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = requests.clone();
    let served_manifest = manifest_bytes.clone();
    let server = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 16384];
            let mut read = 0;
            loop {
                match stream.read(&mut buf[read..]).await {
                    Ok(0) => break,
                    Ok(n) => {
                        read += n;
                        if buf[..read].windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let request = String::from_utf8_lossy(&buf[..read]).into_owned();
            let target = request.split_whitespace().nth(1).unwrap_or("/").to_string();
            seen.lock().expect("requests").push(target.clone());
            let (body, content_type) = if target.contains("/manifests/") {
                (
                    served_manifest.clone().into_bytes(),
                    "application/vnd.oci.image.manifest.v1+json",
                )
            } else if target.contains(&config_digest) {
                (manifest_toml.clone(), "text/plain")
            } else if target.contains("/blobs/") {
                (component_bytes.clone(), "application/wasm")
            } else {
                (b"{}".to_vec(), "application/json")
            };
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: {}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                content_type,
                body.len()
            );
            let _ = stream.write_all(head.as_bytes()).await;
            let _ = stream.write_all(&body).await;
        }
    });
    Pinned {
        reference: format!("{addr}/example/word-count"),
        manifest_bytes,
        requests,
        server,
    }
}

pub(super) async fn mock_oci_serving(
    manifest: &str,
    broken_digests: bool,
) -> (String, tokio::task::JoinHandle<()>) {
    use sha2::{Digest, Sha256};
    let manifest_toml = manifest.as_bytes().to_vec();
    let component_bytes = component();
    let config_digest = format!("sha256:{:x}", Sha256::digest(&manifest_toml));
    let layer_digest = format!("sha256:{:x}", Sha256::digest(&component_bytes));
    let claimed_layer = if broken_digests {
        format!("sha256:{:x}", Sha256::digest(b"something else entirely"))
    } else {
        layer_digest.clone()
    };
    let image_manifest = serde_json::json!({
        "schemaVersion": 2,
        "mediaType": "application/vnd.oci.image.manifest.v1+json",
        "config": {
            "mediaType": "text/plain",
            "digest": config_digest,
            "size": manifest_toml.len(),
        },
        "layers": [{
            "mediaType": "application/wasm",
            "digest": claimed_layer,
            "size": component_bytes.len(),
        }],
    })
    .to_string();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let handle = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 16384];
            let mut read = 0;
            loop {
                match stream.read(&mut buf[read..]).await {
                    Ok(0) => break,
                    Ok(n) => {
                        read += n;
                        if buf[..read].windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let request = String::from_utf8_lossy(&buf[..read]).into_owned();
            let target = request.split_whitespace().nth(1).unwrap_or("/").to_string();
            let (body, content_type) = if target.contains("/manifests/") {
                (
                    image_manifest.clone().into_bytes(),
                    "application/vnd.oci.image.manifest.v1+json",
                )
            } else if target.contains(&config_digest) {
                (manifest_toml.clone(), "text/plain")
            } else if target.contains("/blobs/") {
                (component_bytes.clone(), "application/wasm")
            } else {
                (b"{}".to_vec(), "application/json")
            };
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: {}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                content_type,
                body.len()
            );
            let _ = stream.write_all(head.as_bytes()).await;
            let _ = stream.write_all(&body).await;
        }
    });
    (format!("{addr}/example/word-count"), handle)
}

/// An OCI registry that serves only `present` tags and records every request
/// target, for the channel-fallback rows (gh #646). A tag outside `present`
/// answers `404`, the plain-registry shape the resolver's missing-tag path
/// already classifies.
pub(super) async fn mock_oci_tags(
    present: &[&str],
) -> (
    String,
    std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    tokio::task::JoinHandle<()>,
) {
    use sha2::{Digest, Sha256};
    let manifest_toml = MANIFEST.as_bytes().to_vec();
    let component_bytes = component();
    let config_digest = format!("sha256:{:x}", Sha256::digest(&manifest_toml));
    let layer_digest = format!("sha256:{:x}", Sha256::digest(&component_bytes));
    let image_manifest = serde_json::json!({
        "schemaVersion": 2,
        "mediaType": "application/vnd.oci.image.manifest.v1+json",
        "config": {
            "mediaType": "text/plain",
            "digest": config_digest,
            "size": manifest_toml.len(),
        },
        "layers": [{
            "mediaType": "application/wasm",
            "digest": layer_digest,
            "size": component_bytes.len(),
        }],
    })
    .to_string();
    let present: Vec<String> = present.iter().map(|tag| tag.to_string()).collect();
    let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = requests.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let handle = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 16384];
            let mut read = 0;
            loop {
                match stream.read(&mut buf[read..]).await {
                    Ok(0) => break,
                    Ok(n) => {
                        read += n;
                        if buf[..read].windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let request = String::from_utf8_lossy(&buf[..read]).into_owned();
            let target = request.split_whitespace().nth(1).unwrap_or("/").to_string();
            seen.lock().expect("requests").push(target.clone());
            let (status, body, content_type) = if let Some(tag) = target
                .split("/manifests/")
                .nth(1)
                .filter(|_| target.contains("/manifests/"))
            {
                if present.iter().any(|known| known == tag) {
                    (
                        "200 OK",
                        image_manifest.clone().into_bytes(),
                        "application/vnd.oci.image.manifest.v1+json",
                    )
                } else {
                    ("404 Not Found", Vec::new(), "text/plain")
                }
            } else if target.contains(&config_digest) {
                ("200 OK", manifest_toml.clone(), "text/plain")
            } else if target.contains("/blobs/") {
                ("200 OK", component_bytes.clone(), "application/wasm")
            } else {
                ("200 OK", b"{}".to_vec(), "application/json")
            };
            let head = format!(
                "HTTP/1.1 {status}\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes()).await;
            let _ = stream.write_all(&body).await;
        }
    });
    (addr.to_string(), requests, handle)
}

// Gh #59 helpers: a local git repo with two commits (v1 then v2 of
// one component package), so git-source tests run offline. `None`
// when git is missing: the resolver names the fix instead.
pub(super) fn git_repo(name: &str) -> Option<std::path::PathBuf> {
    if std::process::Command::new("git")
        .arg("--version")
        .output()
        .is_err()
    {
        return None;
    }
    let root = lca_testkit::scratch_path(&format!("lca-registry-{name}"));
    let _ = std::fs::remove_dir_all(&root);
    let dir = root.join("repo");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .expect("git runs");
        assert!(out.status.success(), "git {args:?}: {:?}", out.stderr);
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    git(&["init", "-q"]);
    std::fs::write(dir.join("extension.toml"), MANIFEST).expect("manifest");
    std::fs::write(dir.join("word-count.wasm"), b"v1-bytes").expect("component");
    git(&["add", "."]);
    git(&["commit", "-qm", "v1"]);
    std::fs::write(dir.join("word-count.wasm"), b"v2-bytes-longer").expect("component");
    git(&["add", "."]);
    git(&["commit", "-qm", "v2"]);
    Some(dir)
}

pub(super) fn head_sha(dir: &std::path::Path) -> String {
    let out = std::process::Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(dir)
        .output()
        .expect("git runs");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A loopback registry that answers one scripted *status* per connection, in
/// order (gh #615: the absence rows need the `401`/`403`/`404` shapes the
/// all-200 mock above cannot say).
///
/// `401` carries the standard `www-authenticate` challenge pointing back at
/// this listener's `/token`; `200` answers a token document. Anything else is
/// answered verbatim with an empty body. The returned string is the bare
/// `host:port` (the shape `mock_oci` returns: `resolve_oci` picks `http` for a
/// loopback host), so a row calls `resolve_oci("{addr}/example/word-count:abi-0.7")`.
pub(super) async fn mock_statuses(
    statuses: Vec<&'static str>,
) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let realm = format!("http://{addr}");
    let handle = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        for status in statuses {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 8192];
            let _ = stream.read(&mut buf).await;
            let (headers, body): (String, &[u8]) = if status.starts_with("401") {
                (
                    format!(
                        "www-authenticate: Bearer realm=\"{realm}/token\",service=\"mock\",scope=\"repository:x/y:pull\"\r\n"
                    ),
                    b"",
                )
            } else if status.starts_with("200") {
                (String::new(), br#"{"token":"tok-615"}"#)
            } else {
                (String::new(), b"")
            };
            let head = format!(
                "HTTP/1.1 {status}\r\n{headers}content-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes()).await;
            let _ = stream.write_all(body).await;
            let _ = stream.shutdown().await;
        }
    });
    (addr.to_string(), handle)
}
