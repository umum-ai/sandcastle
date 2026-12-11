# A part of the Google Cloud stand's scripts (gcp-cancel.sh, gcp-roots.sh):
# the executions of one of its Cloud Run jobs that run now and whose args
# hold <args>, a piece of their JSON (stdout, a name per line; none: nothing),
# in SANDCASTLE_GCP_PROJECT and SANDCASTLE_GCP_REGION; fails when gcloud does.
gcp_running() { # job args
  local listed
  listed="$(gcloud run jobs executions list --job="$1" --project="$SANDCASTLE_GCP_PROJECT" \
    --region="$SANDCASTLE_GCP_REGION" --format=json)" || return 1
  jq -r --arg a "$2" '.[]
    | select((.status.completionTime // .completionTime) == null and (tostring | contains($a)))
    | .metadata.name // .name | split("/") | last' <<<"$listed"
}
