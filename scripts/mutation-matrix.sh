#!/usr/bin/env bash
# The scheduled sweep's matrix: one job per (crate, shard), derived from the
# tier inventory in `scripts/mutants.sh` and the mutants each crate generates.
#
# The inventory lives in exactly one place (`scripts/mutants.sh`'s `TIER2` and
# `TIER3`); this script is how a workflow gets from it to a job list without
# copying the names into YAML. The shard count is not a taste: it is
# `ceil(mutants / MUTATION_SHARD_TARGET)`, because a job that is killed by its
# own ceiling reports nothing, and a schedule whose biggest crate never finishes
# is coverage that rots silently (gh #416).
#
# Output: one JSON array on stdout, ready for `fromJSON`:
#
#   [{"tier":2,"package":"lca-provider","shard":0,"shards":1}, ...]
#
# Measured on this tree (2026-11-30, 4-core box, 4 jobs): ~7.4 s per mutant for
# `lca-provider` (54 mutants in 398 s). The GitHub runner runs the script's
# default 2 jobs and is slower: the ~800-mutant `lca-ui` shards took 114-163
# minutes there on 2027-01-01, and one hit the 180-minute ceiling. So the
# default 600-mutant shard is ~85-122 minutes on that runner, under the
# ceiling with room for the crate's cold build and its slow mutants.
#
# Verifies: docs/testing-plan.md section 13, gh #416.
set -euo pipefail

cd "$(dirname "$0")/.."

readonly TARGET="${MUTATION_SHARD_TARGET:-600}"
readonly TIERS="${MUTATION_TIERS:-2 3}"

mutants_bin="${MUTANTS_BIN:-}"
if [ -z "$mutants_bin" ]; then
    mutants_bin=$(command -v cargo-mutants 2>/dev/null || true)
fi
if [ -z "$mutants_bin" ]; then
    for candidate in "${CARGO_HOME:-$HOME/.cargo}/bin/cargo-mutants" "$HOME/.cargo/bin/cargo-mutants"; do
        if [ -x "$candidate" ]; then
            mutants_bin=$candidate
            break
        fi
    done
fi
if [ -z "$mutants_bin" ]; then
    echo "mutation-matrix: cargo-mutants is not installed; install the pinned version:" >&2
    echo "  cargo install cargo-mutants --locked --version 27.1.0" >&2
    exit 1
fi

case "$TARGET" in
    '' | *[!0-9]*)
        echo "mutation-matrix: MUTATION_SHARD_TARGET must be a positive integer, got $TARGET" >&2
        exit 2
        ;;
    0)
        echo "mutation-matrix: MUTATION_SHARD_TARGET must be at least 1" >&2
        exit 2
        ;;
esac

entries=()
# `MUTATION_PACKAGES` is a manual re-run's scope (a workflow dispatch picks an
# audit target without editing the inventory): one package or a list, in the
# tier it belongs to.
if [ -n "${MUTATION_PACKAGES:-}" ]; then
    PLANNED=""
    for pkg in ${MUTATION_PACKAGES//,/ }; do
        for tier in $TIERS; do
            if bash scripts/mutants.sh --tier-list "$tier" | grep -qx "$pkg"; then
                PLANNED+="$tier:$pkg "
            fi
        done
    done
    if [ -z "$PLANNED" ]; then
        echo "mutation-matrix: MUTATION_PACKAGES names no package of tier(s) $TIERS" >&2
        exit 2
    fi
else
    PLANNED=""
    for tier in $TIERS; do
        for pkg in $(bash scripts/mutants.sh --tier-list "$tier"); do
            PLANNED+="$tier:$pkg "
        done
    done
fi

for scoped in $PLANNED; do
    tier=${scoped%%:*}
    pkg=${scoped#*:}
    # `--list` prints one mutant per line and does not build anything, which is
    # why the plan job is seconds rather than the sweep itself.
    count=$("$mutants_bin" mutants -p "$pkg" --list 2>/dev/null | grep -c . || true)
    shards=$(((count + TARGET - 1) / TARGET))
    [ "$shards" -lt 1 ] && shards=1
    for shard in $(seq 0 $((shards - 1))); do
        entries+=("{\"tier\":$tier,\"package\":\"$pkg\",\"shard\":$shard,\"shards\":$shards}")
    done
    echo "mutation-matrix: $pkg $count mutants -> $shards job(s)" >&2
done

# `${arr[*]}` on an empty array is the same bash-3.2 hazard as `${arr[@]}`, and
# the join is by comma, so the expansion is spelled out rather than quoted.
printf '[%s]\n' "$(
    IFS=,
    # shellcheck disable=SC2048  # the comma join is the point
    echo ${entries[*]+"${entries[*]}"}
)"
