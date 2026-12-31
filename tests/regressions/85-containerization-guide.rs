//! Gh #85: the npm half is properly declined, but the containerization
//! guidance and the explicit Nix position never landed. This row pins the
//! documentation artifact the audit asked for: the guide exists, is linked
//! from the install paths, and states the static-binary image, volume/secret
//! guidance and the npm/Nix positions.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failure.

use std::path::PathBuf;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(path: &str) -> String {
    std::fs::read_to_string(root().join(path)).unwrap_or_else(|err| panic!("read {path}: {err}"))
}

// Verifies: gh #85 acceptance criterion 1 - the containerization-equivalent
// guide exists, is linked from the install docs and README, and documents the
// static binary, volumes, secret handling, headless/TUI use and the explicit
// npm/Nix positions.
#[test]
fn the_containerization_guide_documents_the_static_binary_and_the_nix_position() {
    let guide = read("docs/containerization.md");
    assert!(
        guide.contains("single static Rust binary"),
        "the guide states the static-binary shape: {guide}"
    );
    assert!(
        guide.contains("FROM scratch") && guide.contains("FROM debian:bookworm-slim AS fetch"),
        "the guide shows a minimal multi-stage Dockerfile"
    );
    assert!(
        guide.contains("artifacts.sha256") && guide.contains("sha256sum -c -"),
        "the guide carries the install.sh verification rule"
    );
    assert!(
        guide.contains("VOLUME") && guide.contains("/data") && guide.contains("/workspace"),
        "the guide mounts the workspace and ~/.lca data home as volumes"
    );
    assert!(
        guide.contains("Never bake API keys") && guide.contains("-e OPENAI_API_KEY"),
        "the guide passes API keys via env, never baked into layers"
    );
    assert!(
        guide.contains("--mount type=bind")
            && guide.contains("cat /run/secrets/openai-key")
            && !guide.contains("pass only its path"),
        "the guide shows mounted secret files read by the container shell"
    );
    assert!(
        guide.contains("debian:bookworm-slim") && guide.contains("not `scratch`"),
        "the guide says the secret-file example needs an image with a shell"
    );
    assert!(
        guide.contains("headless") && guide.contains("-p") && guide.contains("acp"),
        "the guide names the headless/ACP container paths"
    );
    assert!(
        guide.contains("TUI needs a real terminal") && guide.contains("docker run -it"),
        "the guide says the TUI needs a TTY"
    );
    assert!(
        guide.contains("npm is declined")
            && guide.contains("Node.js")
            && guide.contains("install.sh")
            && guide.contains("install.ps1"),
        "the guide states the npm position and the official channels"
    );
    assert!(
        guide.contains("Nix packaging is declined upstream")
            && guide.contains("no upstream support is claimed")
            && guide.contains("Community-driven"),
        "the guide states the Nix position explicitly"
    );

    let installation = read("docs/installation.md");
    assert!(
        installation.contains("(containerization.md)"),
        "docs/installation.md links the containerization guide"
    );
    let readme = read("README.md");
    assert!(
        readme.contains("(docs/containerization.md)"),
        "README.md links the containerization guide"
    );
}
