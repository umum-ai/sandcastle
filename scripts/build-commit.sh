#!/usr/bin/env bash
# Builds the sandcastle of commit $1 outside this checkout, into directory $2,
# and prints the absolute path of its binary: what build-milestone-5.sh,
# build-milestone-6.sh and build-milestone-7.sh run. The source is exported with `git archive` and
# built (debug, `--locked`) into that directory, which later runs reuse: a
# binary already there is not built again.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
COMMIT="${1:?a commit}"
DIR="${2:?a directory}"
# Relative to the caller's directory, made absolute: the build runs from $ROOT
# and the path printed is run from anywhere.
case "$DIR" in /*) ;; *) DIR="$PWD/$DIR" ;; esac
BIN="$DIR/target/debug/sandcastle"

log() { echo "build-commit: $*" >&2; }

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
