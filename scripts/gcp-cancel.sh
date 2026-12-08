#!/usr/bin/env bash
# Cancels, or deletes, a staging's converge execution on the Google Cloud
# stand once it has reached the points its conditions name (a fixture for
# provoking a fault, decision 21); run
# in the background before the command whose execution it means:
#
#   scripts/gcp-cancel.sh cancel|delete <staging> <seq> <condition>... &
#
# It polls every 5 seconds until every condition holds at once:
#   lock        Sandcastle's lock record <staging>/sandcastle.lock is in the
#               state bucket, written by Sandcastle ("Operation":
#               "sandcastle"): its "Who" is the execution acted on. Another
#               writer's record is never taken for one.
#   build       a Cloud Build build of the stand's region is WORKING, created
#               since this script started (no other staging's build starts
#               meanwhile on the walk's timeline); it prints `build <id>`.
#   event:<jq>  an event of the seq's logs (GET /v1/stagings/<staging>/logs?seq=<seq>,
#               as demo-agent) makes the jq condition true, e.g.
#               'event:.event == "destroy_bundle"'.
# Without `lock`, the execution acted on is the one running of the converge
# job whose args name the staging (`--name <staging>`); while none runs, or
# more than one, the polls go on. Then it runs `gcloud run jobs executions
# cancel|delete <execution>` and prints `cancelled <execution>` or `deleted
# <execution>`. It reads gcp.env's variables (SANDCASTLE_GCP_PROJECT,
# _REGION, _REST_URL, _TOKEN, _STATE_BUCKET, _CONVERGE_JOB: `set -a; .
# ./gcp.env; set +a`). It gives up after SANDCASTLE_GCP_CANCEL_TIMEOUT
# seconds of polls (1200 unset), exit 1, having touched nothing; a bad use
# exits 2. The seconds are those it slept, not the clock's.
set -euo pipefail
export CLOUDSDK_CORE_DISABLE_PROMPTS=1 # gcloud never asks
say() { echo "gcp-cancel: $*" >&2; }
usage() {
  say "$*"
  say "usage: gcp-cancel.sh cancel|delete <staging> <seq> lock|build|event:<jq>..."
  exit 2
}
(($# >= 4)) || usage "a staging, a seq and a condition at least"
verb="$1" name="$2" seq="$3"
shift 3
[[ "$verb" == cancel || "$verb" == delete ]] || usage "cancel or delete, not '$verb'"
[[ "$seq" =~ ^[1-9][0-9]*$ ]] || usage "a seq is a positive number, not '$seq'"
for c; do
  case "$c" in
    lock | build) ;;
    event:*) jq -n "[] | any(.[]; ${c#event:})" >/dev/null 2>&1 || usage "not a jq condition: '${c#event:}'" ;;
    *) usage "not a condition: '$c'" ;;
  esac
done
for v in PROJECT REGION REST_URL TOKEN STATE_BUCKET CONVERGE_JOB; do
  v="SANDCASTLE_GCP_$v"
  [[ -n "${!v:-}" ]] || usage "$v is not set: set -a; . ./gcp.env; set +a"
done
timeout="${SANDCASTLE_GCP_CANCEL_TIMEOUT:-1200}"
[[ "$timeout" =~ ^[0-9]+$ ]] || usage "SANDCASTLE_GCP_CANCEL_TIMEOUT is seconds, not '$timeout'"
G=(--project="$SANDCASTLE_GCP_PROJECT" --region="$SANDCASTLE_GCP_REGION")
since="$(date -u +%FT%TZ)"

# The one execution of the converge job running for the staging (stdout).
running() {
  local names
  names="$(gcloud run jobs executions list --job="$SANDCASTLE_GCP_CONVERGE_JOB" "${G[@]}" --format=json |
    jq -r --arg n "\"--name\",\"$name\"" '.[]
      | select((.status.completionTime // .completionTime) == null and (tostring | contains($n)))
      | .metadata.name // .name | split("/") | last')" || return 1
  [[ -n "$names" && "$names" != *$'\n'* ]] && echo "$names"
}

# `<execution> [<build>]` (stdout) once every condition holds.
met() {
  local c x="" build="" events="" lock
  for c; do
    case "$c" in
      lock)
        lock="$(gcloud storage cat "gs://$SANDCASTLE_GCP_STATE_BUCKET/$name/sandcastle.lock" 2>/dev/null)" &&
          x="$(jq -r 'select(.Operation == "sandcastle") | .Who // empty' <<<"$lock" 2>/dev/null)" &&
          [[ -n "$x" ]] || return 1
        ;;
      build)
        build="$(gcloud builds list "${G[@]}" --filter="status=\"WORKING\" AND createTime>=\"$since\"" \
          --format='value(id)' --limit=1)" && [[ -n "$build" ]] || return 1
        ;;
      event:*)
        # the token on stdin, out of the arguments
        [[ -n "$events" ]] || events="$(printf 'header = "Authorization: Bearer %s"\n' "$SANDCASTLE_GCP_TOKEN" |
          curl -fsS --max-time 20 -K - "$SANDCASTLE_GCP_REST_URL/stagings/$name/logs?seq=$seq")" || return 1
        jq -e "any(.events[]; ${c#event:})" <<<"$events" >/dev/null 2>&1 || return 1
        ;;
    esac
  done
  [[ -n "$x" ]] || x="$(running)" || return 1
  echo "$x${build:+ $build}"
}

waited=0
until found="$(met "$@")"; do
  ((waited < timeout)) || {
    say "$name seq $seq: no $* in ${timeout}s; nothing done"
    exit 1
  }
  sleep 5
  waited=$((waited + 5))
done
read -r execution build <<<"$found"
done=deleted
[[ "$verb" == delete ]] || done=cancelled
gcloud run jobs executions "$verb" "$execution" "${G[@]}" --quiet >&2 || {
  say "could not $verb $execution"
  exit 1
}
say "$(date -u +%FT%TZ) $done $execution: $name seq $seq, $*"
[[ -z "$build" ]] || echo "build $build"
echo "$done $execution"
