#!/usr/bin/env bash
# Print the RUSTFLAGS of every published build (gh #747, NFR-17): no path of
# the machine that built it ends up in the file.
# usage: release-flags.sh [target]
set -euo pipefail
cd "$(dirname "$0")/.."
target_dir="${CARGO_TARGET_DIR:-$PWD/target}"
case "$target_dir" in /*) ;; *) target_dir="$PWD/$target_dir" ;; esac
cargo_home="${CARGO_HOME:-$HOME/.cargo}"
case "$PWD$target_dir$cargo_home" in
    *' '*) echo "release-flags: RUSTFLAGS cannot hold a path with a space" >&2; exit 1 ;;
esac
# The last matching prefix wins, so the target folder comes after the checkout.
flags="--remap-path-prefix=$PWD=/src --remap-path-prefix=$cargo_home=/cargo --remap-path-prefix=$target_dir=/out"
case "${1:-}" in
    # Without it the linker writes the current time into the file.
    *-pc-windows-msvc) flags="$flags -Clink-arg=/Brepro" ;;
esac
printf '%s\n' "$flags"
