//! Gh #192 phase P0 (ADR-0060): the `js-host` guest's QuickJS C build uses a
//! pinned WASI SDK 24.0 and never falls into `rquickjs-sys`'s curl download.
//!
//! `rquickjs-sys/build.rs` downloads wasi-sdk-24 into `OUT_DIR` when
//! `target_os = wasi` and `WASI_SDK` is unset. This row pins the repo contract
//! that every path building the guest resolves `scripts/wasi-sdk.sh` first,
//! that the script verifies recorded SHA-256 hashes before extracting, and
//! that CI caches the extracted SDK.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

fn read(rel: &str) -> String {
    let path = root().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {path:?}: {err}"))
}

const PINNED_SHA256: &[(&str, &str)] = &[
    (
        "x86_64-linux",
        "c6c38aab56e5de88adf6c1ebc9c3ae8da72f88ec2b656fb024eda8d4167a0bc5",
    ),
    (
        "arm64-linux",
        "ae6c1417ea161e54bc54c0a168976af57a0c6e53078857886057a71a0d928646",
    ),
    (
        "x86_64-macos",
        "4bfc274ae8b68c771dd93e32ad4bd695336ca46b585beb3b1260e5602dbc11a2",
    ),
    (
        "arm64-macos",
        "aeae999396d5f5caa5ce419f52e83c35869d5fd21d40af80acba2c80f51b0b3a",
    ),
    (
        "x86_64-windows",
        "0f934c6e7e171b5627c81b697a9e57e96d65cd889f56ce6077350de48978afd3",
    ),
];

// Verifies: gh #192 P0 row - the SDK pin has every supported CI platform's
// recorded hash, verifies the download before extracting, the wasm-check gate
// exports WASI_SDK before its cargo build, and every workflow that builds the
// wasm target caches the SDK and exports WASI_SDK first. A mutation that drops
// the pin, removes the hash check, or lets a build run without WASI_SDK
// reddens here.
#[test]
fn the_wasm_build_uses_the_pinned_wasi_sdk_and_never_downloads() {
    let manifest = read("extensions/js-host/Cargo.toml");
    assert!(
        manifest.contains(r#"rquickjs = { version = "=0.15.0""#),
        "rquickjs is pinned to exactly 0.15.0:\n{manifest}"
    );

    let script = read("scripts/wasi-sdk.sh");
    assert!(
        script.contains("version=\"24.0\""),
        "the script pins wasi-sdk 24.0"
    );
    for (platform, sha) in PINNED_SHA256 {
        assert!(
            script.contains(&format!("{platform})")),
            "the script handles platform `{platform}`"
        );
        assert!(
            script.contains(sha),
            "the script records the SHA-256 for `{platform}`: {sha}"
        );
    }
    let download = script.find("curl ").expect("the script fetches the SDK");
    let verify = script
        .find("sha256sum \"$scratch/$asset\"")
        .expect("the script verifies sha256sum");
    assert!(
        script.contains("shasum -a 256"),
        "the script also verifies on macOS hosts without sha256sum"
    );
    let extract = script
        .find("tar -xzf \"$scratch/$asset\"")
        .expect("the script extracts the SDK");
    assert!(
        download < verify && verify < extract,
        "download -> verify -> extract order keeps unverified bytes from being unpacked"
    );
    assert!(
        script.contains("WASI_SDK") && script.contains("sdk_is_valid"),
        "the script validates an externally supplied WASI_SDK as well"
    );
    assert!(
        read(".gitignore").contains("/.cache"),
        "the SDK cache is gitignored"
    );

    let wasm_check = read("scripts/wasm-check.sh");
    let export = wasm_check
        .find("WASI_SDK=\"$(bash scripts/wasi-sdk.sh)\"")
        .expect("wasm-check resolves the pinned SDK");
    let export_env = wasm_check
        .find("export WASI_SDK")
        .expect("wasm-check exports WASI_SDK to the cargo build");
    let build = wasm_check
        .find("cargo build --release --target \"$target\"")
        .expect("wasm-check builds the components");
    assert!(
        export < export_env && export_env < build,
        "wasm-check must resolve and export WASI_SDK before its wasm cargo build"
    );

    let ci = read(".github/workflows/ci.yml");
    assert!(
        ci.contains("path: .cache/wasi-sdk-24"),
        "the extension components build job caches the pinned SDK"
    );
    assert!(
        ci.contains("key: wasi-sdk-24-${{ runner.os }}-${{ runner.arch }}-${{ hashFiles('scripts/wasi-sdk.sh') }}"),
        "the SDK cache key tracks the pinned script"
    );
    assert!(
        ci.contains("bash scripts/wasm-check.sh"),
        "the extension components build job still runs the wasm gate"
    );

    let workflow_files = [
        ".github/workflows/ci.yml",
        ".github/workflows/publish.yml",
        ".github/workflows/publish-extensions.yml",
        ".github/workflows/unstable.yml",
    ];
    let mut workflow_builds = 0usize;
    for rel in workflow_files {
        let text = read(rel);
        let mut rest = text.as_str();
        while let Some(pos) = rest.find("cargo build --release --target wasm32-wasip2") {
            workflow_builds += 1;
            let before = &rest[..pos];
            assert!(
                before.contains("WASI_SDK=\"$(bash scripts/wasi-sdk.sh)\""),
                "{rel}: this wasm32-wasip2 cargo build does not resolve the pinned WASI SDK first"
            );
            assert!(
                text.contains("path: .cache/wasi-sdk-24"),
                "{rel}: the job does not cache the pinned WASI SDK"
            );
            rest = &rest[pos + "cargo build --release --target wasm32-wasip2".len()..];
        }
    }
    let publish_extensions = read("scripts/publish-extensions.sh");
    let export = publish_extensions
        .find("WASI_SDK=$(bash scripts/wasi-sdk.sh)")
        .expect("publish-extensions resolves the pinned SDK");
    let build = publish_extensions
        .find("cargo build --release --locked --target wasm32-wasip2")
        .expect("publish-extensions builds the components");
    assert!(
        export < build,
        "publish-extensions must resolve WASI_SDK before its wasm cargo build"
    );
    for rel in [
        ".github/workflows/publish.yml",
        ".github/workflows/publish-extensions.yml",
    ] {
        assert!(
            read(rel).contains("bash scripts/publish-extensions.sh build $EXTENSIONS"),
            "{rel}: the first-party component build goes through the script that pins WASI_SDK"
        );
    }
    assert!(
        workflow_builds >= 1,
        "the workflow scan saw {workflow_builds} wasm builds; the build-step shape moved"
    );

    for rel in [
        "scripts/wasi-sdk.sh",
        "scripts/wasm-check.sh",
        ".github/workflows/ci.yml",
        ".github/workflows/publish.yml",
        ".github/workflows/publish-extensions.yml",
        ".github/workflows/unstable.yml",
    ] {
        assert!(
            !read(rel).contains("RQUICKJS_SYS_NO_WASI_SDK"),
            "{rel}: no bypass of the pinned WASI SDK"
        );
    }
}
