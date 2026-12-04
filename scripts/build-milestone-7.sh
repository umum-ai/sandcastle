#!/usr/bin/env bash
# Builds the sandcastle of milestone 7 (commit 67e0fe5, the base milestone 8
# started from) outside this checkout and prints the absolute path of its
# binary; used by the release-upgrade e2e tests and by an image-only stand
# (`SANDCASTLE_ASSETS=none SANDCASTLE_BIN="$(./scripts/build-milestone-7.sh)" ./scripts/stack-up.sh`).
# Built by build-commit.sh into SANDCASTLE_M7_DIR, default
# ${XDG_CACHE_HOME:-$HOME/.cache}/sandcastle/milestone-7-67e0fe5, once.
set -euo pipefail
COMMIT=67e0fe56ae6165c4480e35446325ac8a68128cc2
exec "$(dirname "${BASH_SOURCE[0]}")/build-commit.sh" "$COMMIT" \
  "${SANDCASTLE_M7_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/sandcastle/milestone-7-${COMMIT:0:7}}"
