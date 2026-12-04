#!/usr/bin/env bash
# Builds the sandcastle of milestone 10 (commit 0263c9a, the end of its part 1,
# the base part 2 started from) outside this checkout and prints the absolute
# path of its binary; used by the release-upgrade e2e test and by a stand
# started on it
# (`M10="$(./scripts/build-milestone-10.sh)" && SANDCASTLE_BIN="$M10" ./scripts/stack-up.sh`:
# a failed build starts nothing). That binary ignores SANDCASTLE_EXPIRY_RETRY:
# it never retries a failed expiry destroy.
# Built by build-commit.sh into SANDCASTLE_M10_DIR, default
# ${XDG_CACHE_HOME:-$HOME/.cache}/sandcastle/milestone-10-0263c9a, once.
set -euo pipefail
COMMIT=0263c9a927d7bc1aaba06690daac8930a7f7338a
exec "$(dirname "${BASH_SOURCE[0]}")/build-commit.sh" "$COMMIT" \
  "${SANDCASTLE_M10_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/sandcastle/milestone-10-${COMMIT:0:7}}"
