# Release and versioning policy

Version 0.1, 2026-09-20.

This covers how LCA is versioned, branched, built, signed, and published. It is separate from the ABI versioning policy, which governs the extension interface and has a different support window and a different audience.

## Three version numbers

Three things version independently, and conflating them causes confusion that is expensive to undo later.

The agent version is what `lca --version` reports first and what a user names in a bug report. It covers the binary and everything in it.

The ABI version governs the extension interface. It moves slowly. It froze at 1.0 in Phase 8, that freeze was reopened by the ADR-0028 development window, and it freezes for good at product 1.0. **The label does not track the product minor** (the 2026-10-05 owner annotation in the versioning policy superseded that): it moves only for a real interface change, and a *released* line is frozen, so the next interface change opens the next line instead of riding a patch. That is why `lca 0.6.x` shipped `abi 0.7` and `lca 0.7.x` ships `abi 0.7`: the questionnaire opened the 0.7 line (`docs/abi-versioning.md`, 2026-11-23 annotation), the numbers join at 1.0, and they stay joint for majors afterward. See the ABI versioning policy.

Crate versions govern the workspace crates. Only `lca-ext-abi` is published to a registry, so only it needs a version an outsider reads. The others carry the workspace version and move together.

`lca --version` prints all three plus the build target, because a load failure needs all four to diagnose.

## Agent versioning

Semantic versioning, applied to what a user can observe.

A major change breaks the command line, the configuration format, the session format in a way that needs migration, or the supported ABI window in a way that disables working extensions.

A minor change adds a command, a configuration option, a built-in tool, or a capability, and keeps everything existing working.

A patch change fixes defects and changes nothing observable except the defect.

Two surfaces get explicit compatibility promises, because scripts depend on them. The headless output format with `--json` is stable within a major version: fields may be added, never removed or retyped. Exit codes are stable within a major version.

The terminal interface is not a compatibility surface. Layout, colors, and keybindings change in minor releases.

## Pre-1.0

Before 1.0, minor versions may break things. This is the normal semver convention and it is the honest description of a project in Phase 1 through Phase 6.

The changelog says plainly which minor releases break what. A user pinning a version is a supported choice.

1.0 ships at the end of Phase 8, at the same time the ABI freezes. Neither happens without the other, because an unfrozen ABI under a 1.0 binary is a promise the project cannot keep.

*Amended 2026-09-25 (ADR-0028):* the joint-ship rule stands, but "the ABI freezes" now means the ADR-0028 re-freeze — the freeze-for-good on the owner's judgment that the interface is mature. Phase 8's initial freeze was reopened for a development window while the product is still in active development, so product 1.0 waits for the re-freeze. Neither ships without the other.

## Branching

`main` is always releasable. Every merge to `main` passes the full pipeline on all three operating systems.

Work happens on short-lived branches off `main` and merges back through a pull request. Long-lived feature branches are avoided, because the workspace has twenty-three crates under `crates/` plus the `extensions/` provider tree, and a long branch turns into a rebase problem.

Release branches are cut only for a patch release against an older minor version, which happens for a security fix. Otherwise a release is a tag on `main`.

## Release cadence

There is no calendar cadence during Phase 0 through Phase 6. A release happens when a phase exit test passes.

After 1.0, minor releases are cut when there is something worth shipping, and patch releases are cut as needed. A security fix ships as soon as it is ready and does not wait for anything else.

## Two release lines

