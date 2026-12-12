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
# and the rest (gcp_run_env): the number of stagings, the reconcile job and its Cloud
# Scheduler job, the image and the GitHub Actions run that built it for
# this start (or that it was reused), the deployed sizes. The seeded config
# (gcp_control, the fake GitHub's control repository) stages demo/hello with
# Google Cloud's example stack, hello's build fetching the package it places
# in the source bucket (GCP_PACKAGE), the stack reading the stand's shared
# state, which it writes in a bucket of its own (gcp_shared_source) and the
# bootstrap lists as read_state; its roots are the example's
# (stack-lib/gcp-roots.sh), their states in a bucket of the stand, which the
# bootstrap lists as root_states. Once the config is approved, it opens the
# example's two pull requests and prints their lines, the scripts of the
# roots and the approver's CLI (gcp_roots_env, roots_example). It prints SANDCASTLE_GCP_APPROVE, the
# approver's step once the example's first staging waits for approval
# (gcp_approve_step). Everything it creates is named from
# GCP_PREFIX, carries GCP_LABEL from its creation (stack-lib/gcp.sh:
# ownership, the stagings, buckets, how Cloud Run starts the containers) and
# is removed by gcp-down.sh, also after a partial start. It refuses to start while gcp_foreign names a resource
# of its prefix owned by another key. Before anything, it measures the
# project's spend (under stack-up, takes stack-up's measure: gcp_stack_up)
# and refuses (exit 75, BLOCKED of stack-lib.sh, nothing made) when it is
# unknown or has reached SANDCASTLE_GCP_SPEND_LIMIT, as it does when the push
# that asks for the image is refused. Exits 2 on a bad EPIC_ID, project,
# spend limit or size, 1 when a step fails or the image's inputs have
# uncommitted changes (scripts/image-tag.sh: the image is the commit's; the
# crates' tests and examples are no inputs of it); the image is resolved
# before anything changes in the project (step 3), and a start that cannot
# have it ends there, nothing changed.
set -euo pipefail
umask 077 # the credential and the tokens are under GCP_DIR
source "$(dirname "${BASH_SOURCE[0]}")/stack-lib.sh"
source "$ROOT/scripts/stack-lib/gcp.sh"
source "$ROOT/scripts/stack-lib/gcp-roots.sh"
gcp_check
gcp_spend_check gcp-up || exit
cd "$ROOT"
tag="$(scripts/image-tag.sh)" || exit 1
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
for f in github-app-client-secret github-webhook-secret stand-credential demo-secret; do
  [[ -s "$S/$f" ]] || random >"$S/$f"
done
[[ -s "$S/github-tokens" ]] || {
  for login in demo-agent demo-outsider "$APPROVER" "$READER"; do echo "$login gho_$(random)"; done
  echo "$DEMO_BOT ghs_$(random)"
} >"$S/github-tokens"
bin="${SANDCASTLE_BIN:-}"
if [[ -z "$bin" ]]; then
  cargo build --locked -p sandcastle >&2 || die "could not build sandcastle"
  bin="$ROOT/target/debug/sandcastle"
fi
# the approver's CLI runs this copy (gcp_scripts)
mkdir -p "$SCRIPTS_DIR" && install -m 700 "$bin" "$SCRIPTS_DIR/sandcastle" || die "could not copy $bin"
if [[ ! -s "$S/github-app-public-key" ]]; then
  rm -f "$S/github-app-key"
  "$bin" app-key --data "$S" >"$S/github-app-public-key.partial" || die "could not make the App's key"
  mv "$S/github-app-public-key.partial" "$S/github-app-public-key"
fi
token_of() { awk -v l="$1" '$1 == l {print $2}' "$S/github-tokens"; }

