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
# Three modes, one run:
#
#   baseline  Record what survives. Survivors are the *output* - they are
#             a work list - so this mode exits 0 when the sweep completes,
#             whatever it found.
#   check     The sweep's own gate shape: exit non-zero if anything survived
#             or timed out. For a deliberate, whole-crate sweep (a phase's
#             work), not for a pull request.
#   gate      The pull-request gate (gh #416): mutate only the lines a diff
#             touches (`cargo-mutants --in-diff`), because a full Tier 1 sweep
#             is 84 minutes on four cores and a PR cannot pay that. Its
#             semantics are a *third* one, not `check` under another name:
#
#               a survivor   FAILS the job    - the suite is green and the
#                                               product is not guaranteed
#               a timeout    is reported      - the harness could not run the
#                                               mutant; a harness fact, not a
#                                               suite gap (14 of them are the
#                                               documented loop-index class)
#               unviable     is reported      - the mutation did not compile
#               no mutants   passes          - a diff that touches no mutated
#                                               line has nothing to say
#
#             `check` fails on a timeout because a deliberate sweep has no
#             excuse for one; the PR gate must not, or a haunted loop condition
#             would make every PR red and the gate would be ignored.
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

# The tier inventory, named by `../mutation-testing/lca-mutation.testing.md`
# and asserted, list by list, by `tests/regressions/416-*.rs`: the sweep's
# scope cannot drift from the document without a row going red.
#
#   Tier 1  security gates, redaction, configuration merging. A surviving
#           mutant here is a security incident and the suites are minutes, so
#           this is the set `baseline`/`check` default to and the set a PR
#           gate must be able to cover.
#   Tier 2  stateful domain crates: the session DAG, the wire accumulators,
#           the turn orchestration. Off-by-ones and deleted struct fields;
#           minutes to hours per crate, so a schedule, never a PR.
#   Tier 3  pure logic inside OS/TUI crates: the tool algorithms and the
#           extensions' bodies, then the TUI parser/state modules and the UI
#           state reducers.
#
# The extension crates are named by their package names (`hash-edit`, ...), not
# by path, because that is what `-p` takes and what the inventory names. One
# spelling is this tree's, not the document's: the inventory's `lca-wire-mcp` is
# `lca-mcp` here (gh #418 renamed the crate and its wire kit), and `-p` takes the
# package that exists.
readonly TIER1="lca-permissions lca-debug lca-config"
readonly TIER2="lca-session lca-wire-anthropic lca-wire-openai lca-mcp lca-provider lca-protocol lca-core"
readonly TIER3="lca-tools hash-edit compaction-default stream-guard rules-compat lca-tui lca-ui"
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
usage: scripts/mutants.sh [baseline|check|gate] [PACKAGE...] [--tier N] [--diff FILE]

Inject one defect per mutant and report which ones the suite does not catch.

  baseline            record the sweep (default); survivors are the output
  check               whole-crate sweep, exit non-zero if a mutant survived or
                      timed out
  gate                pull-request gate: mutate only the lines the diff
                      touches; a survivor fails, a timeout is reported

PACKAGE...            packages to mutate; default is the Tier 1 set, or - in
                      gate mode with no explicit selection - the packages the
                      diff's Rust sources belong to
  --tier N            add tier N's packages (1, 2, 3); repeatable
  --diff FILE         the diff `gate` restricts mutants to (required by gate)
  --tier-list N       print tier N\'s packages, one per line, and exit
  --shard K/N         mutate only shard K of N (a scheduled sweep is several jobs)
  --in-place          refused (gh #660): it mutates the real tree, so a cancelled
                      sweep can leave a sticky mutant behind; the default copy
                      mode is what makes an interrupted run harmless

environment:
  MUTANTS_JOBS        worker processes (default: half the CPUs, at least 1)
  MUTANTS_BUDGET      whole-run ceiling in seconds, shared across packages
                      (default 10800)
  MUTANTS_OUT         report root (default target/mutants)
  MUTANTS_BIN         the cargo-mutants executable, for a harness that stubs it

Each package is swept in its own invocation, with the features its tests need,
so the report is per package: $MUTANTS_OUT/<timestamp>/<package>/mutants.out/.
The summary names each report. Per-mutant diffs are in mutants.out/diff/, the
full record in mutants.out/outcomes.json, and the survivors one per line in
mutants.out/missed.txt.

In gate mode the last line is machine-readable so a workflow can quote it:

  MUTATION-GATE: PASS survivors=0 timeouts=2 unviable=0 packages=1 mutants=9 wall=83s
USAGE
}

