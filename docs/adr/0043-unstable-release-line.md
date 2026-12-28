# ADR-0043: The unstable release line

Status: accepted.

Date: 2026-10-02.

## Context

The project ships one line today: a tagged release, six binaries, a
checksum file, a provenance attestation, and an installer whose whole
version story is "the latest release, or the one you pinned". That line
is deliberate and stays untouched. What it cannot answer is the question
the owner actually asked every day of development: *can I install the
build from this commit, right now, through the same one-liner, without a
human cutting a release?*

The options were per-commit releases, a nightly schedule, resolving
"latest unstable" through the GitHub API at install time, and a rolling
pre-release. Each was weighed against two rules the installer cycle
already set: the installers parse zero JSON (a redirect GitHub already
serves is the whole resolution mechanism), and a release is a deliberate
act with a changelog entry, an approval, and a reproducibility receipt.

## Decision

**One rolling pre-release, replaced per green commit.** A GitHub release
tagged `unstable`, marked `prerelease`. The `unstable` workflow runs
after the `ci` workflow completes successfully on `main` (`workflow_run`,
so the test pipeline's own signal gates publication and no test is run a
second time), builds the same six targets `publish.yml` builds with the
same toolchain pins, produces `artifacts.sha256` the same way, attests
provenance with the same action, and replaces the release's assets with
`gh release upload --clobber` (creating the release once, idempotently,
with `--prerelease --latest=false`).

**The `unstable` tag is the documented exception to "a tag identifies the
exact release".** It names a *channel*, not an announcement: the tag is
created once and never moved, but what rolls is the release it heads —
its assets are replaced after every green commit, so the tag's target
SHA is explicitly *not* the provenance of the binaries currently behind
it. Provenance for those binaries is the attestation plus the version
they carry. `releases/latest` never resolves to it (`prerelease`, and
`--latest=false`), which is what keeps the stable installers' redirect
path true. `docs/release-policy.md` carries this as a dated annotation on
its tag rule rather than a rewrite of the rule.

**Version baking: `X.Y.Z.b<sha7>`.** `crates/lca-cli/build.rs` emits
`PRODUCT_VERSION` from `LCA_BUILD_VERSION` when it is set and from
`CARGO_PKG_VERSION` otherwise; `lca --version`'s first line is that
product version, and the other three lines (`abi`, `crate`, `target`)
keep their shapes — an unstable build still says `crate 0.5.2`, because
the crate version is a different number that means a different thing. The
workflow sets `LCA_BUILD_VERSION=<workspace version>.b<first seven sha
digits>`, so a stable build is byte-identical to what it was before this
ADR and every existing version assertion still passes. The installed
`lca <old> -> <new>` report carries whichever strings the two binaries
printed, hash forms included.

**What unstable guarantees, and what it does not.** Built from a commit
that passed the full pipeline on all three platforms; checksummed from
the same directory as the binary; provenance-attested exactly as a stable
artifact is. It may break — that is the point of the line. It gets no
changelog entry (the history lives in git and in the CI run artifacts,
90-day retention, per build) and no support promise beyond "reinstall
without the flag".

## Alternatives considered

**A pre-release per commit.** Rejected: ~120 MB of assets per commit
forever (six binaries plus checksums), a release page that becomes a
scrollbar, and installers that would have to query the API for "the
newest pre-release" — JSON parsing in the install path, which is the
rule the installer cycle already wrote down as forbidden.

**A nightly schedule.** Rejected: an installer line that is up to a day
behind `main` is a lie with a timestamp, and the schedule would need its
own failure story when a night's build is red.

**Resolving "latest unstable" through the API at install time.** Rejected
for the same reason as per-commit releases: the redirect-only resolution
is what keeps `install.sh` a script a user can read in one sitting.

**Moving the `unstable` tag itself to each new commit.** Rejected: it
would make the tag mean "whatever was last green" in the git graph while
the assets behind it are *also* replaced, two moving parts where one
suffices, and it would break anyone who pinned a SHA by that tag. The tag
stays put; the release's assets are the channel.

## Consequences

- The rolling release's asset names are the stable asset names, so both
  installers share every line of code outside the one URL branch.
- The tag's target SHA lags the assets; the baked `X.Y.Z.b<sha7>` and the
  attestation are the provenance readers should use, and the release
  notes say so.
- Gate 10 (both installer suites) now covers the `--unstable`/
  `-Unstable` path through `FR-INSTALL-10`, including the usage error
  for `--unstable` with `--version`.
- Build history for the line is CI run artifacts (90-day retention) plus
  git; there is deliberately no release-per-commit record.

## Addendum 2026-10-13 (gh #251): the unstable extension channel

The rolling line above covers the native binary only; extensions
shipped separately on manual dispatches, so an unstable-binary user
could not install the matching extension build. The `unstable`
workflow now carries a parallel `extensions` job on every green
main commit: it builds the curated first-party set (the same eight
`publish-extensions.yml` ships — bundled providers and the skills
zip already ride the binary line) for `wasm32-wasip2` and publishes
each to ghcr.io under two tags.

- `:unstable` is the rolling channel tag, clobbered in place — the
same channel-pointer semantics as the binary line: the tag names
the channel, never a pin.
- `:b<sha7>` is the immutable commit pin, for reproducible bug
reports and bisecting.
- The published manifest's `version` is stamped
`<base>-unstable.b<sha7>` at publish time (a staged copy, never a
rewritten repo file), so `lca ext list` and `lca ext info` display
exact commit provenance.

The job runs parallel to the binary matrix with no `needs` edge,
so it cannot delay binary publishing; stable tags are untouched
(the manual release flow still owns `abi-*` and version tags).