# 3. The image of the committed inputs (its tag, image-tag.sh: a commit of
# the crates' tests or examples alone keeps it), the same for every stand,
# resolved before anything changes in the project: the instance's
# repository holds it from an earlier start, or GitHub Actions
# builds it (.github/workflows/image.yml) to GHCR, from where step 5 copies
# it by its digest. A tag GHCR lacks is asked for (HEAD pushed to
# stand/<tag>), unless stack-build.sh asked for it ahead and its build still
# runs (or gh does not see it), and waited for. A push refused, or a branch
# stand/<tag> whose build ended with no image, stops the start here, nothing
# changed in the project.
j() { json_string "$1"; }
repo="$GCP_REGION-docker.pkg.dev/$GCP_PROJECT/$GCP_PREFIX-instance" # bootstrap/gcp's instance_repository
stop() { say "$*; nothing was changed in $GCP_PROJECT"; exit "${STOP:-1}"; }
digest() { gcloud artifacts docker images describe "$repo/sandcastle:$tag" "${P[@]}" --format='value(image_summary.digest)' 2>/dev/null; }
# crane speaks to Artifact Registry with the host's token, minted at each
# call (a copy may follow the wait for GitHub Actions), its config the
# key's, and to ghcr anonymously.
crane_() {
  gcp_token && mkdir -p "$GCP_DIR/docker" &&
    printf '{"auths":{%s:{"auth":"%s"}}}' "$(j "${repo%%/*}")" "$(printf 'oauth2accesstoken:%s' "$GOOGLE_OAUTH_ACCESS_TOKEN" | base64 -w0)" \
      >"$GCP_DIR/docker/config.json" && DOCKER_CONFIG="$GCP_DIR/docker" crane "$@"
}
# The digest of GHCR:<tag> (stdout); 1 while ghcr lacks the tag, 2 (said)
# when ghcr refuses the read.
ghcr_digest() {
  crane_ digest "$GHCR:$tag" 2>"$GCP_DIR/ghcr.err" && return
  ! grep -q MANIFEST_UNKNOWN "$GCP_DIR/ghcr.err" || return 1
  say "ghcr refused to read $GHCR:$tag anonymously: the package must be public ($GHCR_SETTINGS): $(tr '\n' ' ' <"$GCP_DIR/ghcr.err")"
  return 2
}
# The status and URL of the last Actions run of the image's build on
# stand/<tag>, as gh lists them; nothing when gh finds none (or fails).
image_run() {
  gh run list -R "$GHCR_REPO" --workflow image.yml --branch "stand/$tag" --limit 1 --json status,url \
    --jq '.[0] // empty | "\(.status) \(.url)"' 2>/dev/null || true
}
# What makes GHCR:<tag> appear once its branch stand/<tag> is there.
remedy() { echo "rerun the image workflow's build on stand/$tag (gh run rerun) or dispatch it at that ref (gh workflow run image.yml -R $GHCR_REPO --ref stand/$tag), or publish $GHCR:$tag"; }
# Asks GitHub Actions for the image: HEAD goes to stand/<tag> of origin, never
# forced (the name is its inputs', so a branch of that name holds them). A
# branch already there is the ask of an earlier start or of stack-build.sh:
# waited for while its build is queued or runs, or while gh finds no run (a
# stand's start may have no credential for gh: GHCR_WAIT bounds the wait),
# else it is stale.
ask_image() {
  if git ls-remote --exit-code origin "refs/heads/stand/$tag" >/dev/null; then
    local run
    run="$(image_run)"
    case "${run%% *}" in
      "") say "stand/$tag of origin is there, its build not found: $GHCR:$tag is waited for" && return ;;
      queued | in_progress | waiting | pending | requested) build_id="${run#* }" && say "its build: $build_id" && return ;;
    esac
    stop "the branch stand/$tag of origin exists, but $GHCR:$tag is not published (the last build of the image workflow there: ${run:-none found}): $(remedy)"
  fi
  say "building $GHCR:$tag on GitHub Actions: HEAD goes to stand/$tag of origin"
  git push origin "HEAD:refs/heads/stand/$tag" >&2 ||
    STOP=$BLOCKED stop "could not push HEAD to stand/$tag of origin: give git a credential whose push of stand/** to $GHCR_REPO triggers GitHub Actions (a user's token with write access to $GHCR_REPO; a workflow's GITHUB_TOKEN triggers no workflow)"
}
# Whether ghcr holds the tag now (its digest in g); says the Actions run
# building it once gh finds it (build_id: its URL; without gh, none).
ghcr_built() {
  if [[ -z "$build_id" ]]; then
    build_id="$(image_run)" && build_id="${build_id#* }"
    [[ -z "$build_id" ]] || say "its build: $build_id"
  fi
  g="$(ghcr_digest)" && return
  (($? == 1)) || stop "could not read $GHCR:$tag"
  return 1
}
built=reused build_id=unknown waited=unknown g=""
if ! d="$(digest)" || [[ -z "$d" ]]; then
  d="" code=0
  g="$(ghcr_digest)" || code=$?
  ((code != 2)) || stop "could not read $GHCR:$tag"
  if ((code == 1)); then
    build_id="" start=$SECONDS
    ask_image
    GCP_RETRY_PAUSE=30 gcp_retry "$GHCR_WAIT" ghcr_built ||
      stop "$GHCR:$tag did not appear within $((GHCR_WAIT / 2)) minutes; its build: ${build_id:-not found (gh run list -R $GHCR_REPO --workflow image.yml --branch stand/$tag)}: $(remedy)"
    built=built waited="$((SECONDS - start))s"
  fi
fi

# 4. The bootstrap's first step (image null), its state and data under GCP_DIR.
number="$(gcloud projects describe "$GCP_PROJECT" --format='value(projectNumber)')" && [[ -n "$number" ]] ||
  die "could not read the number of $GCP_PROJECT"
GITHUB="$GCP_PREFIX-github"
github_url="https://$GITHUB-$number.$GCP_REGION.run.app"
M="$GCP_DIR/module"
mkdir -p "$M"
cp bootstrap/gcp/*.tf "$M/"
# The stand's env secret (gcp.sh: GCP_ENV_SECRET), an adopter's secret of the
# project the bootstrap grants (env_secrets), and its shared state below
# (read_state), so both exist before it applies: Secret Manager and Cloud
# Storage enabled first (on a new project the bootstrap's apply would enable
# them only after), and a secret of that name written only when it is this
# key's (step 1 saw none of another while the API was off).
gcloud services enable secretmanager.googleapis.com storage.googleapis.com "${P[@]}" >&2 ||
  die "could not enable Secret Manager and Cloud Storage in $GCP_PROJECT"
if ! owner="$(gcloud secrets describe "$GCP_ENV_SECRET" "${P[@]}" --format="value(labels.$KEY)" 2>/dev/null)"; then
  gcloud secrets create "$GCP_ENV_SECRET" "${P[@]}" --replication-policy=automatic --labels="$KEY=$EPIC_ID" >&2 ||
    die "could not create the secret $GCP_ENV_SECRET"
  owner="$EPIC_ID"
fi
[[ "$owner" == "$EPIC_ID" ]] ||
  die "the secret $GCP_ENV_SECRET of $GCP_PROJECT is not $EPIC_ID's (its $KEY label: ${owner:-none}); nothing written to it"
gcloud secrets versions add "$GCP_ENV_SECRET" "${P[@]}" --data-file="$S/demo-secret" >&2 ||
  die "could not write the secret $GCP_ENV_SECRET"
# A bucket of the stand's own, outside the bootstrap's state, labelled with
# the key from its creation; one of that name labelled otherwise stops the
# start, nothing written to it.
own_bucket() { # name
  local owner
  if ! owner="$(gcloud storage buckets describe "gs://$1" "${P[@]}" --format="value(labels.$KEY)" 2>/dev/null)"; then
    gcloud storage buckets create "gs://$1" "${P[@]}" --location="$GCP_REGION" --uniform-bucket-level-access \
      --public-access-prevention --soft-delete-duration=0 --labels="$KEY=$EPIC_ID" >&2 || die "could not create the bucket $1"
    owner="$EPIC_ID"
  fi
  [[ "$owner" == "$EPIC_ID" ]] ||
    die "the bucket $1 of $GCP_PROJECT is not $EPIC_ID's (its $KEY label: ${owner:-none}); nothing written to it"
}
# The stand's shared state (gcp.sh: gcp_shared_source), which the
# bootstrap grants serve and the deployer read on (read_state), so it
# exists before it applies: a bucket of its own, its object written anew,
# only in a bucket of this key's (step 1 saw none of another while Cloud
# Storage was off).
shared_bucket="$(gcp_shared_bucket "$number")"
shared="$(gcp_shared_source "$number")"
own_bucket "$shared_bucket"
shared_state_json >"$S/shared-state" && gcloud storage cp "$S/shared-state" "$shared/default.tfstate" "${P[@]}" >&2 ||
  die "could not write the shared state $shared"
# The long-lived roots' states (gcp-roots.sh: gcp_roots_bucket), which the
# bootstrap opens to the roots identity (root_states), so it exists before too.
SANDCASTLE_GCP_ROOTS_STATE_BUCKET="$(gcp_roots_bucket "$number")"
own_bucket "$SANDCASTLE_GCP_ROOTS_STATE_BUCKET"
cat >"$GCP_DIR/stand.tfvars.json" <<JSON
{"project": $(j "$GCP_PROJECT"), "region": $(j "$GCP_REGION"), "prefix": $(j "$GCP_PREFIX"),
 "labels": {$(j "$KEY"): $(j "$EPIC_ID")},
 "image_builder": {"kind": "cloud_build"},
 "github_url": $(j "$github_url"), "github_web": $(j "$github_url"),
 "github_client_id": $(j "$APP_CLIENT_ID"), "github_bot": $(j "$BOT_LOGIN"),
 "clients": [{"id": $(j "$DEMO_CLIENT"), "name": "Sandcastle demo client", "redirect_uris": [$(j "$(redirect_uri "$github_url")")]}],
 "control_repo": $(j "$CONTROL_REPO"), "control_path": $(j "$CONTROL_PATH"), "approvers": $(j "$APPROVER"),
 "github_app_id": $(j "$APP_ID"), "github_app_key": $(j "$(cat "$S/github-app-key")"),
 "github_app_client_secret": $(j "$(cat "$S/github-app-client-secret")"),
 "github_webhook_secret": $(j "$(cat "$S/github-webhook-secret")"),
 "env_secrets": [$(j "$GCP_ENV_SECRET")], "read_state": [$(j "$shared")],
 "root_states": $(gcp_root_states "$SANDCASTLE_GCP_ROOTS_STATE_BUCKET")$(gcp_size_vars)}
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
serve_url="$(out public_url)" && [[ "$(out instance_repository)" == "$repo" ]] &&
  deployer="$(out deployer_account)" && store="$(out store_bucket)" &&
  app_key_secret="$(out app_key_secret)" && runtime="$(out runtime_account)" && state="$(out state_bucket)" &&
  images="$(out images_repository)" && job="$(out converge_job)" && reconcile_job="$(out reconcile_job)" &&
  scheduler_job="$(out scheduler_job)" && source_bucket="$(out source_bucket)" &&
  roots_job="$(out roots_job)" && roots_account="$(out roots_account)" || die "could not read the bootstrap's outputs"
# The stand's package (gcp.sh: GCP_PACKAGE), placed in the source bucket the
# bootstrap made, which the builder reads; it goes with the bucket.
[[ -s "$S/package" ]] || random >"$S/package"
gcloud storage cp "$S/package" "gs://$source_bucket/$GCP_PACKAGE" "${P[@]}" >&2 ||
  die "could not place the package in $source_bucket"
# the module's sizes (GCP_<SIZE>, gcp_run_env), the fake GitHub's the stand's
for size in "${GCP_SIZES[@]:0:8}"; do
  value="$(out "${size,,}")" || die "could not read the bootstrap's output ${size,,}"
  printf -v "GCP_$size" %s "$value"
done

# 5. The image, copied from ghcr by the digest step 3 resolved into the
# instance's repository (which Cloud Run pulls from) once the bootstrap made it.
if [[ -z "$d" ]]; then
  crane_ copy "$GHCR@$g" "$repo/sandcastle:$tag" >&2 || die "could not copy $GHCR@$g into $repo"
  d="$(digest)" && [[ -n "$d" ]] || die "no digest of $repo/sandcastle:$tag"
fi
image="$repo/sandcastle@$d"
say "the image $image ($GHCR:$tag) was $built; its build: $build_id, waited for $waited"

# 6. The fake GitHub on Cloud Run, outside the bootstrap's state: its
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
# The control repository's configs, each stand's own, are its secrets
# control (branch main) and control-two-installations (the image links the
# fake's /stand/control to them).
gcp_control "$runtime" "$source_bucket" "$shared" >"$S/control" &&
  gcp_control_two_installations "$runtime" "$source_bucket" "$shared" >"$S/control-two-installations" ||
  die "could not write the control repository's configs"
# The roots example's repository, whose code names this stand's bucket and
# fake GitHub, comes the same way (gcp-roots.sh: gcp_platform).
SANDCASTLE_GCP_GITHUB_URL="$github_url"
gcp_platform "$S" || die "could not write the code of $PLATFORM_REPO"
SECRETS=(stand-credential github-tokens github-app-public-key control control-two-installations "${GCP_ROOTS_FILES[@]}")
for f in "${SECRETS[@]}"; do
  gcloud secrets describe "$GCP_PREFIX-$f" "${P[@]}" >/dev/null 2>&1 ||
    gcloud secrets create "$GCP_PREFIX-$f" "${P[@]}" --replication-policy=automatic --labels="$KEY=$EPIC_ID" >&2 &&
    gcloud secrets versions add "$GCP_PREFIX-$f" "${P[@]}" --data-file="$S/$f" >&2 || die "could not write the secret $GCP_PREFIX-$f"
done
SECRETS+=(github-app-client-secret github-webhook-secret) # the bootstrap's
github_state="$GITHUB-state-$number"
own_bucket "$github_state"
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
      # a new revision, which reads the control and the roots' code again, when they change
      labels: {$KEY: $(j "$EPIC_ID"), sandcastle-control: $(j "$(cat "$S/control" "$S/control-two-installations" "${GCP_ROOTS_FILES[@]/#/$S/}" | sha256sum | cut -c1-16)")}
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

# 7. The bootstrap's second step: serve and the converge job by digest.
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

# 8. The seeded config approved by the approver, then demo-agent's token.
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

# 9. The stand's own grants: its gcloud account impersonates the converge
# identity (the attempt commands) and the roots identity (roots-drift); each
# goes with that account.
me="$(gcloud config get account)" && [[ -n "$me" ]] || die "gcloud names no account"
member="user:$me"
[[ "$me" != *.gserviceaccount.com ]] || member="serviceAccount:$me"
for identity in "$deployer" "$roots_account"; do
  gcp_retry 6 gcloud iam service-accounts add-iam-policy-binding "$identity" "${P[@]}" --member="$member" \
    --role=roles/iam.serviceAccountTokenCreator --condition=None >/dev/null || die "could not let $me act as $identity"
done
# they run as it once the grant has propagated (a minute or two)
for identity in "$deployer" "$roots_account"; do
  gcp_retry 18 gcloud auth print-access-token --impersonate-service-account="$identity" >/dev/null 2>&1 ||
    die "$me cannot act as $identity yet"
done

# 10. What it prints, once the example's pull requests are open, each with the
# reply that shows its approval id (within 3 minutes). The config is approved
# here whatever SANDCASTLE_UNAPPROVED says to the local stand.
gcp_scripts "$serve_url" || die "could not write the stand's scripts"
gcp_env "$serve_url" "$github_url" "$(cat "$S/stand-credential")" "$(token_of demo-agent)" "$agent_token" \
  "$(token_of "$APPROVER")" "$approver_token" "$deployer" "$store" "$app_key_secret" "$state" "$images" "$job" >"$GCP_DIR/gcp.env" &&
  gcp_spend_env >>"$GCP_DIR/gcp.env" &&
  gcp_run_env "$reconcile_job" "$scheduler_job" "$image" "$built" "$build_id" "$waited" >>"$GCP_DIR/gcp.env" &&
  gcp_roots_env "$roots_job" "$roots_account" "$SANDCASTLE_GCP_ROOTS_STATE_BUCKET" >>"$GCP_DIR/gcp.env" ||
  die "could not write $GCP_DIR/gcp.env"
gcp_stand
UNAPPROVED="" deadline=$((SECONDS + 180))
roots="$(roots_example "$github_url")" || die "the roots' example did not start"
echo "$roots" >>"$GCP_DIR/gcp.env"
cat "$GCP_DIR/gcp.env"
say "sizes: serve $GCP_SERVE_CPU vCPU / $GCP_SERVE_MEMORY, the reconcile job $GCP_RECONCILE_CPU / $GCP_RECONCILE_MEMORY, the converge job $GCP_CONVERGE_CPU / $GCP_CONVERGE_MEMORY, the roots job $GCP_ROOTS_CPU / $GCP_ROOTS_MEMORY, the fake GitHub $GCP_GITHUB_CPU / $GCP_GITHUB_MEMORY"
say "the Google Cloud stand of $EPIC_ID is up at $serve_url; $scheduler_job runs $reconcile_job every 5 minutes"
say "once the example's first staging waits for approval (awaiting_approval), $APPROVER approves it, <id> its approval.id: $(gcp_approve_step "$serve_url")"
