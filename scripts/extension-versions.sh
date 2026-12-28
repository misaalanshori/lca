#!/usr/bin/env bash
# An extension that changed since the last release needs a new version (gh #749).
set -euo pipefail
cd "$(dirname "$0")/.."
base=$(git describe --tags --abbrev=0 --match 'v[0-9]*' --match 'extensions-*' HEAD 2>/dev/null) || {
    echo "extension-versions: this checkout has no release tag (it needs fetch-depth: 0)" >&2
    exit 1
}
names=$(sed -n 's/^  EXTENSIONS: //p' .github/workflows/publish.yml .github/workflows/publish-extensions.yml |
    tr ' ' '\n' | sort -u)
[ -n "$names" ] || { echo "extension-versions: found no EXTENSIONS line" >&2; exit 1; }

version_in() { sed -n 's/^version = "\(.*\)"$/\1/p' | head -n 1; }
failed=0
for name in $names; do
    dir="extensions/$name"
    old=$(git show "$base:$dir/extension.toml" 2>/dev/null | version_in || true)
    [ -n "$old" ] || continue # not part of that release
    git diff --quiet "$base" -- "$dir" \
        ":(exclude)$dir/tests" ":(exclude)$dir/fixtures" ":(exclude)$dir/README.md" && continue
    if [ "$(version_in <"$dir/extension.toml")" = "$old" ]; then
        echo "::error file=$dir/extension.toml::$name changed since $base but is still version $old. Raise the last number here and in extensions/catalog-next.toml."
        failed=1
    fi
done
[ "$failed" = 0 ] && echo "extension-versions: every changed extension has a new version since $base"
exit "$failed"