## Addendum 2026-10-13 (gh #257): unstable prune and stable `:latest`

A rolling channel leaves a superseded manifest per commit behind,
so the `extensions` job ends with a prune step
(`scripts/prune-unstable-ghcr.sh`, `--execute --keep 2`): the live
`:unstable` carrier plus one rollback spare stay, older
`:unstable` carriers, stale `:b<sha7>` pins, and untagged orphans
go. The unit of safety is the tag-name guard, checked first and
unconditionally — a version carrying any semver (`X.Y.Z...`),
`abi-*`, or `latest` tag is never a deletion candidate, whatever
else it carries. The script defaults to `--dry-run`, and
`--execute` refuses unless `GITHUB_ACTIONS=true`, so a dev
machine can list but never prune; its `selftest` (fake version
lists in, only eligible ids out) runs as a CI gate. Prune
failures warn, never fail the publish.

Stable releases publish the canonical `:latest` tag alongside
`abi-*` and the version tag (both `publish.yml` and
`publish-extensions.yml`), so plain OCI clients resolving the
default tag stop 404ing. `:latest` is itself a protected tag
under the prune guard, and the unstable job never pushes it.

## Addendum 2026-10-14 (gh #258): debug-trace in unstable binaries

The full-stack observability crate (`crates/lca-debug`, gh #258) is
compiled into the rolling unstable release binaries via
`--features debug-trace`. This enables `--debug`, `--debug-wire`,
and `LCA_LOG` domain tracing at runtime on the unstable line,
allowing developers and testers to inspect wire traffic and WASM
boundaries without building from source. Stable releases continue
to omit the feature, preserving the 25.0 MB size ceiling (NFR-1)
and zero runtime overhead.


## Addendum 2026-11-24 (gh #615): the client side of the extension channel

The 2026-10-13 addendum made the unstable line publish extensions. It did not make
an unstable *binary* install from it: a bare name always expanded to `abi-<line>`,
the tag only the release line carries, so `lca ext install antigravity` on an
unstable build asked for a tag that channel never publishes and failed - and the
0.7 line move turned that into a visible wall, because no `abi-0.7` tag exists
until the release in gh #615's sibling runs.

The rule now: **a bare first-party name resolves to the tag the running binary's
own channel publishes** - `:unstable` on the unstable line, `abi-<line>` on a
release - and an explicit `:<tag>` is always used as written. A catalog entry's
authored `oci_ref` (which is in the release form) is a *default*, so it follows
the same rule in the hub, and the hub's row check accepts the unstable line's
`<version>-unstable.b<sha7>` stamp as the prerelease of the version the row names.

The signal is `X.Y.Z.b<sha7>` in the product version, and it is the only one: the
version is a property of how the binary was built (this ADR's baking rule), not of
a setting, a file, or a probe. `crates/lca-registry/src/channel.rs` holds the rule
and its doc comment names the workflow line that bakes the version; the catalog's
ABI-window filter is untouched, because the channel changes which *tag* a default
reference names, never which entries the host offers.

Not adopted: falling back to the previous line's tag when the current one is
missing. A 0.6 component cannot link on a 0.7 host (gh #407's own link rows), so a
fallback would install something that refuses to load - a worse failure than the
sentence that says "not published yet".

## Addendum 2026-12-27 (gh #745): each build reads its own list, and the hub accepts newer images

A released build and the unstable channel read different catalogs. A release
reads `extensions/catalog-next.toml` at its own tag, so a later commit on `main`
cannot change what a released version offers; the unstable channel reads the
file on `main`. The cache file is per build too (`official-<version>.toml` for a
release, `official-next.toml` for unstable), so two versions never share one.

The unstable channel now publishes every extension in its list (`EXTENSIONS` in
`unstable.yml`, 21 rows at this writing), and `scripts/catalog-check.py` checks
the registry from each channel's workflows. A row may carry `min_host`; a
release older than that hides it, while an unstable build shows it because its
version number lags its code.

The hub accepts an image whose version is newer than the catalog row - the
`abi-*` tags move between releases and the row at the tag cannot follow - while
still refusing an image whose manifest declares a capability the row did not
name (gh #745 also enumerates every capability the manifest schema can carry:
`env`, `serve-http`, `screen`, `tool-renderer`, `editor-component`, `cli`,
`session-control`, `autocomplete.trigger`, `stream-guard`).

## Addendum 2026-12-28 (gh #765): the updater follows the build's channel

`lca update` and the daily check follow the channel of the running build
(`docs/adr/0043`'s `PRODUCT_VERSION` marker, `Channel::from_product_version`).
A release build asks `releases/latest`; an unstable build asks the `unstable`
release and compares its own `.b<sha>` with the commit line in the release notes
(gh #748). The updater passes the running program's folder and `--no-path` to the
installer and keeps the channel flag, so it never writes into a default folder or
turns a channel switch into a side effect of updating.

## Addendum 2026-12-28 (gh #748): runs wait instead of cancelling

A failed CI run used to cancel a build in progress, because the concurrency group
covered runs that would ship nothing. Now only a run that ships enters the group,
no run is cancelled, and the newest waiting commit goes next. The release notes
name the commit the files were built from; a run for an older commit skips
itself. A run counts only if CI ran for a push to this repository's `main`, or if
it was started by hand on `main`.

Correction to "Provenance" above: for a `workflow_run` event GitHub sets the
run's commit to the last commit on `main`, so the attestation can name a newer
commit than the one that was built. The built commit is the one in `lca --version`
and in the release notes.
