#!/usr/bin/env bash
# Builds the sandcastle of milestone 5 (commit 81196e0, the base milestone 6
# started from) outside this checkout and prints the absolute path of its
# binary; used by the release-upgrade e2e tests and by a stand
# (`SANDCASTLE_BIN="$(./scripts/build-milestone-5.sh)" ./scripts/stack-up.sh`).
# Built by build-commit.sh into SANDCASTLE_M5_DIR, default
# ${XDG_CACHE_HOME:-$HOME/.cache}/sandcastle/milestone-5-81196e0, once.
set -euo pipefail
COMMIT=81196e06fb90cb473b2a7dd2b90ea58c1d684ccf
exec "$(dirname "${BASH_SOURCE[0]}")/build-commit.sh" "$COMMIT" \
  "${SANDCASTLE_M5_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/sandcastle/milestone-5-${COMMIT:0:7}}"
