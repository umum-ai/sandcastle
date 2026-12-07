#!/usr/bin/env bash
# Starts the Google Cloud stand of EPIC_ID in SANDCASTLE_GCP_TEST_PROJECT
# (stack-up.sh runs it after the local stand when that variable is set), its
# credentials the host gcloud's (GOOGLE_OAUTH_ACCESS_TOKEN from `gcloud auth
# print-access-token`), and returns once /v1/health answers on serve's Cloud
# Run URL and the seeded config is approved. It prints gcp_env's lines
# (stack-lib/gcp.sh): the key, project, region and prefix; serve's URL over
# HTTPS with its MCP, REST and health URLs; the fake GitHub's URL and the
# stand's credential for it (the password of HTTP Basic, any user name, on
# its /_stand/ routes and its sign-in and comment forms); the fake GitHub
# tokens and Sandcastle tokens of demo-agent (allowed) and of the approver;
# the converge identity, the Store's bucket and the App key's secret; the
# state bucket, the images repository and the converge job; and the
# attempt commands as the converge identity; the same lines go to
# GCP_DIR/gcp.env; then the spend's (stack-lib/gcp-spend.sh: gcp_spend_env)
# and the rest (gcp_run_env): the TTL, the reconcile job and its Cloud
# Scheduler job, the image and the build that made it (its duration, or that
# it was reused), the deployed sizes. The seeded config (gcp_control) stages demo/hello with
# Google Cloud's example stack. Everything it creates is named from
# GCP_PREFIX, carries GCP_LABEL from its creation (stack-lib/gcp.sh:
# ownership, the stagings, buckets, how Cloud Run starts the containers) and
# is removed by gcp-down.sh, also after a partial start. It refuses to start while gcp_foreign names a resource
# of its prefix owned by another key. Before anything, it measures the
# project's spend (under stack-up, takes stack-up's measure: gcp_stack_up)
# and refuses (exit 3, nothing made) when it is unknown or
# has reached SANDCASTLE_GCP_SPEND_LIMIT. Exits 2 on a bad EPIC_ID, project,
# spend limit or size, 1 when a step fails.
set -euo pipefail
umask 077 # the credential and the tokens are under GCP_DIR
source "$(dirname "${BASH_SOURCE[0]}")/stack-lib.sh"
source "$ROOT/scripts/stack-lib/gcp.sh"
gcp_check
gcp_spend_check gcp-up || exit
cd "$ROOT"
mkdir -p "$GCP_DIR"
say() { echo "gcp-up: $*" >&2; }
die() { say "$*; gcp-down.sh removes what was made"; exit 1; }
P=(--project="$GCP_PROJECT")
KEY="${GCP_LABEL%%=*}"

# 1. Nothing of the prefix owned by another key (or by none).
gcp_apis || die "could not list the APIs of $GCP_PROJECT"
foreign=""
for kind in "${GCP_KINDS[@]}"; do
  listed="$(gcp_list "$kind")" || die "could not list the $kind of $GCP_PROJECT"
  foreign+="$(gcp_foreign "$kind" <<<"$listed" | sed "s/^/  $kind: /")"$'\n'
done
[[ -z "${foreign//$'\n'/}" ]] || {
  say "$GCP_PREFIX in $GCP_PROJECT holds what $EPIC_ID does not own:"
  printf %s "$foreign" | sed '/^$/d' >&2
  exit 1
}

# 2. The stand's secrets, made once: the App's (its key pair by the
# sandcastle binary, SANDCASTLE_BIN or the workspace's), the fake GitHub's
# credential and the demo accounts' tokens (USERS and BOTS of
# sandcastle_local::fake_github).
S="$GCP_DIR/secrets"
mkdir -p "$S"
random() { od -An -N24 -tx1 /dev/urandom | tr -d ' \n'; }
for f in github-app-client-secret github-webhook-secret stand-credential; do
  [[ -s "$S/$f" ]] || random >"$S/$f"
done
[[ -s "$S/github-tokens" ]] || {
  for login in demo-agent demo-outsider "$APPROVER" "$READER"; do echo "$login gho_$(random)"; done
  echo "$DEMO_BOT ghs_$(random)"
} >"$S/github-tokens"
if [[ ! -s "$S/github-app-public-key" ]]; then
  bin="${SANDCASTLE_BIN:-}"
  if [[ -z "$bin" ]]; then
    cargo build --locked -p sandcastle >&2 || die "could not build sandcastle"
    bin="$ROOT/target/debug/sandcastle"
  fi
  rm -f "$S/github-app-key"
  "$bin" app-key --data "$S" >"$S/github-app-public-key.partial" || die "could not make the App's key"
  mv "$S/github-app-public-key.partial" "$S/github-app-public-key"