**Stable** is every rule in this document: a tag on `main`, a changelog entry, six assets, checksums, attestations. **Unstable** (ADR-0043) is one rolling pre-release for every commit that passed the pipeline: a GitHub release tagged `unstable`, marked `prerelease`, whose assets are replaced after each green commit and whose binaries report `X.Y.Z.b<sha7>` as their first `--version` line. It guarantees three things: it was built from a green `main` commit, its checksums come from the same directory as its binaries, and it is provenance-attested exactly as a stable artifact is. It guarantees nothing else — it may break, it gets no changelog entry (the history is git and the CI run artifacts, kept per build for 90 days), and the next green commit replaces it. Its notes name the commit; runs are queued and never cancelled, so a failed commit cannot stop the release of the good one before it (gh #748). A leg that never got a runner is tried again, up to three times (gh #640).

Annotation, 2026-10-02 (ADR-0043), on the tag rule above: `unstable` is the exception. It is a channel pointer, not a release announcement. The tag is created once and never moved; what rolls is the release it heads — its assets are replaced — so the tag's target SHA is explicitly *not* the provenance of the binaries currently behind it, which is what the attestation and the baked version are for. `releases/latest` never resolves to it, because it is marked `prerelease` and `--latest=false`, which is exactly what keeps the stable installers' redirect path true. Every other tag stays as immutable as it was.

Annotation, 2026-10-13 (gh #257), on extension tags: stable extension releases publish `:latest` alongside `abi-*` and the version tag, so default-tag OCI pulls resolve. The unstable extension channel prunes superseded `:unstable` carriers, stale `:b<sha7>` pins, and untagged orphans down to the live carrier plus one spare after each green commit — and its tag-name guard shields every semver, `abi-*`, and `latest` tag from deletion, unconditionally. Full rule in ADR-0043's second addendum.

Annotation, 2026-12-28 (gh #749), on extension versions: a version tag is written once. `scripts/publish-oci.sh` skips it when the content is the same and refuses when it is not, and CI fails when an extension changed since the last release without a new version. Until v0.7.0 version tags were overwritten at every release; those that exist hold the content of v0.7.0 (`antigravity:1.0.0`: v0.6.0).

## Tag checklist

**How to release `vX.Y.Z`** (gh #747). The workflow creates the release. Never create it by hand: that would make it the latest before its files exist.

1. On `main`: set `version` under `[workspace.package]` in `Cargo.toml`, run `cargo check` so that `Cargo.lock` follows, rename `[Unreleased]` in `CHANGELOG.md` to `[X.Y.Z] - <date>`, and write the text of the release page in `docs/releases/vX.Y.Z.md`. Push and wait until `ci` is green.
2. Rehearse: `gh workflow run publish.yml --ref main -f dry-run=true` and `gh workflow run publish-extensions.yml --ref main -f release-tag=main -f dry-run=true`. They build and rebuild all six binaries and the extension images, and publish nothing. The first takes about 45 minutes and has to be green.
3. Take the binaries from the rehearsal (`gh run download <run id> -p 'binaries-*'`) and do the manual release gate below with them.
4. `bash scripts/release-check.sh plan vX.Y.Z` has to pass.
5. `git tag -a vX.Y.Z -m "lca X.Y.Z"`, then `git push origin vX.Y.Z`. That starts `publish.yml`.
6. If the ABI line moved, or an extension that `publish-extensions.yml` lists has a new version: `gh workflow run publish-extensions.yml -f release-tag=vX.Y.Z`.
7. When `publish.yml` is green, the release is public, complete and the latest. Check with `lca update` on one machine.

**If a job fails, nothing is public** and the previous release stays the latest. For a network or runner problem: `gh run rerun <run id> --failed`. For a fault in the code: fix it on `main` and start again with the next patch version. The unused tag stays where it is and gets no release.

A pull request that changes `publish.yml` is merged after a dry run on its branch.

Compare the table in `extensions/anthropic/src/models.rs` with Anthropic's
model deprecations page.

**The images come before the release.** Each binary reads its list of
extensions from `extensions/catalog-next.toml` at its own tag. After pushing the
tag, start `gh workflow run publish-extensions.yml -f release-tag=vX.Y.Z` when
the ABI line moved, or when an extension in its list is new or has a new
version. `publish.yml` checks every row without signing in before the release
becomes public. If that step fails, repair what it names and run
`gh run rerun <run id> --failed`.

If the images moved on an ABI line that `extensions/catalog.toml` still serves,
copy their new versions into that file and push it right away. Installed
releases read it from `main` and refuse an image whose version differs from the
row (gh #749).

**The list of v0.7.0** is `extensions/catalog.toml` on `main`. It changes only
after its images have changed; `catalog.yml` checks it every day.

**A package that is not public.** When `catalog-check.py` prints "is missing or
private" for an extension that was just pushed, the maintainer does this once,
in the browser:

1. Open the address from the message. By hand: profile, Packages, `lca/<name>`,
   Package settings.
2. Under "Danger Zone" click "Change visibility" and select "Public".
3. Type the package name and confirm. A public package cannot be made private
   again.
4. Run the failed job again.

If the page does not exist, the package was never pushed: look for the name in
`EXTENSIONS` and for an error in the publish step.

**A publish run is always on its tag** (gh #746). To repeat a failed one, use
"Re-run failed jobs", or `gh workflow run publish.yml --ref vX.Y.Z`. A run on a
branch is refused, because the attestation records the commit of the run. A
release that already has `artifacts.sha256` is refused too; `-f replace=true`
overrides that, leaves the registry alone, and adds a line to the release notes.
A failed build is never repaired by moving the tag: fix it on `main` and release
the next patch version. `v0.2.0`, `v0.3.0` and `v0.4.0` were moved, and their
notes say so. A tag ruleset now blocks it.

## Artifact matrix

Every release builds six native targets. The seventh row is in development with NFR-11 (gh #681): until the web target ships, a release publishes no npm package.

| Target | Notes |
|---|---|
| `x86_64-unknown-linux-musl` | Fully static |
| `aarch64-unknown-linux-musl` | Fully static |
| `x86_64-apple-darwin` | Unsigned; provenance-attested |
| `aarch64-apple-darwin` | Unsigned; provenance-attested |
| `x86_64-pc-windows-msvc` | Unsigned; provenance-attested |
| `aarch64-pc-windows-msvc` | Unsigned; provenance-attested |
| `wasm32-wasip2` | In development with NFR-11 (gh #681): no npm package exists until the web target ships |

Linux and Windows targets cross-compile from Linux runners, using `cargo-zigbuild` and `cargo-xwin`. macOS targets build natively on macOS runners, because Apple's toolchain wants a real macOS host. Nothing is code-signed or notarized in 0.1: trust rests on reproducibility plus the provenance attestation below.

The runner images are **pinned by name, never `-latest`**, and the pins are dependencies that retire: `ubuntu-latest` rolled from 24.04 to 26.04 and took the LLVM step with it (gh #580), and `macos-14` was retired outright on 2026-11-02 (gh #583). A job naming a retired label is **cancelled in about a second with no runner assigned**, and because it is cancelled rather than failed the run's own conclusion reads `cancelled` — so a release lane can stop building without anything turning red. The pins today: `ubuntu-26.04` (linux and windows legs) and `macos-15` (both darwin legs, whose universal SDK builds both apple targets on one runner). Five occurrences carry the macOS pin — `ci.yml`'s release-targets job, `publish.yml` twice, `unstable.yml` twice — and they move together or not at all, because a CI-only bump leaves the release lanes cancelled and ships a release with no darwin artifact while CI looks healthy.

Each artifact ships with a SHA-256 checksum. The checksum file for the whole release is published alongside the artifacts.

## Reproducibility

A tagged commit produces byte-identical binaries for a given target. This is a requirement. `publish.yml` builds every target a second time, in another folder with another cargo home, and refuses to publish a file that differs. Anyone can repeat it: `git checkout vX.Y.Z && bash scripts/release-build.sh <target> out`, with the tool versions named in `publish.yml`, then compare with `artifacts.sha256`.

What this needs: a pinned Rust toolchain in `rust-toolchain.toml`, a committed `Cargo.lock`, no build-time timestamps, no embedded absolute paths, and a pinned Wasmtime version.

Reproducibility is what lets someone verify that a published binary matches the source. Signing proves who built it, and where no code signature exists, the provenance attestation carries that proof instead.

## Supply chain

`cargo-deny` runs on every merge and on a weekly schedule. It checks licenses against an allow list and dependencies against the advisory database.

Every artifact on a release also carries a GitHub artifact attestation (in-toto provenance, produced by the pipeline's `Sign the artifacts (provenance attestation)` step and verifiable through the repository's attestations endpoint). That attestation proves who built an artifact; reproducibility proves what they built.

A new dependency needs a written justification in the pull request: what it does, why writing it is worse, and what it pulls in transitively. The reviewer checks the size delta against the binary size budget.

The dependency count is a tracked number. A release that adds five dependencies without adding a feature is a signal worth discussing.

Dependency updates land in their own pull requests, not bundled with feature work, so a regression can be bisected to a single change.

Actions from outside GitHub are pinned to a full commit id with the version in a comment. Dependabot proposes updates weekly. A test fails when a pin is missing.

## Gate list

Eleven gates run on the pipeline; a change that turns any of them red does not land. Gate 10 joined with the installers (ADR-0040) and is registered here as well as in `docs/testing-plan.md` section 15 and the README, so this table is the canonical list.

| # | Gate | What runs | Where |
|---|---|---|---|
| 1 | Format and lint | `cargo fmt --check`, `cargo clippy --workspace --all-targets --all-features -- -D warnings`, `cargo doc` with `-D warnings` | `ci.yml` (fmt in ubuntu gates; clippy/doc in the windows job and the core group per OS) |
| 2 | Test suite | `cargo nextest run --workspace` on Linux, macOS, and Windows, including the real-terminal suites and the regression tests | `ci.yml` test jobs |
| 3 | NFR timing | The three timing tests in `crates/lca-ext-host/tests/nfr.rs` (NFR-4, NFR-5, NFR-29), on a release build with the machine to itself. The build has its own step and limit | `ci.yml` ubuntu gates |
| 4 | Dependency audit and license check | `cargo-deny` against `deny.toml`, on every merge and on the weekly schedule | `ci.yml` ubuntu gates; `deny.yml` schedule |
| 5 | Requirements traceability | `scripts/traceability.sh`: every FR/NFR carries at least one verifying test (NFR-30) | `ci.yml` ubuntu gates |
| 6 | Fuzz targets build | `scripts/fuzz-check.sh`: every fuzz target still compiles (testing plan section 13) | `ci.yml` |
| 7 | Extension components build | `scripts/wasm-check.sh`: every extension compiles for `wasm32-wasip2` | `ci.yml` |
| 8 | Release targets build | `scripts/release-targets-check.sh`: all six release targets compile with the publish toolchain | `ci.yml` |
| 9 | Size and startup | `scripts/perf-gate.sh` against the ratcheted thresholds, plus the cache-hit-ratio benchmark (NFR-7, NFR-31) | `ci.yml` |
| 10 | Installers | `scripts/install-check.sh`: `tests/install/test_install_sh.sh` plus `shellcheck --shell=sh install.sh`; the PowerShell suite runs in the same `install` job on Windows | `ci.yml` |
| 11 | File-size ceiling | `scripts/ceiling-check.sh`: every tracked `*.rs` file stays at or under the workspace's 1,200-line ceiling; the offenders are printed | `ci.yml` ubuntu gates |

The manual release gate (below) is separate: it is a human on a real terminal before a tag, not a pipeline step, and no count of the eleven includes it.

## Size and startup gates

The pipeline measures binary size and cold start on every merge to `main`. A threshold breach fails the build.

The thresholds start at the values in the requirements and are ratcheted down when a release comes in well under, so the budget does not drift upward over time.

A pull request that needs a threshold raised states why in its description and needs explicit approval. This is the main defense against the core growing past the point of the project.

**Measured 2026-12-05 (gh #642): the threshold did not move, the binary did.** Twelve
RUSTSEC advisories against the `wasmtime` 49 line were published on 2026-12-04, with no fix in
that line - the patched releases are 48.0.11, 50.0.4 and 51.0.1 - so the sandbox runtime had
to move to **50.0.4**. That bump alone compiled clean and passed every ext-host row, and put
the release binary at **26,300,392 bytes, 85,992 over NFR-1's 26,214,400**. Rather than raise
the number, the overage was paid for from a surface nothing used: **HTTP/2 is off** in the
hyper client stack (`h2` was 533 KiB of code plus hyper's h2 paths), because every endpoint
LCA reaches negotiates HTTP/1.1 and the inbound `serve-http` capability is its own
`TcpListener`. After the change, on the same box and profile:

| measurement | before (wasmtime 50.0.4) | after (50.0.4 + no h2) | limit |
|---|---|---|---|
| release binary | 26,300,392 B | **25,322,136 B** | 26,214,400 B |
| cold start (`--version` proxy) | 5.5 ms | 5.5 ms | 150 ms |
| interpreter-only host | 8,227,744 B | 8,227,744 B | 12,582,912 B |
| idle resident memory | 17.6 MB | 17.6 MB | 80 MB |

NFR-4 (extension instantiation) and NFR-5 (hook overhead) are unchanged: the rows that
enforce them (`crates/lca-ext-host/tests/nfr.rs`) pass on the bumped runtime. The gate keeps
its number; the margin under it is now 892,264 bytes.

## Manual release gate

Before a release tag, a human runs the release candidate's TUI for a couple of minutes on a real terminal and checks the transcript, a resize, and each modal (`/login`, the permission prompt, the model picker). Snapshot tests cover rendering logic; they do not catch a terminal-version or platform-specific break, which is what this gate is for.

## Changelog

`CHANGELOG.md` at the repository root, written for users. Grouped as added, changed, fixed, and security. Each entry says what changed from the user's point of view, not which function was edited.

Breaking changes get their own section at the top of a release entry with a migration note.

The ABI changelog is separate, lives at `wit/CHANGELOG.md`, and is written for extension authors.

## Security advisories

A security fix ships as a patch release on the current minor version, and on the previous minor version if that version is still within the support window.

The advisory is published with the release. It names the affected versions, the impact, and the fix version. It does not include a working exploit.

A reporter gets acknowledgment within a few days and a coordinated disclosure date. The security contact and the reporting process live in `SECURITY.md`.

A vulnerability in the capability enforcement path or the WASM host is treated at the highest urgency, because those are the boundaries the whole design rests on.

## Deprecation

A command line flag, a configuration option, or a built-in tool that will be removed is marked deprecated in the release that decides it, not the release that removes it.

A deprecated item keeps working for the rest of the major version and warns when used. The warning names the replacement.

Removal happens only at a major boundary.

## Yanking

A published release that is actively harmful, meaning it corrupts sessions, leaks credentials, or bricks an install, is pulled from the distribution channels and replaced. The advisory explains what happened.

A release that is merely broken is fixed forward with a patch release. Yanking is for harm, not for defects.

## Installation channels

The primary channel is a shell installer at the repository root, `install.sh`, fetched from `raw.githubusercontent.com` and piped into `sh`: it resolves the right artifact for the platform, verifies the checksum, places the binary, and puts it on PATH. Running the same one-liner again is the update path, and `--uninstall` reverses it. `install.ps1` covers Windows with the same semantics, because a bash installer is not a Windows installation story. The full specification, the flags, and the manual alternative are `docs/installation.md`; the decision is ADR-0040; the scripts are gated by gate 10 in the table above. Both release lines install through those same scripts: no flag resolves the stable line exactly as before, `--unstable`/`-Unstable` resolves the rolling line's `download/unstable` directory with the same mandatory verification, and the flag is latest-only, so it is a usage error next to `--version` (FR-INSTALL-10, ADR-0043).

Package manager distribution follows once the release process is stable. Packaging is not a Phase 8 deliverable, and shipping to a package manager before the release process settles creates a support burden with stale versions.

The web build publishes as an npm package containing the transpiled module and its type definitions.

## Update checks

The agent checks for a newer version at most once per day, in the background, and never blocks startup on it. It reports a newer version in the status line and does not install anything.

The check is on by default in interactive mode and is the only outbound request the agent makes without the user asking for one (FR-CFG-6). It can be disabled with a configuration option, and it is disabled by default in headless mode, because a CI run should make no network request the user did not ask for. An unstable build is compared with the unstable release (gh #765).