mode="baseline"
packages=()
tiers=()
diff_file=""
tier_list=""
shard=""
while [ $# -gt 0 ]; do
    case "$1" in
        -h | --help)
            usage
            exit 0
            ;;
        baseline | check | gate)
            mode="$1"
            shift
            ;;
        --tier)
            tiers+=("${2:-}")
            shift 2 || true
            ;;
        --tier=*)
            tiers+=("${1#--tier=}")
            shift
            ;;
        --diff)
            diff_file="${2:-}"
            shift 2 || true
            ;;
        --diff=*)
            diff_file="${1#--diff=}"
            shift
            ;;
        --shard)
            shard="${2:-}"
            shift 2 || true
            ;;
        --shard=*)
            shard="${1#--shard=}"
            shift
            ;;
        --tier-list)
            tier_list="${2:-}"
            shift 2 || true
            ;;
        --tier-list=*)
            tier_list="${1#--tier-list=}"
            shift
            ;;
        --in-place | --in-place=*)
            # Gh #660: `--in-place` mutates the checkout this script was run
            # from, so an interrupted sweep can leave a sticky mutant in the
            # tree - a green suite over a body nobody wrote. The default copy
            # mode is what makes an interrupted run harmless, and a disposable
            # CI container is the only place the flag is defensible.
            echo "mutants: --in-place is refused (gh #660): it mutates the real tree, so a cancelled sweep can leave a sticky mutant behind. The default copy mode is what makes an interrupted run harmless; run cargo-mutants directly only in a disposable CI container." >&2
            exit 2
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

tier_packages() {
    case "$1" in
        1) echo "$TIER1" ;;
        2) echo "$TIER2" ;;
        3) echo "$TIER3" ;;
        *)
            echo "mutants: unknown tier $1 (1, 2 or 3)" >&2
            return 2
            ;;
    esac
}

# `K/N`, the tool's own spelling: a scheduled sweep of a 6,000-mutant crate is
# several jobs, and each one has to know which slice it owns. `K/N` is checked
# here because the tool's own message ("shard k must be less than n") arrives
# after a build; and `K/1` is dropped, because one shard *is* the whole crate and
# the tool refuses `1/1` outright - measured: the first manual CI run of a
# single-shard crate died on exactly that, with no report.
if [ -n "$shard" ]; then
    case "$shard" in
        */*) ;;
        *)
            echo "mutants: --shard takes K/N, got $shard" >&2
            exit 2
            ;;
    esac
    shard_k=${shard%%/*}
    shard_n=${shard##*/}
    case "$shard_k$shard_n" in
        *[!0-9]* | '')
            echo "mutants: --shard takes K/N as numbers, got $shard" >&2
            exit 2
            ;;
    esac
    if [ "$shard_k" -lt 1 ] || [ "$shard_n" -lt 1 ] || [ "$shard_k" -gt "$shard_n" ]; then
        echo "mutants: --shard needs 1 <= K <= N, got $shard" >&2
        exit 2
    fi
    if [ "$shard_n" -eq 1 ]; then
        shard=""
    fi
fi

# A workflow that wants one job per crate reads the list from here rather than
# copying it: the inventory has one home.
if [ -n "$tier_list" ]; then
    if ! list=$(tier_packages "$tier_list"); then
        exit 2
    fi
    # shellcheck disable=SC2086  # one package per line
    printf '%s\n' $list
    exit 0
fi

