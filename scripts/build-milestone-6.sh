#!/usr/bin/env bash
# Builds the sandcastle of milestone 6 (commit c35601d, the base milestone 7
# started from) outside this checkout and prints the absolute path of its
# binary; used by the release-upgrade e2e test and by a stand
# (`SANDCASTLE_BIN="$(./scripts/build-milestone-6.sh)" ./scripts/stack-up.sh`).
# Built by build-commit.sh into SANDCASTLE_M6_DIR, default
# ${XDG_CACHE_HOME:-$HOME/.cache}/sandcastle/milestone-6-c35601d, once.
set -euo pipefail
COMMIT=c35601ddff4fa1d573f1114cc7f471f2d8274f08
exec "$(dirname "${BASH_SOURCE[0]}")/build-commit.sh" "$COMMIT" \
  "${SANDCASTLE_M6_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/sandcastle/milestone-6-${COMMIT:0:7}}"
