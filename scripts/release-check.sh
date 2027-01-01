#!/usr/bin/env bash
# May this run publish this release? (gh #746, gh #747)
#
# usage: release-check.sh plan <tag>   on the maintainer's machine, before a tag
#        release-check.sh newest <tag> write newest=true/false to GITHUB_OUTPUT
#        release-check.sh ci           first job of publish.yml
#        release-check.sh tag          right before files are published
#
# The run itself must be on the tag. A provenance attestation records the ref
# and commit of the run, not of a checkout step, so a run started on a branch
# can never produce a true attestation for a tag.
set -euo pipefail
cd "$(dirname "$0")/.."

fail() {
    echo "${GITHUB_ACTIONS:+::error::}$1" >&2
    exit 1
}

check_on_tag() {
    [ "${GITHUB_REF_TYPE:-}" = tag ] ||
        fail "publish has to run on a release tag, and this run is on the ${GITHUB_REF_TYPE:-unknown} '$tag'. Start it with: gh workflow run publish.yml --ref vX.Y.Z"
}

check_version() {
    local version
    version=$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\(.*\)"$/\1/p' Cargo.toml)
    [ "$tag" = "v$version" ] ||
        fail "the tag is '$tag', but Cargo.toml says version $version. They have to match, because lca --version prints the second one."
}

check_notes() {
    local notes="docs/releases/$tag.md"
    [ -s "$notes" ] || fail "$notes is missing. It holds the text of the release page; commit it before tagging."
    [ "$(wc -c < "$notes")" -le 120000 ] || fail "$notes is over 120,000 bytes, more than GitHub accepts. Link to CHANGELOG.md instead."
}

check_backfill() { # moved here from publish.yml; compares with HEAD, so it works before the tag exists
    local prev
    prev=$(git describe --tags --abbrev=0 --match 'v[0-9]*' HEAD^ 2>/dev/null || true)
    [ -n "$prev" ] || return 0
    [ "$(git diff "$prev..HEAD" -- CHANGELOG.md | grep -c '^+.*### Fixed' || true)" -gt 0 ] || return 0
    [ -n "$(git diff --name-only "$prev..HEAD" -- tests/regressions/)" ] ||
        fail "the changelog has a '### Fixed' section, but tests/regressions/ gained no file since $prev (docs/testing-plan.md section 7, NFR-24)"
}

check_public() {
    if gh api "repos/$GITHUB_REPOSITORY/releases/tags/$tag" >/dev/null 2>&1; then
        [ "${REPLACE:-}" = true ] ||
            fail "a release for $tag is already public. This workflow creates the release itself. If it was made by hand and has no files, delete it and keep the tag (gh release delete $tag --yes), then re-run this job. To replace the files of a finished release: gh workflow run publish.yml --ref $tag -f replace=true"
    elif [ "${REPLACE:-}" = true ]; then
        fail "$tag has no public release, so there is nothing to replace. Run without replace."
    fi
}

write_newest() { # a pre-release or a patch for an older line must not become "latest"
    local latest newest=true
    latest=$(gh api "repos/$GITHUB_REPOSITORY/releases/latest" --jq .tag_name) || fail "cannot read the latest release"
    case "$tag" in *-*) newest=false ;; esac
    [ "$(printf '%s\n%s\n' "$latest" "$tag" | sort -V | tail -n 1)" = "$tag" ] || newest=false
    echo "newest=$newest" >> "$GITHUB_OUTPUT"
}

check_ready_to_tag() {
    [ -z "$(git status --porcelain)" ] || fail "commit your changes first"
    git fetch --quiet origin
    [ -n "$(git branch -r --contains HEAD)" ] || fail "push this commit first"
    if git ls-remote --exit-code origin "refs/tags/$tag" >/dev/null; then
        fail "$tag already exists. Tags are never moved: use the next version."
    fi
}

check_tag_is_still_here() {
    local built remote
    built=$(git rev-parse HEAD)
    # An annotated tag prints two lines; the last one is its commit.
    remote=$(git ls-remote origin "refs/tags/$tag" "refs/tags/$tag^{}" | tail -n 1 | cut -f 1)
    [ "$remote" = "$built" ] ||
        fail "these files were built from $built, but $tag now points at ${remote:-nothing}. Tags are never moved: release the fix under the next version."
}

mode="${1:-}"
case "$mode" in
    plan)
        tag="${2:?usage: release-check.sh plan vX.Y.Z}"
        check_version && check_notes && check_backfill && check_ready_to_tag
        ;;
    ci)
        tag="${GITHUB_REF_NAME:?}"
        if [ "${DRY_RUN:-}" = true ]; then
            echo "newest=false" >> "$GITHUB_OUTPUT"
            echo "release-check: dry run of $GITHUB_SHA, nothing will be published"
            exit 0
        fi
        check_on_tag && check_version && check_notes && check_backfill && check_public && write_newest
        ;;
    newest)
        tag="${2:?usage: release-check.sh newest <tag>}"
        write_newest
        ;;
    tag)
        tag="${GITHUB_REF_NAME:?}"
        check_on_tag && check_version && check_tag_is_still_here
        ;;
    *) fail "usage: release-check.sh plan <tag> | ci | tag" ;;
esac
echo "release-check: $mode passed for $tag"
