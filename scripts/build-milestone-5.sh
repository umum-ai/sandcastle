#!/usr/bin/env bash
# Builds the sandcastle of milestone 5 (commit 81196e0, the base milestone 6
# started from) outside this checkout and prints the absolute path of its
# binary; used by the release-upgrade e2e test and by a stand
# (`SANDCASTLE_BIN="$(./scripts/build-milestone-5.sh)" ./scripts/stack-up.sh`).
# The source is exported with `git archive` and built (debug, `--locked`) into a
# directory of its own that later runs reuse: SANDCASTLE_M5_DIR, default
# ${XDG_CACHE_HOME:-$HOME/.cache}/sandcastle/milestone-5-81196e0. A binary
# already there is not built again.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
COMMIT=81196e06fb90cb473b2a7dd2b90ea58c1d684ccf
DIR="${SANDCASTLE_M5_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/sandcastle/milestone-5-${COMMIT:0:7}}"
BIN="$DIR/target/debug/sandcastle"

log() { echo "build-milestone-5: $*" >&2; }

if [ ! -x "$BIN" ]; then
  mkdir -p "$DIR"
  if [ ! -f "$DIR/src/Cargo.toml" ]; then
    # Unpacked aside and renamed, so a concurrent run never sees half a tree.
    tmp="$(mktemp -d "$DIR/src-XXXXXX")"
    git -C "$ROOT" archive "$COMMIT" | tar -x -C "$tmp"
    # rename(2) fails onto a non-empty directory: the first run's tree stays.
    perl -e 'rename $ARGV[0], $ARGV[1] or exit 1' "$tmp" "$DIR/src" || rm -rf "$tmp"
  fi
  log "building $COMMIT into $DIR/target"
  # From the repository, where the mise shims resolve; cargo locks the target
  # directory, so concurrent runs build it once.
  if command -v mise >/dev/null; then
    (cd "$ROOT" && mise x -- cargo build --quiet --locked -p sandcastle \
      --manifest-path "$DIR/src/Cargo.toml" --target-dir "$DIR/target") >&2
  else
    cargo build --quiet --locked -p sandcastle \
      --manifest-path "$DIR/src/Cargo.toml" --target-dir "$DIR/target" >&2
  fi
fi
echo "$BIN"
