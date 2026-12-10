#!/usr/bin/env bash
# The end-to-end tests of the assembled product (docs/e2e.md), against the
# stand of EPIC_ID that is up (the stack-e2e of t3.json, `mise run e2e`): it
# starts no stand and stops none.
#
#   EPIC_ID=… SANDCASTLE_GCP_TEST_PROJECT=… ./scripts/stack-e2e.sh [--list] [name…]
#
# The names run those tests, no name runs all, one at a time; --list prints
# the names chosen and runs nothing. A contract_… name is a point of the gcp
# adapter's contract tests (docs/gcp-tests.md), which needs no stand: its log
# is kept in EPIC_EVIDENCE when that is set. Exits 1 when a test failed or the
# stand is not up, 2 for a name that is no test, and 75 (BLOCKED of
# stack-lib.sh) when it runs none for lack of what no code of the repository
# gives: a tool of the host, gcloud's login, the project's budget.
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/stack-lib.sh"
cd "$ROOT"
# The tools of mise.toml, at their own paths: the tests and the stand's
# scripts run some outside this directory, where mise's shims find no version.
if command -v mise >/dev/null; then eval "$(mise env -s bash)"; fi

CONTRACT=(contract_execution_cancelled contract_stale_etag contract_job_tag)
list=""
[[ "${1:-}" != --list ]] || { list=1; shift; }
tests=() points=()
for name; do
  if [[ " ${CONTRACT[*]} " == *" $name "* ]]; then points+=("$name"); else tests+=("$name"); fi
done

blocked() { echo "stack-e2e: $*: nothing was run" >&2; exit "$BLOCKED"; }
need() { local tool; for tool; do command -v "$tool" >/dev/null || blocked "$tool is not on PATH"; done; }
need cargo

# the gate's own build of the suites, never another copy
cargo test --workspace --locked --quiet --no-run >&2
e2e="${CARGO_TARGET_DIR:-target}/debug/examples/e2e"
chosen="$("$e2e" --list ${tests[@]+"${tests[@]}"})" || {
  echo "$chosen, ${CONTRACT[*]}" >&2
  exit 2
}
mapfile -t chosen <<<"$chosen"
if (($# == 0)); then
  points=("${CONTRACT[@]}")
elif ((${#tests[@]} == 0)); then
  chosen=()
fi
if [[ -n "$list" ]]; then
  printf '%s\n' ${chosen[@]+"${chosen[@]}"} ${points[@]+"${points[@]}"}
  exit 0
fi

all=" ${chosen[*]-} ${points[*]-} "
if [[ "$all" == *" local_"* ]]; then need docker; fi
if [[ "$all" == *" gcp_"* || "$all" == *" contract_"* ]]; then
  need gcloud tofu crane curl jq
  [[ -n "${SANDCASTLE_GCP_TEST_PROJECT:-}" ]] || { echo "stack-e2e: SANDCASTLE_GCP_TEST_PROJECT names no project" >&2; exit 1; }
  source "$ROOT/scripts/stack-lib/gcp.sh"
  gcp_token || blocked "gcloud is not logged in"
  # the owner's limit holds for the tests as for a start of the stand
  gcp_spend_limit_check || exit
  gcp_spend_check stack-e2e || exit
  unset GOOGLE_OAUTH_ACCESS_TOKEN # a test mints its own, when it needs one
fi

failed=0
if ((${#chosen[@]})); then
  (
    # what the stands' starts wrote is what the tests know of them
    set -a
    for stand in "local_ $STACK_DIR/stack.env" "gcp_ ${GCP_DIR:-}/gcp.env"; do
      [[ "$all" == *" ${stand%% *}"* ]] || continue
      file="${stand#* }"
      [[ -f "$file" ]] || { echo "stack-e2e: the stand of $EPIC_ID is not up: no $file" >&2; exit 1; }
      source "$file"
    done
    # beside these a test keeps what it has to put back
    SANDCASTLE_STACK_ENV="$STACK_DIR/stack.env" SANDCASTLE_GCP_ENV="${GCP_DIR:-}/gcp.env"
    set +a
    umask 077 # the release test keeps a key and a login in its directory
    "$e2e" "${chosen[@]}"
  ) || failed=1
fi
if ((${#points[@]})); then
  CONTRACT_LOGS="${EPIC_EVIDENCE:-docs/contract}" scripts/contract.sh "${points[@]}" || failed=1
fi
exit "$failed"
