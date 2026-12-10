#!/usr/bin/env bash
# Removes the Google Cloud stand of EPIC_ID from SANDCASTLE_GCP_TEST_PROJECT
# (stack-down.sh runs it when that variable is set): everything this key
# owns (gcp_owned of stack-lib/gcp.sh: named from GCP_PREFIX and carrying
# GCP_LABEL, never by the prefix alone), also after a partial start and
# what lies outside the bootstrap's state, with the stand's own Token
# Creator grant on the converge identity, the instance's schedules (Cloud
# Scheduler's jobs), tag key and Cloud Logging view (by their description), and what the stagings made (their
# Cloud Run services by the key's label, their states, locks, build sources
# (the stand's package, GCP_PACKAGE of the source bucket, among them)
# and images with the key's buckets (the stand's shared state's among them:
# the only shared state it removes, never another bucket such as the
# owner's; the long-lived roots' states too) and repositories). Then it lists each
# kind again and prints (stdout, shell-quoted KEY=value lines, `eval`-able)
# the inventory of what the key still owns (SANDCASTLE_GCP_INVENTORY:
# `<kind>=<count>` of each of GCP_KINDS, the Cloud Scheduler job and the
# Cloud Run jobs, converge, reconcile and roots, among them, `<kind>=unknown` for a
# kind it could not list, then `shared-state=<count>`, the stand's shared
# state's bucket among the buckets counted (unknown with them); SANDCASTLE_GCP_LEFT the count of them all, 0 only
# when every kind was listed and nothing of the stand remains, else a count
# or `unknown`) and the project's spend after the teardown (gcp_spend_env of
# stack-lib/gcp-spend.sh); a spend it cannot measure fails it. Only with
# that inventory empty does it remove its GCP_DIR (of this project and key
# only); otherwise it exits 1, keeping GCP_DIR, so that it can run again.
# The instance's image stays on ghcr for the next start. The project-wide
# APIs stay enabled; nothing of another key is touched.
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/stack-lib.sh"
source "$ROOT/scripts/stack-lib/gcp.sh"
source "$ROOT/scripts/stack-lib/gcp-roots.sh" # its scripts' links (GCP_SCRIPTS)
gcp_check
mkdir -p "$GCP_DIR"
say() { echo "gcp-down: $*" >&2; }
P=(--project="$GCP_PROJECT")
failed=0
# Runs a removal, noting its failure.
rm_() { "$@" >&2 || { say "could not: gcloud ${*:2}"; failed=1; }; }

# The project bindings of the owned accounts <email>..., and the deleted:
# forms of every account this key removed (their ids, kept in GCP_DIR until
# the end: a binding left by an earlier run is still known).
unbind() { # email...
  local email policy ids role member bad=0
  for email in "$@"; do
    gcloud iam service-accounts describe "$email" "${P[@]}" --format='value(uniqueId)' >>"$GCP_DIR/account-ids" || return 1
  done
  [[ -s "$GCP_DIR/account-ids" ]] || return 0
  ids="$(tr '\n' ' ' <"$GCP_DIR/account-ids")"
  policy="$(gcloud projects get-iam-policy "$GCP_PROJECT" --flatten='bindings[].members' \
    --format='value(bindings.role,bindings.members)')" || return 1
  while read -r role member; do
    gcloud projects remove-iam-policy-binding "$GCP_PROJECT" --member="$member" --role="$role" --all >/dev/null ||
      { say "could not remove $member's $role"; bad=1; }
  done < <(awk -v emails=" $* " -v ids=" $ids " '{m = $2; sub(/^serviceAccount:/, "", m); id = $2; sub(/^deleted:serviceAccount:[^?]*[?]uid=/, "", id)}
    index(emails, " " m " ") || ($2 ~ /^deleted:serviceAccount:/ && index(ids, " " id " ")) {print $1, $2}' <<<"$policy" | sort -u)
  return "$bad"
}

# A tag key of the project, <short-name>, after its values (their bindings
# went with the tagged services and jobs).
untag() { # short-name
  local key="$GCP_PROJECT/$1" values value
  values="$(gcloud resource-manager tags values list --parent="$key" --format='value(shortName)')" || return 1
  for value in $values; do
    gcloud resource-manager tags values delete "$key/$value" --quiet || return 1
  done
  gcloud resource-manager tags keys delete "$key" --quiet
}

# By kind (GCP_KINDS), each listed with its owner and selected by gcp_owned.
gcp_apis || { say "could not list the APIs of $GCP_PROJECT; $GCP_DIR kept"; exit 1; }
for kind in "${GCP_KINDS[@]}"; do
  listed="$(gcp_list "$kind")" || { say "could not list the $kind"; failed=1; continue; }
  mapfile -t owned < <(gcp_owned "$kind" <<<"$listed")
  # an account goes only once its project bindings are gone
  [[ "$kind" != accounts ]] || unbind "${owned[@]}" || { failed=1; continue; }
  for name in "${owned[@]}"; do
    case "$kind" in
      schedules) rm_ gcloud scheduler jobs delete "${name##*/}" "${P[@]}" --location="$GCP_REGION" --quiet ;;
      services | jobs) rm_ gcloud run "$kind" delete "$name" "${P[@]}" --region="$GCP_REGION" --quiet ;;
      buckets) rm_ gcloud storage rm --recursive --all-versions "gs://$name" "${P[@]}" ;;
      repositories) rm_ gcloud artifacts repositories delete "${name##*/}" "${P[@]}" --location="$GCP_REGION" --quiet ;;
      tags) rm_ untag "$name" ;;
      secrets) rm_ gcloud secrets delete "${name##*/}" "${P[@]}" --quiet ;;
      views) rm_ gcloud logging views delete "${name##*/}" "${P[@]}" --bucket=_Default --location=global --quiet ;;
      accounts) rm_ gcloud iam service-accounts delete "$name" "${P[@]}" --quiet ;;
    esac
  done
done
# The inventory after the teardown, which decides it: LEFT is 0 only when
# every kind was listed again and the key owns nothing of any; another key's
# resources are not counted (gcp_owned). Then the spend, also after a
# failed teardown.
inventory="" left=0 shared=0
for kind in "${GCP_KINDS[@]}"; do
  listed="$(gcp_list "$kind")" || {
    say "could not list the $kind again"; failed=1 inventory+=" $kind=unknown" left=unknown
    [[ "$kind" != buckets ]] || shared=unknown
    continue
  }
  mapfile -t owned < <(gcp_owned "$kind" <<<"$listed")
  inventory+=" $kind=${#owned[@]}"
  [[ "$left" == unknown ]] || left=$((left + ${#owned[@]}))
  for name in "${owned[@]}"; do
    say "still there: $kind $name"; failed=1
    [[ "$kind" != buckets || "$name" != "$(gcp_shared_bucket "")"* ]] || shared=$((shared + 1))
  done
done
# the stand's shared state among the buckets, named (gcp.sh: gcp_shared_bucket)
inventory+=" shared-state=$shared"
if ((failed)); then
  say "$EPIC_ID ($GCP_PREFIX): not everything was removed from $GCP_PROJECT; $GCP_DIR kept, run gcp-down again"
else
  unlink_scripts $GCP_SCRIPTS
  rm -rf "$GCP_DIR"
  say "$EPIC_ID ($GCP_PREFIX) removed from $GCP_PROJECT"
fi
printf '%s=%q\n' SANDCASTLE_GCP_INVENTORY "${inventory# }" SANDCASTLE_GCP_LEFT "$left"
gcp_spend_measure gcp-down && gcp_spend_env || failed=1
exit "$failed"
