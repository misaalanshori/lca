#!/usr/bin/env bash
# Mutation testing: the sweep, its report, and the gate shape.
#
# Coverage says a statement ran. It cannot say whether any assertion would
# notice if the statement were wrong - a permission check whose `!` is dropped
# still executes every line, and a test that only asserts "no error" still
# passes. Mutation testing injects one syntactic defect per mutant and asks the
# suite to fail; a mutant that survives is a place where the suite is green and
# the product is not guaranteed. This script is the one entry point: a human
# and (from gh #416) CI run the same command, the same config
# (`.cargo/mutants.toml`) and the same tier list.
#
# Two modes, one run:
#
#   baseline  Record what survives. Survivors are the *output* - they are
#             phase 2's work list (gh #415) - so this mode exits 0 when the
#             sweep completes, whatever it found.
#   check     The gate shape: same sweep, but exit non-zero if anything
#             survived or timed out. (No CI job calls it yet; gh #416 owns it.)
#
# A *timeout* is not a survivor and not a kill: it is a mutant the harness
# could not run, usually because the mutation made a poll/EOF condition never
# terminate. It is printed in its own column, because a suite that cannot run
# a mutant has learned nothing about that mutant.
#
# One sweep per package, because a package's feature set is part of what its
# tests are: `lca-permissions` and `lca-debug` keep their emission tests behind
# `debug-trace`, and with the feature off `event()` compiles to nothing, so
# every mutant of an emission path survives *by construction* (measured on
# `lca-debug`: 7 emission mutants survive without the feature, 4 of them are
# killed with it on). Per
# package also means per-package wall times, which is what phase 3's gating
# decision needs.
#
# Both modes are bounded. A sweep is a long job, so the whole invocation sits
# under one `timeout` (`MUTANTS_BUDGET`, default 3 hours) that is shared out
# across the packages; a mutation run that wedges ends with a report naming
# what was not reached, not with a worker that never returns.
#
# Verifies: docs/testing-plan.md section 13, gh #414.
set -euo pipefail

cd "$(dirname "$0")/.."

# The Tier 1 set: crates where one flipped boolean is a security defect, a
# secret in a log, or a silently overridden setting, and whose suites are fast
# enough to sweep in minutes. `tests/regressions/414-*.rs` asserts this list is
# the one gh #414 names, so it cannot drift away from the issue.
readonly TIER1="lca-permissions lca-debug lca-config"
readonly BUDGET_SECONDS="${MUTANTS_BUDGET:-10800}"
readonly OUT_ROOT="${MUTANTS_OUT:-target/mutants}"

# The feature each tier package is swept with, and why it is not `--all-features`:
# these two crates compile their emission machinery (and the tests that observe
# it) only under `debug-trace`, so without it a mutation in `event()` is an
# equivalent mutant - nothing can catch it, in any suite. Every other feature in
# the workspace changes product behaviour, so it is chosen per package here
# rather than switched on wholesale.
features_for() {
    case "$1" in
        lca-permissions | lca-debug) echo "debug-trace" ;;
        *) echo "" ;;
    esac
}

usage() {
    cat <<'USAGE'
usage: scripts/mutants.sh [baseline|check] [PACKAGE...]

Inject one defect per mutant and report which ones the suite does not catch.

  baseline            record the sweep (default); survivors are the output
  check               same sweep, exit non-zero if a mutant survived or timed out

PACKAGE...            packages to mutate; default is the Tier 1 set
                      (lca-permissions lca-debug lca-config)

environment:
  MUTANTS_JOBS        worker processes (default: half the CPUs, at least 1)
  MUTANTS_BUDGET      whole-run ceiling in seconds, shared across packages
                      (default 10800)
  MUTANTS_OUT         report root (default target/mutants)

Each package is swept in its own invocation, with the features its tests need,
so the report is per package: $MUTANTS_OUT/<timestamp>/<package>/mutants.out/.
The summary names each report. Per-mutant diffs are in mutants.out/diff/, the
full record in mutants.out/outcomes.json, and the survivors one per line in
mutants.out/missed.txt.
USAGE
}

