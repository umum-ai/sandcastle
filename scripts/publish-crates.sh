#!/usr/bin/env bash
# Publishes the workspace's crates to crates.io (engineering/release.md#channels).
# A version crates.io already holds is skipped, so a failed run is repeated whole.
# usage: publish-crates.sh [--dry-run] [cargo publish flags]
#        CARGO_REGISTRY_TOKEN authorizes the uploads.
set -euo pipefail
cd "$(dirname "$0")/.."

if [[ ${1:-} == --dry-run ]]; then
    shift
    # packs and builds every crate against the others as crates.io would serve them
    exec cargo publish --workspace --dry-run --locked "$@"
fi

version=$(cargo pkgid -p sandcastle-cli)
version=${version##*[@#]}
# Each crate after the ones it depends on, as `cargo publish --workspace --dry-run` orders them.
for crate in sandcastle-core sandcastle-gcp sandcastle-github sandcastle-iac sandcastle-local \
    sandcastle-server sandcastle-cli; do
    if curl -fsS -o /dev/null -A sandcastle-release "https://crates.io/api/v1/crates/$crate/$version"; then
        echo "$crate $version is already on crates.io"
        continue
    fi
    cargo publish --locked -p "$crate" "$@"
done
