#!/usr/bin/env bash
# Fetches the real assets of OpenTofu release $1 (default 1.12.13) for this
# platform once, from the public releases, into the shared directory the fake
# release server of every stand serves besides its synthetic releases
# (SANDCASTLE_TOFU_RELEASES_DIR, default ~/.cache/sandcastle/tofu-releases):
# `v<V>/tofu_<V>_SHA256SUMS` and `v<V>/tofu_<V>_<os>_<arch>.tar.gz`, the
# archive checked against its sums entry. Published by an atomic rename, so
# concurrent runs (tests in parallel) never see half a release; one already
# there is not fetched again, and concurrent runs fetch it once (a lock in the
# shared directory). SANDCASTLE_FETCH_FROM fetches from another release
# source (a mirror; the tests' fake release server). Prints the release's
# directory.
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/instance.sh"

V="${1:-1.12.13}"
printf '%s' "$V" | grep -Eqx '[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?' || { echo "fetch-tofu-release: $V is not a release version" >&2; exit 1; }
os="$(uname -s | tr 'A-Z' 'a-z')"
case "$(uname -m)" in
  x86_64) arch=amd64 ;;
  aarch64 | arm64) arch=arm64 ;;
  *) arch="$(uname -m)" ;;
esac
ARCHIVE="tofu_${V}_${os}_${arch}.tar.gz"
SUMS="tofu_${V}_SHA256SUMS"
DIR="$TOFU_RELEASES_DIR/v$V"
FROM="${SANDCASTLE_FETCH_FROM:-$PUBLIC_RELEASES}"

complete() { [ -f "$DIR/$SUMS" ] && [ -f "$DIR/$ARCHIVE" ]; }
if ! complete; then
  mkdir -p "$TOFU_RELEASES_DIR"
  # One fetch at a time; who waited here takes what the first one published.
  exec 9>"$TOFU_RELEASES_DIR/.fetch.lock"
  flock 9
fi
if ! complete; then
  tmp="$(mktemp -d "$TOFU_RELEASES_DIR/.fetch-XXXXXX")"
  trap 'rm -rf "$tmp"' EXIT
  echo "fetch-tofu-release: fetching $ARCHIVE" >&2
  for file in "$SUMS" "$ARCHIVE"; do
    curl -fsSL --max-time 300 -o "$tmp/$file" "$FROM/v$V/$file"
  done
  want="$(awk -v f="$ARCHIVE" '$2 == f { print $1 }' "$tmp/$SUMS")"
  got="$({ sha256sum 2>/dev/null || shasum -a 256; } <"$tmp/$ARCHIVE" | cut -d' ' -f1)"
  [ -n "$want" ] && [ "$want" = "$got" ] || { echo "fetch-tofu-release: $ARCHIVE has SHA-256 $got, its sums entry ${want:-none}" >&2; exit 1; }
  # rename(2) fails onto a non-empty directory: the first run's release stays.
  perl -e 'rename $ARGV[0], $ARGV[1] or exit 1' "$tmp" "$DIR" || true
  complete || { echo "fetch-tofu-release: $DIR lacks $SUMS or $ARCHIVE and is not ours to replace; remove it" >&2; exit 1; }
fi
echo "$DIR"