fi
token_of() { awk -v l="$1" '$1 == l {print $2}' "$S/github-tokens"; }

# 3. The bootstrap's first step (image null), its state and data under GCP_DIR.
number="$(gcloud projects describe "$GCP_PROJECT" --format='value(projectNumber)')" && [[ -n "$number" ]] ||
  die "could not read the number of $GCP_PROJECT"
GITHUB="$GCP_PREFIX-github"
github_url="https://$GITHUB-$number.$GCP_REGION.run.app"
M="$GCP_DIR/module"
mkdir -p "$M"
cp bootstrap/gcp/*.tf "$M/"
j() { json_string "$1"; }
cat >"$GCP_DIR/stand.tfvars.json" <<JSON
{"project": $(j "$GCP_PROJECT"), "region": $(j "$GCP_REGION"), "prefix": $(j "$GCP_PREFIX"),
 "labels": {$(j "$KEY"): $(j "$EPIC_ID")},
 "github_url": $(j "$github_url"), "github_web": $(j "$github_url"),
 "github_client_id": $(j "$APP_CLIENT_ID"), "github_bot": $(j "$BOT_LOGIN"),
 "clients": [{"id": $(j "$DEMO_CLIENT"), "name": "Sandcastle demo client", "redirect_uris": [$(j "$(redirect_uri "$github_url")")]}],
 "control_repo": $(j "$CONTROL_REPO"), "control_path": $(j "$CONTROL_PATH"), "approvers": $(j "$APPROVER"),
 "github_app_id": $(j "$APP_ID"), "github_app_key": $(j "$(cat "$S/github-app-key")"),
 "github_app_client_secret": $(j "$(cat "$S/github-app-client-secret")"),
 "github_webhook_secret": $(j "$(cat "$S/github-webhook-secret")")$(gcp_size_vars)}
JSON
tf() { tofu -chdir="$M" "$@"; }
# A new API answers only after a while: a failed apply is tried again, each
# attempt with a token minted for it (gcp_token), as is the plan after one.
apply_once() { gcp_token && tf apply -input=false -no-color -auto-approve -var-file="$GCP_DIR/stand.tfvars.json" "$@"; }
apply() { gcp_check && gcp_retry 3 apply_once "$@" >&2; }
tf init -input=false -no-color >&2 || die "tofu init failed"
# Again on a live stand, the first step keeps the image it runs (else it
# would remove serve and the job until the second).
prior=()
[[ ! -s "$GCP_DIR/image" ]] || prior=(-var="image=$(cat "$GCP_DIR/image")")
apply "${prior[@]}" || die "the bootstrap's first step failed"
out() { tf output -raw "$1"; }
serve_url="$(out public_url)" && repo="$(out instance_repository)" && source_bucket="$(out source_bucket)" &&
  builder="$(out builder_account)" && deployer="$(out deployer_account)" && store="$(out store_bucket)" &&
  app_key_secret="$(out app_key_secret)" && runtime="$(out runtime_account)" && state="$(out state_bucket)" &&
  images="$(out images_repository)" && job="$(out converge_job)" && reconcile_job="$(out reconcile_job)" &&
  scheduler_job="$(out scheduler_job)" || die "could not read the bootstrap's outputs"
# the module's sizes (GCP_<SIZE>, gcp_run_env), the fake GitHub's the stand's
for size in "${GCP_SIZES[@]:0:6}"; do
  value="$(out "${size,,}")" || die "could not read the bootstrap's output ${size,,}"
  printf -v "GCP_$size" %s "$value"
done

# 4. The image, with the stand's control repository in it, built on Cloud
# Build once per content of what goes into it (its tag), and kept on the
# host under GCP_IMAGES: a start whose repository lacks it (after a
# teardown) pushes it from there by its digest rather than build it again.
# Its context is staged under GCP_DIR/src, the key's own: two keys starting
# at once each upload and approve their own config.
SRC="$GCP_DIR/src"
rm -rf "$SRC" && mkdir -p "$SRC" &&
  git ls-files -z -co --exclude-standard -- Cargo.toml Cargo.lock crates xtask skills demo/repos bootstrap/gcp/Dockerfile bootstrap/gcp/cloudbuild.yaml |
  tar -cf - --null -T - | tar -xf - -C "$SRC" || die "could not stage the image's sources"
main="$SRC/.stand/control/$CONTROL_REPO/main"
two="$SRC/.stand/control/$CONTROL_REPO/two-installations"
mkdir -p "$main" "$two" && gcp_control "$runtime" >"$main/$CONTROL_PATH" &&
  gcp_control_two_installations "$runtime" >"$two/$CONTROL_PATH" || die "could not write the control repository"
tag="$(gcp_tag "$SRC")" || die "could not hash $SRC"
digest() { gcloud artifacts docker images describe "$repo/sandcastle:$tag" "${P[@]}" --format='value(image_summary.digest)' 2>/dev/null; }
kept="$GCP_IMAGES/$tag"
# crane speaks to Artifact Registry with the host's token, minted at each
# call (a pull follows the Cloud Build wait), its config the key's.
crane_() {
  gcp_token && mkdir -p "$GCP_DIR/docker" &&
    printf '{"auths":{%s:{"auth":"%s"}}}' "$(j "${repo%%/*}")" "$(printf 'oauth2accesstoken:%s' "$GOOGLE_OAUTH_ACCESS_TOKEN" | base64 -w0)" \
      >"$GCP_DIR/docker/config.json" && DOCKER_CONFIG="$GCP_DIR/docker" crane "$@"
}
built=reused submitted=""
if ! d="$(digest)" || [[ -z "$d" ]]; then
  if [[ -s "$kept/index.json" ]]; then
    say "pushing $repo/sandcastle:$tag from $kept"
    crane_ push "$kept" "$repo/sandcastle:$tag" >&2 || die "could not push $kept"
  else
    say "building $repo/sandcastle:$tag on Cloud Build"
    # its Build on stdout once it ends: the build's id and duration
    submitted="$(gcloud builds submit "$SRC" "${P[@]}" --region=global --config="$SRC/bootstrap/gcp/cloudbuild.yaml" \
      --gcs-source-staging-dir="gs://$source_bucket/source" --format=json \
      --substitutions="_IMAGE=$repo/sandcastle:$tag,_BUILDER=$builder")" || die "the image's build failed"
    built=built
  fi
  d="$(digest)" && [[ -n "$d" ]] || die "no digest of $repo/sandcastle:$tag"
fi
image="$repo/sandcastle@$d"
if [[ ! -s "$kept/index.json" ]]; then
  rm -rf "$kept.partial" && mkdir -p "$GCP_IMAGES" && crane_ pull --format=oci "$image" "$kept.partial" >&2 &&
    mv -T "$kept.partial" "$kept" || die "could not keep $image under $kept"
fi
read -r build_id build_duration < <(gcp_image_build "$repo/sandcastle:$tag" "$kept" "$submitted") || die "could not read the build of $image"
say "the image $image was $built; its Cloud Build build $build_id took $build_duration"
# The images of other inputs go after two weeks unused, but the last of
# each key (GCP_IMAGES/last/<project>/<key>, which outlives the teardown).
mkdir -p "$GCP_IMAGES/last/$GCP_PROJECT" && echo "$tag" >"$GCP_IMAGES/last/$GCP_PROJECT/$EPIC_ID" && touch "$kept" &&
  last=" $(cat "$GCP_IMAGES"/last/*/* | tr '\n' ' ') " && old="$(find "$GCP_IMAGES" -mindepth 1 -maxdepth 1 -name 'src-*' -mtime +14 -printf '%f\n')" ||
  die "could not list $GCP_IMAGES"
