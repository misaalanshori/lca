#!/usr/bin/env bash
# Resolve the pinned WASI SDK 24.0 that rquickjs-sys compiles QuickJS-NG against.
#
# `rquickjs-sys` curl-downloads wasi-sdk-24.0 into OUT_DIR whenever the guest
# build has no `WASI_SDK` (gh #192, ADR-0060). That is a network dependency in
# a build script and unpinned bytes, so every repo path that compiles the
# js-host guest resolves the SDK here first, and this script never runs inside
# a Cargo build script.
#
# The cache is `.cache/wasi-sdk-24/<platform>` (gitignored). A caller may also
# set `WASI_SDK` to an existing extracted SDK; the path is validated and used
# as-is. Otherwise the pinned upstream release tarball is downloaded once,
# checked against the recorded SHA-256, extracted, and the tarball discarded.
#
# License: WASI SDK 24.0 is Apache-2.0
# (https://github.com/WebAssembly/wasi-sdk/blob/wasi-sdk-24/LICENSE).
#
# Upstream assets and SHA-256 (wasi-sdk-24.0, 2024-08-02):
#   x86_64-linux  c6c38aab56e5de88adf6c1ebc9c3ae8da72f88ec2b656fb024eda8d4167a0bc5
#   arm64-linux   ae6c1417ea161e54bc54c0a168976af57a0c6e53078857886057a71a0d928646
#   x86_64-macos  4bfc274ae8b68c771dd93e32ad4bd695336ca46b585beb3b1260e5602dbc11a2
#   arm64-macos   aeae999396d5f5caa5ce419f52e83c35869d5fd21d40af80acba2c80f51b0b3a
#   x86_64-windows 0f934c6e7e171b5627c81b697a9e57e96d65cd889f56ce6077350de48978afd3
#
# Usage: WASI_SDK="$(bash scripts/wasi-sdk.sh)"
set -euo pipefail

version="24.0"
release="24"
root="$(cd "$(dirname "$0")/.." && pwd)"
cache="${WASI_SDK_CACHE:-$root/.cache/wasi-sdk-24}"

fail() {
    echo "wasi-sdk: $*" >&2
    exit 1
}

sdk_is_valid() {
    local dir="$1"
    [ -d "$dir/share/wasi-sysroot" ] || return 1
    [ -x "$dir/bin/clang" ] || [ -x "$dir/bin/clang.exe" ] || return 1
    [ -x "$dir/bin/ar" ] || [ -x "$dir/bin/ar.exe" ] || return 1
}

if [ -n "${WASI_SDK:-}" ]; then
    sdk_is_valid "$WASI_SDK" || fail "WASI_SDK=$WASI_SDK does not look like an extracted wasi-sdk (need bin/clang, bin/ar and share/wasi-sysroot)"
    (cd "$WASI_SDK" && pwd)
    exit 0
fi

os="$(uname -s | tr '[:upper:]' '[:lower:]')"
case "$os" in
    linux) os=linux ;;
    darwin) os=macos ;;
    mingw* | msys* | cygwin*) os=windows ;;
    *) fail "unsupported host OS '$os'; use WASI_SDK to point at an extracted wasi-sdk 24.0" ;;
esac
arch="$(uname -m)"
case "$arch" in
    x86_64 | amd64) arch=x86_64 ;;
    arm64 | aarch64) arch=arm64 ;;
    *) fail "unsupported host architecture '$arch'; use WASI_SDK to point at an extracted wasi-sdk 24.0" ;;
esac
platform="${arch}-${os}"

case "$platform" in
    x86_64-linux)
        sha256="c6c38aab56e5de88adf6c1ebc9c3ae8da72f88ec2b656fb024eda8d4167a0bc5"
        ;;
    arm64-linux)
        sha256="ae6c1417ea161e54bc54c0a168976af57a0c6e53078857886057a71a0d928646"
        ;;
    x86_64-macos)
        sha256="4bfc274ae8b68c771dd93e32ad4bd695336ca46b585beb3b1260e5602dbc11a2"
        ;;
    arm64-macos)
        sha256="aeae999396d5f5caa5ce419f52e83c35869d5fd21d40af80acba2c80f51b0b3a"
        ;;
    x86_64-windows)
        sha256="0f934c6e7e171b5627c81b697a9e57e96d65cd889f56ce6077350de48978afd3"
        ;;
    *)
        fail "no pinned wasi-sdk $version asset for '$platform'; use WASI_SDK to point at an extracted wasi-sdk 24.0"
        ;;
esac

sdk_dir="$cache/$platform"
marker="$sdk_dir/.sha256"
if [ -d "$sdk_dir" ] && [ -f "$marker" ] && [ "$(cat "$marker")" = "$sha256" ] && sdk_is_valid "$sdk_dir"; then
    printf '%s\n' "$sdk_dir"
    exit 0
fi

asset="wasi-sdk-${version}-${platform}.tar.gz"
url="https://github.com/WebAssembly/wasi-sdk/releases/download/wasi-sdk-${release}/${asset}"

mkdir -p "$cache"
scratch="$(mktemp -d "$cache/.unpack.XXXXXX")"
trap 'rm -rf "$scratch"' EXIT

echo "wasi-sdk: fetching pinned wasi-sdk $version ($platform)" >&2
curl -fsSL --retry 3 --retry-delay 2 -o "$scratch/$asset" "$url" \
    || fail "could not download $url; put an extracted SDK at WASI_SDK or pre-populate $sdk_dir"

if command -v sha256sum >/dev/null 2>&1; then
    actual="$(sha256sum "$scratch/$asset" | awk '{print $1}')"
elif command -v shasum >/dev/null 2>&1; then
    actual="$(shasum -a 256 "$scratch/$asset" | awk '{print $1}')"
else
    fail "neither sha256sum nor shasum is available to verify $asset"
fi
[ "$actual" = "$sha256" ] || fail "SHA-256 mismatch for $asset: got $actual, expected $sha256"

mkdir -p "$scratch/sdk"
tar -xzf "$scratch/$asset" --strip-components 1 -C "$scratch/sdk" \
    || fail "could not extract $asset"
sdk_is_valid "$scratch/sdk" || fail "extracted $asset does not contain bin/clang, bin/ar and share/wasi-sysroot"
rm -f "$scratch/$asset"
printf '%s\n' "$sha256" > "$scratch/sdk/.sha256"

rm -rf "$sdk_dir"
mv "$scratch/sdk" "$sdk_dir"
printf '%s\n' "$sdk_dir"
