#!/usr/bin/env bash
# Builds the sandcastle of milestone 8 (commit ee3a577, the base milestone 9
# started from) outside this checkout and prints the absolute path of its
# binary; used by the release-upgrade e2e test and by a stand serving the
# milestone-8 fixtures
# (`SANDCASTLE_FIXTURES=milestone-8 SANDCASTLE_BIN="$(./scripts/build-milestone-8.sh)" ./scripts/stack-up.sh`).
# Built by build-commit.sh into SANDCASTLE_M8_DIR, default
# ${XDG_CACHE_HOME:-$HOME/.cache}/sandcastle/milestone-8-ee3a577, once.
set -euo pipefail
COMMIT=ee3a577b65bb13a585ab81ddea56e8f0bfd7e107
exec "$(dirname "${BASH_SOURCE[0]}")/build-commit.sh" "$COMMIT" \
  "${SANDCASTLE_M8_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/sandcastle/milestone-8-${COMMIT:0:7}}"
