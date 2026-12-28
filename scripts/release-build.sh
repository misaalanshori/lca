#!/usr/bin/env bash
# Build one release binary, the same way everywhere (gh #747).
# usage: release-build.sh <target> <output folder> [cargo arguments...]
set -euo pipefail
target="${1:?target}"
mkdir -p "${2:?output folder}"
out=$(cd "$2" && pwd)
shift 2
cd "$(dirname "$0")/.."

# A build outside CI embeds a freshly downloaded model list (build_support.rs).
export CI=true
unset LCA_MODELS_CATALOG
RUSTFLAGS=$(bash scripts/release-flags.sh "$target")
export RUSTFLAGS

name="lca-$target" file=lca
case "$target" in
    *-unknown-linux-musl) build=(cargo zigbuild) ;;
    *-pc-windows-msvc) build=(cargo xwin build) name="$name.exe" file=lca.exe ;;
    *-apple-darwin) build=(cargo build) ;;
    *) echo "release-build: $target is not a release target" >&2; exit 1 ;;
esac
"${build[@]}" --release --locked --target "$target" -p lca-cli "$@"
cp "${CARGO_TARGET_DIR:-target}/$target/release/$file" "$out/$name"

if grep -a -q -F "$HOME/" "$out/$name"; then
    echo "::error::$name contains paths of the build machine:" >&2
    grep -a -o -E "$HOME/[[:print:]]{0,100}" "$out/$name" | sort -u | head -n 20 >&2 || true
    exit 1
fi
echo "release-build: $name"
