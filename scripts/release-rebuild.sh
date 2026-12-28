#!/usr/bin/env bash
# Build the same commit again, in another folder with another cargo home, and
# compare it with the file that will be published (gh #747, NFR-17).
# usage: release-rebuild.sh <target> <folder with the first build>
set -euo pipefail
target="${1:?target}"
first=$(cd "${2:?folder}" && pwd)
cd "$(dirname "$0")/.."
root="$PWD"
work=$(mktemp -d "${RUNNER_TEMP:-/tmp}/lca-rebuild.XXXXXX")
trap 'git worktree remove --force "$work/elsewhere" >/dev/null 2>&1 || true; rm -rf "$work"' EXIT

git worktree add --quiet --detach "$work/elsewhere" HEAD
CARGO_HOME="$work/cargo" CARGO_TARGET_DIR="$work/target" \
    bash "$work/elsewhere/scripts/release-build.sh" "$target" "$work/second"

name=$(ls "$work/second")
shasum -a 256 "$first/$name" "$work/second/$name"
if ! cmp "$first/$name" "$work/second/$name"; then
    mkdir -p "$root/differs"
    cp "$first/$name" "$root/differs/first-$name"
    cp "$work/second/$name" "$root/differs/second-$name"
    echo "::error::$name differs when it is built in another folder, so nobody can check it (NFR-17)" >&2
    exit 1
fi
echo "release-rebuild: $name is identical when it is built elsewhere"
