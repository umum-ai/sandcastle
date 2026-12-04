#!/usr/bin/env bash
# Builds the sandcastle of milestone 9 (commit bf954f1, the base milestone 10
# started from) outside this checkout and prints the absolute path of its
# binary; used by the release-upgrade e2e test and by a stand started on it
# (`M9="$(./scripts/build-milestone-9.sh)" && SANDCASTLE_BIN="$M9" ./scripts/stack-up.sh`:
# a failed build starts nothing).
# Built by build-commit.sh into SANDCASTLE_M9_DIR, default
# ${XDG_CACHE_HOME:-$HOME/.cache}/sandcastle/milestone-9-bf954f1, once.
set -euo pipefail
COMMIT=bf954f1b35663cf53a92b72c04139f0980c342e8
exec "$(dirname "${BASH_SOURCE[0]}")/build-commit.sh" "$COMMIT" \
  "${SANDCASTLE_M9_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/sandcastle/milestone-9-${COMMIT:0:7}}"
