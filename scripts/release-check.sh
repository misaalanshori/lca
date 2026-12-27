#!/usr/bin/env bash
# May this run publish this release? (gh #746)
#
# usage: release-check.sh ci    first job of publish.yml
#        release-check.sh tag   right before files are uploaded
#
# The run itself must be on the tag. A provenance attestation records the ref
# and commit of the run, not of a checkout step, so a run started on a branch
# can never produce a true attestation for a tag.
set -euo pipefail
cd "$(dirname "$0")/.."

fail() {
    echo "::error::$1" >&2
    exit 1
}

tag="${GITHUB_REF_NAME:?release-check.sh runs in GitHub Actions}"

check_ref() {
    [ "${GITHUB_REF_TYPE:-}" = tag ] ||
        fail "publish has to run on a release tag, and this run is on the ${GITHUB_REF_TYPE:-unknown} '$tag'. Start it with: gh workflow run publish.yml --ref vX.Y.Z"
    local version
    version=$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\(.*\)"$/\1/p' Cargo.toml)
    [ "$tag" = "v$version" ] ||
        fail "the tag is '$tag', but Cargo.toml says version $version. They have to match, because lca --version prints the second one."
}

check_files() {
    local files
    files=$(gh api "repos/$GITHUB_REPOSITORY/releases/tags/$tag" --jq '.assets[].name') ||
        fail "there is no public release for $tag"
    if grep -qx 'artifacts.sha256' <<<"$files" && [ "${REPLACE:-}" != true ]; then
        fail "$tag already has its files, and people may have recorded their checksums. To replace them anyway: gh workflow run publish.yml --ref $tag -f replace=true"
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

case "${1:-}" in
    ci) check_ref && check_files ;;
    tag) check_ref && check_tag_is_still_here ;;
    *) fail "usage: release-check.sh ci|tag" ;;
esac
echo "release-check: $1 passed for $tag"