for o in $old; do
  [[ "$last" == *" $o "* ]] || rm -rf "${GCP_IMAGES:?}/$o" || die "could not prune $GCP_IMAGES/$o"
done

# 5. The fake GitHub on Cloud Run, outside the bootstrap's state: its
# account, its secrets (and the App's client and webhook secrets of the
# bootstrap's), each a volume of its own, mode 0400, and its state.
# Cloud Run replaces an instance at will, minimum instances or not: what
# the fake records (its PRs' states, comments, tokens, delivery log, moved
# branches) is kept in a bucket of the stand (fake-github --state-bucket,
# gcp_github_args), that only its account reads and writes, each change
# written only over the generation it read, so that an instance started
# while another serves loses none of its changes; gcp-down.sh removes it
# with the other buckets.
account="$GITHUB@$GCP_PROJECT.iam.gserviceaccount.com"
gcloud iam service-accounts describe "$account" "${P[@]}" >/dev/null 2>&1 ||
  gcloud iam service-accounts create "$GITHUB" "${P[@]}" --display-name="Sandcastle stand's fake GitHub" \
    --description="$GCP_LABEL" >&2 || die "could not create $account"
SECRETS=(stand-credential github-tokens github-app-public-key github-app-client-secret github-webhook-secret)
for f in "${SECRETS[@]:0:3}"; do
  gcloud secrets describe "$GCP_PREFIX-$f" "${P[@]}" >/dev/null 2>&1 ||
    gcloud secrets create "$GCP_PREFIX-$f" "${P[@]}" --replication-policy=automatic --labels="$KEY=$EPIC_ID" >&2 &&
    gcloud secrets versions add "$GCP_PREFIX-$f" "${P[@]}" --data-file="$S/$f" >&2 || die "could not write the secret $GCP_PREFIX-$f"
