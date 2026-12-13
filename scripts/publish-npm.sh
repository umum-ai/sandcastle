#!/usr/bin/env bash
# Publishes the release binaries in <dist> to npm: one package per platform and
# @umum-ai/sandcastle, which runs the one npm installed (engineering/release.md#channels).
# A version npm already holds is skipped, so a failed run is repeated whole.
# usage: publish-npm.sh <dist> [--dry-run]    SANDCASTLE_VERSION replaces the workspace's version.
set -euo pipefail
dist=$(cd "$1" && pwd)
dry=${2:-}
cd "$(dirname "$0")/.."

version=${SANDCASTLE_VERSION:-$(cargo pkgid -p sandcastle-cli)}
version=${version##*[@#]}
# npm refuses a prerelease as `latest`
tag=latest
[[ $version == *-* ]] && tag=dev
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

publish() { # <directory>
    local name
    name=$(node -p 'require(process.argv[1]).name' "$1/package.json")
    if [[ $dry != --dry-run ]] && npm view "$name@$version" version >/dev/null 2>&1; then
        echo "$name $version is already on npm"
        return
    fi
    (cd "$1" && npm publish --access public --tag "$tag" ${dry:+"$dry"})
}

common='"license": "Apache-2.0",
  "homepage": "https://umum-ai.github.io/sandcastle/",
  "repository": {"type": "git", "url": "git+https://github.com/umum-ai/sandcastle.git"}'
optional=
while read -r os cpu asset; do
    package="$work/$os-$cpu"
    mkdir "$package"
    install -m 755 "$dist/$asset" "$package/sandcastle"
    cat >"$package/package.json" <<JSON
{
  "name": "@umum-ai/sandcastle-$os-$cpu",
  "version": "$version",
  "description": "The Sandcastle binary for $os on $cpu. Install @umum-ai/sandcastle instead.",
  $common,
  "os": ["$os"],
  "cpu": ["$cpu"],
  "files": ["sandcastle"]
}
JSON
    publish "$package"
    optional+="${optional:+, }\"@umum-ai/sandcastle-$os-$cpu\": \"$version\""
done <<'PLATFORMS'
darwin arm64 sandcastle-aarch64-apple-darwin
linux x64 sandcastle-x86_64-unknown-linux-musl
linux arm64 sandcastle-aarch64-unknown-linux-musl
PLATFORMS

mkdir "$work/main"
cp scripts/npm/sandcastle.js "$work/main/"
cat >"$work/main/README.md" <<'README'
# Sandcastle

Test a change across several GitHub repositories in one temporary environment.
This package installs the `sandcastle` command for macOS on Apple silicon and
Linux on x64 or arm64. See the [handbook](https://umum-ai.github.io/sandcastle/).
README
cat >"$work/main/package.json" <<JSON
{
  "name": "@umum-ai/sandcastle",
  "version": "$version",
  "description": "Throwaway staging environments for changes across several GitHub repositories",
  $common,
  "bin": {"sandcastle": "sandcastle.js"},
  "files": ["sandcastle.js"],
  "optionalDependencies": {$optional}
}
JSON
publish "$work/main"
