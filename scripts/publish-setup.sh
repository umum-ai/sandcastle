#!/usr/bin/env bash
# One-time setup of npm and crates.io (engineering/release.md#set-up-the-channels).
# Both registries trust a workflow only for a package that exists. This publishes
# <version>-dev of every package with the owner's short-lived tokens, then lets
# .github/workflows/release.yml publish the releases without a stored token.
# crates.io takes the whole setup from its token. npm leaves two steps to a person.
# Each part runs when its token is set and can be repeated.
# usage: NPM_TOKEN=… CARGO_REGISTRY_TOKEN=… publish-setup.sh <dist>
#        <dist> holds the three binaries of a rehearsal of this commit.
set -euo pipefail
dist=$(cd "$1" && pwd)
cd "$(dirname "$0")/.."

repository=umum-ai/sandcastle
workflow=release.yml
version=$(cargo pkgid -p sandcastle-cli)
version=${version##*[@#]}
work=$(mktemp -d)
trap 'git worktree remove --force "$work/tree" 2>/dev/null; rm -rf "$work"' EXIT

if [[ -n ${NPM_TOKEN:-} ]]; then
    (umask 077 && echo "//registry.npmjs.org/:_authToken=$NPM_TOKEN" >"$work/npmrc")
    export NPM_CONFIG_USERCONFIG="$work/npmrc"
    SANDCASTLE_VERSION="$version-dev" scripts/publish-npm.sh "$dist"
    # npm only stages what a token publishes and lets no token change who is trusted.
    cat <<STEPS
npm holds the four packages as staged versions. In a session of \`npm login\`, with 2FA:
  npm stage list                    # then, for each id: npm stage approve <id>
  for package in sandcastle sandcastle-darwin-arm64 sandcastle-linux-x64 sandcastle-linux-arm64; do
    npm trust github "@umum-ai/\$package" --file $workflow --repository $repository --allow-publish --yes
  done
STEPS
fi

if [[ -n ${CARGO_REGISTRY_TOKEN:-} ]]; then
    # the -dev version lives only in a throwaway checkout
    git worktree add --quiet --detach "$work/tree" HEAD
    (
        cd "$work/tree"
        perl -pi -e "s/\"(=?)\Q$version\E\"/\"\${1}$version-dev\"/" Cargo.toml
        cargo update --quiet --workspace
        scripts/publish-crates.sh --allow-dirty
    )
    for crate in sandcastle-core sandcastle-gcp sandcastle-github sandcastle-iac sandcastle-local \
        sandcastle-server sandcastle-cli; do
        curl -fsS -o /dev/null -A sandcastle-release -X POST \
            -H "Authorization: $CARGO_REGISTRY_TOKEN" -H 'Content-Type: application/json' \
            -d "{\"github_config\": {\"crate\": \"$crate\", \"repository_owner\": \"${repository%/*}\",
                 \"repository_name\": \"${repository#*/}\", \"workflow_filename\": \"$workflow\"}}" \
            https://crates.io/api/v1/trusted_publishing/github_configs ||
            echo "check https://crates.io/crates/$crate/settings: is $workflow trusted there?" >&2
    done
fi
