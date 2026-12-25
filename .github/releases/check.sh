#!/usr/bin/env bash
# Tells whether Cargo.toml has a version without a tag, and checks that the
# changelog and the release notes are ready for it.
set -euo pipefail
cd "$(dirname "$0")/../.."

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
echo "version=$version"

tag=$(git ls-remote --tags origin "refs/tags/v$version")
if [ -n "$tag" ]; then
    echo "is-new=false"
    exit
fi

fail() {
    echo "::error::$1" >&2
    exit 1
}
grep -qF "## [$version] - 20" CHANGELOG.md || fail "CHANGELOG.md has no dated section for $version"
[ -s ".github/releases/v$version.md" ] || fail ".github/releases/v$version.md is missing"
grep -qF "asterisk-manager = \"$version\"" ".github/releases/v$version.md" ||
    fail "The release notes do not mention version $version"
echo "is-new=true"