done
github_state="$GITHUB-state-$number"
gcloud storage buckets describe "gs://$github_state" "${P[@]}" >/dev/null 2>&1 ||
  gcloud storage buckets create "gs://$github_state" "${P[@]}" --location="$GCP_REGION" --uniform-bucket-level-access \
    --public-access-prevention --soft-delete-duration=0 --labels="$KEY=$EPIC_ID" >&2 || die "could not create the bucket $github_state"
gcp_retry 12 gcloud storage buckets add-iam-policy-binding "gs://$github_state" "${P[@]}" --member="serviceAccount:$account" \
  --role=roles/storage.objectUser >/dev/null || die "could not let $account keep its state in $github_state"
for f in "${SECRETS[@]}"; do
  gcp_retry 12 gcloud secrets add-iam-policy-binding "$GCP_PREFIX-$f" "${P[@]}" --member="serviceAccount:$account" \
    --role=roles/secretmanager.secretAccessor --condition=None >/dev/null || die "could not let $account read $GCP_PREFIX-$f"
done
{
  cat <<YAML
apiVersion: serving.knative.dev/v1
kind: Service
metadata:
  name: $GITHUB
  labels: {$KEY: $(j "$EPIC_ID")}
  annotations: {run.googleapis.com/invoker-iam-disabled: "true"}
spec:
  template:
    metadata:
      labels: {$KEY: $(j "$EPIC_ID")}
      annotations: {autoscaling.knative.dev/minScale: "1", autoscaling.knative.dev/maxScale: "1", run.googleapis.com/cpu-throttling: "false"}
    spec:
      serviceAccountName: $account
      containers:
        - image: $image
          ports: [{containerPort: $GCP_PORT}]
          resources: {limits: {cpu: $(j "$GCP_GITHUB_CPU"), memory: $(j "$GCP_GITHUB_MEMORY")}}
          startupProbe: {httpGet: {path: /repos/demo/hello}}
          args:
YAML
  gcp_github_args "$serve_url" "$github_state" | while IFS= read -r arg; do echo "            - $(j "$arg")"; done
  echo "          volumeMounts:"
  for f in "${SECRETS[@]}"; do echo "            - {name: $f, mountPath: $GCP_SECRETS/$f}"; done
  echo "      volumes:"
  for f in "${SECRETS[@]}"; do
    echo "        - {name: $f, secret: {secretName: $GCP_PREFIX-$f, defaultMode: 256, items: [{key: latest, path: $f}]}}"
  done
} >"$GCP_DIR/github.yaml"
# the account's reads of the secrets propagate within minutes
gcp_retry 6 gcloud run services replace "$GCP_DIR/github.yaml" "${P[@]}" --region="$GCP_REGION" >&2 ||
  die "the fake GitHub did not deploy"
gcp_retry 30 curl -fsS -o /dev/null --max-time 10 "$github_url/repos/demo/hello" || die "the fake GitHub at $github_url did not answer"

