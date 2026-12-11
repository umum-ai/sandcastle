#!/usr/bin/env bash
# What is in the project, for the end-to-end test gcp_release_installs
# (release.rs), which compares it before and after:
#
#   EPIC_ID=… SANDCASTLE_GCP_TEST_PROJECT=… inventory.sh <owner's bucket>
#
# It prints a line `<kind> <name>` of every resource a stand or an instance
# makes there (the listing the stand's teardown reads, the kinds of
# stack-lib/gcp.sh), `member <role> <member>` of the project's IAM policy and
# `owner <url>` of every object version of the owner's bucket. A call Google
# answers 429 (the quota of reads a minute is that of gcloud's own project,
# which everybody shares) or 5xx is made again every GCP_RETRY_PAUSE (10)
# seconds until INVENTORY_LIMIT (240) seconds after the start. Any other
# failure, or that one by then, ends it nonzero: what it printed is then no
# inventory.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../../../.."
source scripts/stack-lib.sh
source scripts/stack-lib/gcp.sh
limit="${INVENTORY_LIMIT:-240}"
said="$(mktemp)"
trap 'rm -f "$said"' EXIT

# The forms in which gcloud tells those statuses: the number ('status': 429,
# "code": 503, HTTPError 503, Error [500]), their reasons, Google's own names.
PASSING='(status|code|error)[^a-z0-9]{1,5}(429|5[0-9][0-9])([^0-9]|$)'
PASSING+='|too many requests|internal server error|bad gateway|service unavailable|gateway time-?out'
PASSING+='|RESOURCE_EXHAUSTED|UNAVAILABLE|DEADLINE_EXCEEDED|(^|[^a-z_])INTERNAL([^a-z_]|$)'

# gcloud as the listings call it: its answer whole, or none and nonzero.
gcloud() {
  local out
  until out="$(command gcloud "$@" 2>"$said")"; do
    if ! grep -Eiq "$PASSING" "$said" || ((SECONDS >= limit)); then
      cat "$said" >&2
      return 1
    fi
    echo "inventory: asked again after ${SECONDS}s: gcloud $*" >&2
    sleep "${GCP_RETRY_PAUSE:-10}"
  done
  [[ -z "$out" ]] || printf '%s\n' "$out"
}

gcp_apis
for kind in "${GCP_KINDS[@]}"; do
  gcp_list "$kind" | cut -f1 | sed "s|^|$kind |"
done
gcloud projects get-iam-policy "$GCP_PROJECT" --format=json |
  jq -r '.bindings[] | .role as $r | .members[] | "member \($r) \(.)"'
gcloud storage ls --all-versions --recursive "gs://$1/" | sed 's|^|owner |'
