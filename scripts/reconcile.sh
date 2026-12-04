#!/usr/bin/env bash
# Runs one reconciler pass (`sandcastle reconcile`) against the data of the
# local instance keyed by EPIC_ID (default key `local`), with the tool paths a
# converge it starts needs. Prints each expired staging it queued a destroy for
# (`expired <name> at <expires_at>: queued destroy, receipt <id>`), what it
# started (`started <name> seq <seq> start <n>`) or `started nothing`.
# SANDCASTLE_BIN runs another binary, as for stack-up.sh. The pass and the
# converges it starts use the stand's release source ($DATA/release-source).
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/instance.sh"
cd "$ROOT"

[ -f "$DATA/github.addr" ] || { echo "reconcile: no instance $KEY; run stack-up.sh first" >&2; exit 1; }
# Converges run outside the repository, where mise shims do not resolve.
tool() { mise which "$1" 2>/dev/null || command -v "$1"; }
export SANDCASTLE_TOFU SANDCASTLE_BUILDX
SANDCASTLE_TOFU="${SANDCASTLE_TOFU:-$(tool tofu)}"
SANDCASTLE_BUILDX="$(tool buildx)"
export SANDCASTLE_IAC_RELEASES
SANDCASTLE_IAC_RELEASES="$(release_url)"
exec "$BIN" reconcile --data-dir "$DATA" --instance "$KEY" --github-url "http://$(cat "$DATA/github.addr")"
