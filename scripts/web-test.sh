#!/usr/bin/env bash
# Runs the portable crates' own tests on wasm32-wasip2 under wasmtime.
# Verifies: docs/testing-plan.md section 13.
set -euo pipefail
case "$(uname -s)" in
    Linux|Darwin) ;;
    *)
        echo "web-test: only Linux and macOS are supported" >&2
        exit 1
        ;;
esac
root="$(cd "$(dirname "$0")/.." && pwd)"

if [ "${1:-}" = --run ]; then # cargo starts each test binary through this
    shift
    scratch="$(mktemp -d)"
    trap 'rm -rf "$scratch"' EXIT
    # `/` has to exist in the guest, with the way to the repository in it (see below).
    mkdir -p "$scratch/home" "$scratch/tmp" "$scratch$root"
    wasmtime run --dir "$scratch::/" --dir "$root::$root" \
        --env HOME=/home --env TMPDIR=/tmp "$@"
    exit
fi

cd "$root"
export CARGO_TARGET_WASM32_WASIP2_RUNNER="bash $root/scripts/web-test.sh --run"
export LCA_MODELS_CATALOG_OFFLINE=1
web_test() { cargo test --locked --no-fail-fast --target wasm32-wasip2 "$@" -- --nocapture; }

web_test --tests -p lca-protocol -p lca-config -p lca-debug -p lca-permissions \
    -p lca-provider -p lca-session -p lca-wire-openai -p lca-wire-anthropic
web_test -p lca-tools --test web_backend
web_test -p lca-sdk --test wasip2_turn
