#!/usr/bin/env bash
# Shows that kill points exist only in debug builds: builds `sandcastle` in
# release and in debug, and looks in each binary for the text only the armed
# kill-point code carries. Exits non-zero if the release binary has it.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

MARKER="sandcastle kill point"
cargo() { if command -v mise >/dev/null; then mise x -- cargo "$@"; else command cargo "$@"; fi; }
cargo build --quiet -p sandcastle
cargo build --quiet --release -p sandcastle
grep -qaF "$MARKER" target/debug/sandcastle || { echo "the debug build has no kill points: is the marker stale?" >&2; exit 1; }
if grep -qaF "$MARKER" target/release/sandcastle; then
  echo "the release build contains kill points" >&2
  exit 1
fi
echo "release build: no kill points (debug build: kill points present)"