mode="baseline"
packages=()
while [ $# -gt 0 ]; do
    case "$1" in
        -h | --help)
            usage
            exit 0
            ;;
        baseline | check)
            mode="$1"
            shift
            ;;
        -*)
            echo "mutants: unknown option $1" >&2
            usage >&2
            exit 2
            ;;
        *)
            packages+=("$1")
            shift
            ;;
    esac
done
if [ ${#packages[@]} -eq 0 ]; then
    # shellcheck disable=SC2206  # the tier list is a space-separated constant
    packages=($TIER1)
fi

# `cargo install` puts the binary in $CARGO_HOME/bin (usually ~/.cargo/bin),
# which is not always on PATH - the same trap `scripts/wasm-check.sh` names.
mutants_bin=$(command -v cargo-mutants 2>/dev/null || true)
if [ -z "$mutants_bin" ]; then
    for candidate in "${CARGO_HOME:-$HOME/.cargo}/bin/cargo-mutants" "$HOME/.cargo/bin/cargo-mutants"; do
        if [ -x "$candidate" ]; then
            mutants_bin=$candidate
            break
        fi
    done
fi
if [ -z "$mutants_bin" ]; then
    echo "mutants: cargo-mutants is not installed; install the pinned version:" >&2
    echo "  cargo install cargo-mutants --locked --version 27.1.0" >&2
    exit 1
fi
# The binary is run directly rather than as `cargo mutants`, because the PATH
# is not guaranteed to have it - so it needs its subcommand word (`mutants`,
# which cargo normally supplies) and $CARGO pinned, which is how it invokes
# back into the same toolchain the workspace's rust-toolchain.toml selects.
export CARGO="${CARGO:-$(command -v cargo)}"

jobs="${MUTANTS_JOBS:-}"
if [ -z "$jobs" ]; then
    cpus=$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 2)
    jobs=$((cpus / 2))
    [ "$jobs" -lt 1 ] && jobs=1
fi

stamp=$(date +%Y%m%d-%H%M%S)
started=$(date +%s)
deadline=$((started + BUDGET_SECONDS))
mkdir -p "$OUT_ROOT/$stamp"

echo "mutants: mode=$mode packages=${packages[*]} jobs=$jobs budget=${BUDGET_SECONDS}s"

# `grep -c` prints its count even when there are none, and exits 1 in that
# case - so the `|| true` is what keeps a zero-line bucket from printing "0"
# twice and breaking the summary block.
count() {
    local file="$1"
    [ -f "$file" ] || {
        echo 0
        return
    }
    grep -c . "$file" || true
}

total_gen=0 total_killed=0 total_missed=0 total_timeout=0 total_unviable=0
failed=0
reports=()
survivors=()

for pkg in "${packages[@]}"; do
    remaining=$((deadline - $(date +%s)))
    if [ "$remaining" -le 60 ]; then
        echo "mutants: budget exhausted; skipping $pkg (raise MUTANTS_BUDGET)" >&2
        failed=1
        continue
    fi

    report="$OUT_ROOT/$stamp/$pkg"
    out="$report/mutants.out"
    # Each worker builds its own dependency graph in a scratch directory, so
    # keep that on the same filesystem as the report - /tmp is a small tmpfs on
    # many machines (5.9 GB here, against a 40 GB target/), and the copy fails
    # mid-run. Absolute, because $MUTANTS_OUT may already be.
    case "$report" in
        /*) scratch="$report/tmp" ;;
        *) scratch="$PWD/$report/tmp" ;;
    esac
    mkdir -p "$scratch"

    features=$(features_for "$pkg")
    feature_args=()
    if [ -n "$features" ]; then
        feature_args+=("--features=$features")
    fi

    echo "mutants: $pkg${features:+ (features: $features)} -> $out"
    # `--baseline=run` is the default and stays: a sweep whose unmutated suite
    # is red would report every mutant as "killed", which is the one way this
    # tool can lie.
    set +e
    TMPDIR="$scratch" timeout "$remaining" \
        "$mutants_bin" mutants -p "$pkg" "${feature_args[@]}" \
        --jobs "$jobs" --output "$report" \
        2>&1 | tee "$report/run.log"
    status=${PIPESTATUS[0]}
    set -e

    if [ ! -f "$out/outcomes.json" ] && grep -q 'Found 0 mutants' "$report/run.log"; then
        # No file to report on because there was nothing to mutate: every file
        # in the package matched an exclusion. That is legitimate for a package
        # asked for by name (`lca-testkit`), and a broken filter for a tier
        # package - which is the one case that fails here, because a tier
        # package that silently sweeps nothing is the quiet failure the
        # exclusions' rows exist to prevent.
        echo "mutants: $pkg has 0 mutants under the active filters"
        reports+=("$pkg: gen=0 (every file excluded)  $out")
        case " $TIER1 " in
            *" $pkg "*)
                echo "mutants: $pkg is a Tier 1 package and must produce mutants; check exclude_globs" >&2
                failed=1
                ;;
        esac
        continue
    fi
    if [ ! -f "$out/outcomes.json" ]; then
        echo "mutants: $pkg produced no report (exit $status); see $report/run.log" >&2
        if [ "$status" -eq 124 ]; then
            echo "mutants: it hit the remaining budget - raise MUTANTS_BUDGET or sweep fewer packages" >&2
        fi
        failed=1
        continue
    fi

    # `mutants.json` is the generated set itself; `outcomes.json` mixes the
    # baseline run in with the mutants, so it is not the count to print.
    gen=$(python3 -c 'import json,sys; print(len(json.load(open(sys.argv[1]))))' "$out/mutants.json" 2>/dev/null || echo "?")
    killed=$(count "$out/caught.txt")
    missed=$(count "$out/missed.txt")
    timed_out=$(count "$out/timeout.txt")
    unviable=$(count "$out/unviable.txt")
    reports+=("$pkg: gen=$gen killed=$killed survived=$missed timeout=$timed_out unviable=$unviable  $out")
    if [ "$missed" -gt 0 ]; then
        while IFS= read -r line; do survivors+=("$pkg  $line"); done <"$out/missed.txt"
    fi

    # `gen` is "?" only if the report JSON could not be read; keep the totals
    # arithmetic honest rather than failing the whole summary on it.
    gen_num=$(printf '%s' "$gen" | tr -cd '0-9')
    total_gen=$((total_gen + ${gen_num:-0}))
    total_killed=$((total_killed + killed))
    total_missed=$((total_missed + missed))
    total_timeout=$((total_timeout + timed_out))
    total_unviable=$((total_unviable + unviable))
done

elapsed=$(($(date +%s) - started))
cat <<SUMMARY

mutants: summary ($mode, ${elapsed}s wall, jobs=$jobs)
  mutants generated  $total_gen
  killed             $total_killed
  survived           $total_missed
  timeout            $total_timeout
  unviable           $total_unviable
per package:
SUMMARY
for line in "${reports[@]}"; do echo "  $line"; done

if [ ${#survivors[@]} -gt 0 ]; then
    echo "mutants: survived (the list to work through):"
    for line in "${survivors[@]}"; do echo "  $line"; done
fi

if [ "$failed" -ne 0 ]; then
    echo "mutants: the sweep did not complete; see the messages above" >&2
    exit 1
fi

if [ "$mode" = "check" ]; then
    if [ "$total_missed" -gt 0 ] || [ "$total_timeout" -gt 0 ]; then
        exit 1
    fi
fi
exit 0