# bash 3.2 (macOS's /bin/bash) calls `"${arr[@]}"` on an *empty* array an
# unbound variable under `set -u`; bash 4.4+ does not. The macOS CI leg runs
# this script, so every array expansion below is written for the older shell:
# `${arr[@]+"${arr[@]}"}` is empty when the array is, and a count guard is used
# where a loop would otherwise iterate nothing.
if [ ${#tiers[@]} -gt 0 ]; then
for tier in "${tiers[@]}"; do
    if ! list=$(tier_packages "$tier"); then
        exit 2
    fi
    # shellcheck disable=SC2206  # a tier list is a space-separated constant
    packages+=($list)
done
fi

# In gate mode with no explicit selection, the diff decides the packages: a PR
# pays only for the crates whose sources it touches. Every other mode defaults
# to Tier 1, the set a deliberate sweep starts from.
if [ ${#packages[@]} -eq 0 ] && [ "$mode" != "gate" ]; then
    # shellcheck disable=SC2206
    packages=($TIER1)
fi
if [ "$mode" = "gate" ]; then
    if [ -z "$diff_file" ]; then
        echo "mutants: gate mode needs --diff FILE (the diff to restrict mutants to)" >&2
        exit 2
    fi
    if [ ! -f "$diff_file" ]; then
        echo "mutants: no diff file at $diff_file" >&2
        exit 2
    fi
fi

# The packages a diff's Rust sources belong to, from its `+++ b/<path>` lines:
# `crates/<pkg>/src/...` and `extensions/<pkg>/src/...`. A path with a tab is
# git's way of spelling one with a space; `/dev/null` is a deletion and names
# no package. Anything outside a crate's `src/` (tests, docs, the config) is
# deliberately not a package: the mutation of a test file is not a product
# defect, and `--in-diff` would find no mutants there anyway.
packages_from_diff() {
    sed -nE 's/^\+\+\+ (b\/)?//p' "$1" \
        | sed -E 's/\t.*$//' \
        | sed -nE 's#^(crates|extensions)/([^/]+)/(src|.*/src)/.*$#\2#p' \
        | sort -u
}

if [ "$mode" = "gate" ] && [ ${#packages[@]} -eq 0 ]; then
    derived=$(packages_from_diff "$diff_file")
    if [ -n "$derived" ]; then
        # shellcheck disable=SC2206  # a package list is one name per line
        packages=($derived)
    fi
    # A diff can name a directory that holds no workspace member (a fixture
    # crate, a renamed directory); `-p` would reject it and the gate would
    # report an error for a normal PR.
    kept=()
    for pkg in ${packages[@]+"${packages[@]}"}; do
        if [ -f "crates/$pkg/Cargo.toml" ] || [ -f "extensions/$pkg/Cargo.toml" ]; then
            kept+=("$pkg")
        fi
    done
    packages=()
    if [ ${#kept[@]} -gt 0 ]; then
        packages=("${kept[@]}")
    fi
    if [ ${#packages[@]} -eq 0 ]; then
        echo "mutants: the diff touches no workspace crate's src/; nothing to mutate"
        echo "MUTATION-GATE: PASS survivors=0 timeouts=0 unviable=0 packages=0 mutants=0 wall=0s"
        exit 0
    fi
fi

# `cargo install` puts the binary in $CARGO_HOME/bin (usually ~/.cargo/bin),
# which is not always on PATH - the same trap `scripts/wasm-check.sh` names.
# The budget's clock. `timeout(1)` is GNU coreutils: a stock macOS has neither
# it nor `gtimeout` unless coreutils is installed, and macOS is one of this
# project's own platforms (`tests/regressions/416-*.rs` runs this script there,
# and a contributor will). Measured: the macOS CI leg printed
# `mutants.sh: line 434: timeout: command not found` and every package reported
# no run at all. So: whichever GNU tool exists, else a bash watchdog that is
# given its own process group (`set -m`) so a hung worker tree can be reaped as
# one unit - `kill` on the child alone leaves cargo-mutants' workers behind.
budgeted() {
    local budget="$1"
    shift
    if command -v timeout >/dev/null 2>&1; then
        timeout "$budget" "$@"
        return $?
    fi
    if command -v gtimeout >/dev/null 2>&1; then
        gtimeout "$budget" "$@"
        return $?
    fi
    # Job control on for both children: each becomes its own process group, so
    # the watchdog can end a hung worker *tree* with one signal, and the run's
    # own completion can end the watchdog - including its `sleep`, which
    # otherwise stays alive holding the caller's pipe open (that is what a row
    # driving this script through a captured pipe measures: it hangs).
    set -m
    "$@" &
    local child=$!
    (
        sleep "$budget"
        kill -TERM -- "-$child" 2>/dev/null || kill -TERM "$child" 2>/dev/null
        sleep 15
        kill -KILL -- "-$child" 2>/dev/null || kill -KILL "$child" 2>/dev/null
    ) >/dev/null 2>&1 &
    local watchdog=$!
    set +m
    local status=0
    wait "$child" || status=$?
    kill -TERM -- "-$watchdog" 2>/dev/null || kill -TERM "$watchdog" 2>/dev/null
    wait "$watchdog" 2>/dev/null
    # A run the watchdog had to end is a timeout, the same reading `timeout`'s
    # own 124 has: the mutant could not be run, which is neither a kill nor a
    # survivor.
    if [ "$status" -ge 128 ]; then
        return 124
    fi
    return "$status"
}

# `MUTANTS_BIN` is the row seam: the classification below (a survivor fails,
# a timeout does not) is the one thing in this script that can be wrong in the
# direction of a gate that never fires, so `tests/regressions/416-*.rs` drives
# it with a stub that writes the report files. Nothing else sets it.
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
    if [ "$remaining" -le 0 ]; then
        echo "mutants: budget exhausted; skipping $pkg (raise MUTANTS_BUDGET)" >&2
        failed=1
        continue
    fi
    # A *short* remaining budget is not skipped: the budget is a ceiling, so a
    # sweep started with three seconds left is ended at three seconds and says
    # so ("it hit the remaining budget"), which is a better report than a skip
    # and is what lets a row prove the watchdog in three seconds instead of a
    # minute. (The old floor of 60 s existed to avoid starting a package that
    # certainly could not finish; with per-shard jobs that is no longer the
    # trade the budget is making.)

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
    # The gate's only difference in the invocation: the tool generates mutants
    # for the whole package and keeps those whose span the diff touched. The
    # baseline stays a real run (`--baseline=run`, the tool's default) even
    # though a gate is exactly the "the suite is already green" case the
    # recommended recipe skips: `--baseline=skip` replaces the measured test
    # timeout with a 300 s fallback, and 14 of this tree's mutants are hangs,
    # so skipping it would buy one build per package and pay five minutes per
    # hang. Measured: the baseline costs ~45 s per touched package.
    extra_args=()
    if [ "$mode" = "gate" ]; then
        extra_args+=("--in-diff" "$diff_file")
    fi
    if [ -n "$shard" ]; then
        extra_args+=("--shard" "$shard")
    fi

    echo "mutants: $pkg${features:+ (features: $features)} -> $out"
    # `--baseline=run` is the default and stays: a sweep whose unmutated suite
    # is red would report every mutant as "killed", which is the one way this
    # tool can lie.
    set +e
    TMPDIR="$scratch" budgeted "$remaining" \
        "$mutants_bin" mutants -p "$pkg" \
        ${feature_args[@]+"${feature_args[@]}"} ${extra_args[@]+"${extra_args[@]}"} \
        --jobs "$jobs" --output "$report" \
        2>&1 | tee "$report/run.log"
    status=${PIPESTATUS[0]}
    set -e

    # cargo-mutants' exit codes (27.1.0, `exit_code.rs`): 0 nothing escaped, 2 a
    # survivor, 3 a timeout, 4 the *unmutated* suite failed, 5 the diff does not
    # match this tree, 6 the diff could not be parsed. Only 0/2/3 carry a report
    # this script can classify; 4/5/6 mean the run said nothing about the
    # mutants, and its report reads exactly like a clean one. Measured the hard
    # way: the first CI run of the gate had no `nextest` installed, the baseline
    # failed (exit 4), `missed.txt` was empty, and the gate reported PASS.
    if [ "$mode" = "gate" ]; then
        case "$status" in
            0 | 2 | 3) ;;
            4)
                echo "mutants: $pkg: the unmutated suite failed (exit 4) - a red suite or a missing test runner proves nothing about the mutants" >&2
                failed=1
                ;;
            5)
                echo "mutants: $pkg: the diff does not match this tree (exit 5) - the gate must diff the base against the tree it reads" >&2
                failed=1
                ;;
            6)
                echo "mutants: $pkg: the diff could not be parsed (exit 6)" >&2
                failed=1
                ;;
        esac
    fi

    if [ ! -f "$out/outcomes.json" ] &&
        grep -qE 'Found 0 mutants|Diff file is empty|Diff changes no Rust source files|No mutants to filter' "$report/run.log"; then
        # No file to report on because there was nothing to mutate: every file
        # in the package matched an exclusion. That is legitimate for a package
        # asked for by name (`lca-testkit`), and a broken filter for a tier
        # package - which is the one case that fails here, because a tier
        # package that silently sweeps nothing is the quiet failure the
        # exclusions' rows exist to prevent.
        echo "mutants: $pkg has 0 mutants under the active filters"
        reports+=("$pkg: gen=0 (no mutants under the active filters or the diff)  $out")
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
for line in ${reports[@]+"${reports[@]}"}; do echo "  $line"; done

if [ ${#survivors[@]} -gt 0 ]; then
    echo "mutants: survived (the list to work through):"
    for line in "${survivors[@]}"; do echo "  $line"; done
fi

if [ "$mode" = "gate" ]; then
    # The machine-readable verdict the workflow quotes. A sweep that did not
    # complete is an ERROR rather than a PASS: an unreliable gate that reads
    # green is worse than a red one.
    verdict=PASS
    if [ "$failed" -ne 0 ]; then
        verdict=ERROR
    elif [ "$total_missed" -gt 0 ]; then
        verdict=FAIL
    fi
    printf 'MUTATION-GATE: %s survivors=%d timeouts=%d unviable=%d packages=%d mutants=%d wall=%ss\n' \
        "$verdict" "$total_missed" "$total_timeout" "$total_unviable" \
        "${#packages[@]}" "$total_gen" "$elapsed"
    if [ "$verdict" != "PASS" ]; then
        exit 1
    fi
    exit 0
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
