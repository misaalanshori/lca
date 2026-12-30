#!/usr/bin/env bash
# The web target's check gate: every crate in scripts/web-crates.txt must
# type-check for wasm32-wasip2 with no warnings. Types only; whether the code
# runs there is scripts/web-test.sh's question.
#
# Verifies: docs/testing-plan.md section 13.
set -euo pipefail
cd "$(dirname "$0")/.."

readonly TARGET=wasm32-wasip2
rustup target list --installed | grep -qx "$TARGET" || rustup target add "$TARGET" >/dev/null

args=()
count=0
while read -r crate features; do
    [ -n "$crate" ] || continue
    args+=(-p "$crate")
    for feature in $features; do args+=(--features "$crate/$feature"); done
    count=$((count + 1))
done < <(sed 's/#.*//' scripts/web-crates.txt)
[ "$count" -gt 0 ] || { echo "web-check: scripts/web-crates.txt names no crate" >&2; exit 1; }

# `lca-registry`'s build script must not fetch the model catalog here.
export LCA_MODELS_CATALOG_OFFLINE=1
export RUSTFLAGS="-D warnings"
cargo check --locked --target "$TARGET" "${args[@]}"
CLIPPY_CONF_DIR="$PWD/ci/web" cargo clippy --locked --no-deps --target "$TARGET" "${args[@]}" \
    -- -A clippy::all -D clippy::disallowed_methods
echo "web-check: $count crates check clean for $TARGET"
