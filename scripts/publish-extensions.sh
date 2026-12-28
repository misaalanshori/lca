#!/usr/bin/env bash
# Build, check and publish first-party extensions (gh #749).
#
# usage: publish-extensions.sh build <name>...
#        publish-extensions.sh check <name>...   compare with the registry, push nothing
#        publish-extensions.sh push  <name>...   NEWEST=false leaves `latest` alone
set -euo pipefail
cd "$(dirname "$0")/.."
mode="${1:?build, check or push}"
shift
[ $# -gt 0 ] || { echo "publish-extensions: no extension named" >&2; exit 1; }

wasm() { echo "target/wasm32-wasip2/release/${1//-/_}.wasm"; }
field() { sed -n "s/^$2 = \"\(.*\)\"\$/\1/p" "extensions/$1/extension.toml" | head -n 1; }
oci() { # oci [--check] <name> <tag>
    local flag=()
    if [ "$1" = --check ]; then flag=(--check); shift; fi
    bash scripts/publish-oci.sh "${flag[@]+"${flag[@]}"}" \
        "misaalanshori/lca/$1" "$2" "$(wasm "$1")" "extensions/$1/extension.toml"
}

build() {
    RUSTFLAGS=$(bash scripts/release-flags.sh)
    # js-host compiles C (gh #192): the pinned SDK, never a download inside a build script.
    WASI_SDK=$(bash scripts/wasi-sdk.sh)
    # RUSTFLAGS does not reach that C code, and its assertions would print the build folder.
    CFLAGS_wasm32_wasip2="-ffile-prefix-map=$PWD/target=/out"
    export RUSTFLAGS WASI_SDK CFLAGS_wasm32_wasip2
    local name
    # One at a time. Several -p together can switch on more features in a shared
    # crate, and the bytes would then depend on the rest of the list.
    for name in "$@"; do
        cargo build --release --locked --target wasm32-wasip2 -p "$name"
        if grep -a -q -F -e "$HOME/" -e "$PWD/" "$(wasm "$name")"; then
            echo "::error::$name contains paths of the build machine:" >&2
            grep -a -o -E "($HOME|$PWD)/[[:print:]]{0,100}" "$(wasm "$name")" | sort -u | head -n 20 >&2 || true
            exit 1
        fi
    done
}

check() {
    local name version status changed=()
    for name in "$@"; do
        version=$(field "$name" version)
        status=0
        oci --check "$name" "$version" || status=$?
        case "$status" in
            0) ;;
            3) changed+=("$name $version") ;;
            *) exit "$status" ;;
        esac
    done
    if [ "${#changed[@]}" -gt 0 ]; then
        printf '::error::already published with other content: %s. Raise `version` in extensions/<name>/extension.toml and in extensions/catalog-next.toml.\n' \
            "$(IFS=,; echo "${changed[*]}")" >&2
        exit 1
    fi
}

push() {
    check "$@" # all of them first, so a refusal moves nothing
    local name
    for name in "$@"; do
        oci "$name" "$(field "$name" version)"
        oci "$name" "abi-$(field "$name" abi)"
        if [ "${NEWEST:-true}" = true ]; then oci "$name" latest; fi
    done
}

case "$mode" in
    build | check | push) "$mode" "$@" ;;
    *) echo "publish-extensions: unknown mode $mode" >&2; exit 1 ;;
esac