# 6. The bootstrap's second step: serve and the converge job by digest.
apply -var="image=$image" || die "the bootstrap's second step failed"
# Seen on Cloud Run: serve created with cpu_idle = false runs throttled (and
# reads back so) until an update sets it, which a second apply makes.
code=0
{ gcp_token && tf plan -input=false -no-color -detailed-exitcode -var-file="$GCP_DIR/stand.tfvars.json" -var="image=$image"; } >&2 || code=$?
((code == 0)) || { ((code == 2)) && apply -var="image=$image"; } || die "the bootstrap's second step did not settle"
echo "$image" >"$GCP_DIR/image"
gcp_retry 30 curl -fsS -o /dev/null --max-time 10 "$serve_url/v1/health" || die "serve at $serve_url did not answer"
# serve runs no reconciler of its own on gcp: one pass of the reconcile job
# finds the seeded config now, rather than the first tick.
gcp_retry 3 gcloud run jobs execute "$reconcile_job" "${P[@]}" --region="$GCP_REGION" --wait >&2 ||
  die "the reconcile job $reconcile_job did not run"

# 7. The seeded config approved by the approver, then demo-agent's token.
exchange_at() { # github-token
  local json re='"access_token":"([^"]+)"'
  json="$(printf 'grant_type=%s&subject_token_type=%s&subject_token=%s' \
    urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Atoken-exchange urn%3Aietf%3Aparams%3Aoauth%3Atoken-type%3Aaccess_token "$(urlencode "$1")" |
    curl -sS --max-time 20 -H 'Content-Type: application/x-www-form-urlencoded' -H 'Accept: application/json' \
      --data-binary @- "$serve_url/oauth/token")" || return 1
  [[ "$json" =~ $re ]] || { say "the exchange answered: $json"; return 1; }
  echo "${BASH_REMATCH[1]}"
}
# A call as <token>, kept out of the arguments; a POST says its empty body's
# length (Cloud Run's front end answers 411 otherwise).
call() { # token method path
  local body=()
  [[ "$2" != POST ]] || body=(--data-binary '')
  printf 'header = "Authorization: Bearer %s"\n' "$1" | curl -fsS --max-time 20 -K - -X "$2" "${body[@]}" "$serve_url$3"
}
approver_token="$(exchange_at "$(token_of "$APPROVER")")" || die "the exchange of $APPROVER's GitHub token failed"
approved() {
  local json re='"pending":\{"id":"([^"]+)"'
  json="$(call "$approver_token" GET /v1/config)" || return 1
  if [[ "$json" =~ $re ]]; then
    call "$approver_token" POST "/v1/config/${BASH_REMATCH[1]}" >&2
  else
    [[ "$json" == *'"current":{'* ]]
  fi
}
gcp_retry 30 approved || die "no config of $CONTROL_REPO was approved"
agent_token="$(exchange_at "$(token_of demo-agent)")" || die "the exchange of demo-agent's GitHub token failed"

# 8. The stand's own grant: its gcloud account impersonates the converge
# identity (the attempt commands); it goes with that account.
me="$(gcloud config get account)" && [[ -n "$me" ]] || die "gcloud names no account"
member="user:$me"
[[ "$me" != *.gserviceaccount.com ]] || member="serviceAccount:$me"
gcp_retry 6 gcloud iam service-accounts add-iam-policy-binding "$deployer" "${P[@]}" --member="$member" \
  --role=roles/iam.serviceAccountTokenCreator --condition=None >/dev/null || die "could not let $me act as $deployer"
# the attempts run as it once the grant has propagated (a minute or two)
gcp_retry 18 gcloud auth print-access-token --impersonate-service-account="$deployer" >/dev/null 2>&1 ||
  die "$me cannot act as $deployer yet"

# 9. What it prints.
gcp_env "$serve_url" "$github_url" "$(cat "$S/stand-credential")" "$(token_of demo-agent)" "$agent_token" \
  "$(token_of "$APPROVER")" "$approver_token" "$deployer" "$store" "$app_key_secret" "$state" "$images" "$job" >"$GCP_DIR/gcp.env" &&
  gcp_spend_env >>"$GCP_DIR/gcp.env" &&
  gcp_run_env "$reconcile_job" "$scheduler_job" "$image" "$built" "$build_id" "$build_duration" >>"$GCP_DIR/gcp.env" ||
  die "could not write $GCP_DIR/gcp.env"
cat "$GCP_DIR/gcp.env"
say "sizes: serve $GCP_SERVE_CPU vCPU / $GCP_SERVE_MEMORY, the reconcile job $GCP_RECONCILE_CPU / $GCP_RECONCILE_MEMORY, the converge job $GCP_CONVERGE_CPU / $GCP_CONVERGE_MEMORY, the fake GitHub $GCP_GITHUB_CPU / $GCP_GITHUB_MEMORY"
say "the Google Cloud stand of $EPIC_ID is up at $serve_url; $scheduler_job runs $reconcile_job every 5 minutes"
