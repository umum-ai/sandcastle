# The Google Cloud stand of EPIC_ID in the project SANDCASTLE_GCP_TEST_PROJECT,
# shared by stack-up.sh, gcp-up.sh and gcp-down.sh; sourced after
# stack-lib.sh (which checks EPIC_ID). Two keys run side by side in one
# project: everything the stand creates there is named from GCP_PREFIX (a
# name starts with it; a bucket's may carry a suffix of its own after it).
#
# Ownership is the exact key, never the prefix alone: the prefix holds 32
# bits of the key, and two keys may share it (000117ba and 0001a58b both
# give sc-e4edd498). What the stand creates carries GCP_LABEL from its
# creation: as a label where the kind takes labels (Cloud Run services and
# jobs, buckets, Artifact Registry repositories, secrets), as its
# description where it takes none (service accounts, Cloud Scheduler jobs,
# the instance's tag key: the description `sandcastle-stand=<key>` is
# reserved for it, so that the
# instance's scheduled reconcile goes with its key). A binding is owned
# through an owned resource: a project binding by its member, an owned
# service account (removed before the account, and as its deleted: form
# after); a binding on an owned resource, the stand's Token Creator grant on
# the converge identity among them, with that resource. gcp-down.sh removes
# only what gcp_owned selects, also after a partial start; gcp-up.sh refuses
# to start (exit 1) while gcp_foreign names anything.
#
# Buckets: every bucket of a stand is created by bootstrap/gcp (the Store's,
# the state's and the stagings' build sources'), but the fake GitHub's
# state, the shared state and the long-lived roots' states (gcp-up.sh),
# each with soft delete off from its creation
# (soft_delete_policy.retention_duration_seconds = 0, --soft-delete-duration=0),
# so that no object of the stand outlives its removal as a soft-deleted one.
#
# The stagings: what the instance's stagings make lies in the key's own
# resources (their IaC states and locks in the state bucket, their build
# sources in the source bucket, their images in the images repository), but
# their Cloud Run services: the example stack (demo/infra-gcp, seeded by
# gcp_control) names each <prefix>-<staging>-<service> and labels it with
# the config's labels (GCP_LABEL among them) beside sandcastle=<staging> and
# sandcastle-instance=<prefix>, so that gcp_owned selects it as it does the
# stand's own.
GCP_PROJECT="${SANDCASTLE_GCP_TEST_PROJECT:-}"
GCP_REGION=europe-west1
# 8 hex of SHA-256 of the key: short enough for every kind's name limit (a
# service account id takes 30 characters), whatever EPIC_ID's length.
GCP_PREFIX="sc-$(printf %s "$EPIC_ID" | sha256sum | cut -c1-8)"
GCP_LABEL="sandcastle-stand=$EPIC_ID"
# The stand's local state (the bootstrap's state and variables, the fake
# GitHub's credential and demo tokens, gcp.env, stack-up.log), keyed by the
# project and the key: a run in another project never reuses or removes it.
# Apart from the local stand's STACK_DIR, which a local teardown removes.
GCP_DIR="${XDG_STATE_HOME:-$HOME/.local/state}/sandcastle/gcp/$GCP_PROJECT/$EPIC_ID"
# The sandcastle image's repository on ghcr, the packages of the GitHub
# repository GHCR_REPO (.github/workflows/image.yml builds it), read
# anonymously: its package must be public (GHCR_SETTINGS). gcp-up.sh waits
# for a build GHCR_WAIT tries, 30 s apart.
GHCR_REPO=umum-ai/sandcastle
GHCR="ghcr.io/$GHCR_REPO"
GHCR_SETTINGS="https://github.com/orgs/${GHCR_REPO%/*}/packages/container/${GHCR_REPO#*/}/settings"
GHCR_WAIT=40
# Asks GitHub Actions for the image <tag>: HEAD goes to the branch
# stand/<tag> of origin, whose push builds it. Never forced: the name is its
# inputs', so a branch of that name holds them already.
gcp_image_ask() {
  git ls-remote --exit-code origin "refs/heads/stand/$1" >/dev/null ||
    git push origin "HEAD:refs/heads/stand/$1" >&2
}
# The stand's number of live stagings (its config's limits.stagings):
# SANDCASTLE_GCP_STAGINGS when set (the stack-up entry of t3.json sets 10),
# else the local stand's STAGINGS (stack-lib.sh); its TTL and expiry interval
# are the local stand's, the product's defaults unless set (decision 21: no
# timer of the stand is tuned for a walk). gcp_check checks them. gcp.env
# prints the number under that name, so a second gcp-up.sh run where gcp.env
# is sourced starts the same config.
STAGINGS="${SANDCASTLE_GCP_STAGINGS-$STAGINGS}"

# The sizes the stand deploys, each SANDCASTLE_GCP_<SIZE> of GCP_SIZES when
# set, as Cloud Run takes them (a CPU such as 1, 2 or 1000m; a memory such as
# 512Mi or 1Gi): those of serve, the reconcile job, the converge job and the
# roots job are bootstrap/gcp's variables <size> (lowercase; gcp-up.sh passes
# only those set, the module's defaults are 1 vCPU / 512Mi, 1 / 512Mi, 1 /
# 1Gi, and the converge job's for the roots job), the
# fake GitHub's are the stand's own (default 1 vCPU / 512Mi). The stand sets
# the roots job to 1 vCPU / 512Mi: its roots have no provider. gcp-up.sh
# prints each deployed size under the same name.
GCP_SIZES=(SERVE_CPU SERVE_MEMORY RECONCILE_CPU RECONCILE_MEMORY CONVERGE_CPU CONVERGE_MEMORY ROOTS_CPU ROOTS_MEMORY GITHUB_CPU GITHUB_MEMORY)
SANDCASTLE_GCP_ROOTS_CPU="${SANDCASTLE_GCP_ROOTS_CPU-1}"
SANDCASTLE_GCP_ROOTS_MEMORY="${SANDCASTLE_GCP_ROOTS_MEMORY-512Mi}"
GCP_GITHUB_CPU="${SANDCASTLE_GCP_GITHUB_CPU-1}"
GCP_GITHUB_MEMORY="${SANDCASTLE_GCP_GITHUB_MEMORY-512Mi}"

# Checks the form of each SANDCASTLE_GCP_<SIZE> that is set (exit code 2 on
# a malformed one); whether Cloud Run supports a size, and with the other,
# it checks when it deploys it (a failed step of gcp-up.sh).
gcp_sizes_check() {
  local size v re
  for size in "${GCP_SIZES[@]}"; do
    v="SANDCASTLE_GCP_$size"
    [[ -v "$v" ]] || continue
    re='^[0-9]+(Mi|Gi)$'
    [[ "$size" != *_CPU ]] || re='^([0-9]+(\.[0-9]+)?|[0-9]+m)$'
    [[ "${!v}" =~ $re ]] || {
      echo "$v must be a CPU such as 1 or 1000m, or a memory such as 512Mi or 1Gi: '${!v}'" >&2
      return 2
    }
  done
}

# The overrides of bootstrap/gcp's sizes (stdout): `, "<size>": "<value>"`
# for each SANDCASTLE_GCP_<SIZE> set but the fake GitHub's, to close the
# stand's tfvars.
gcp_size_vars() {
  local size v
  for size in "${GCP_SIZES[@]}"; do
    v="SANDCASTLE_GCP_$size"
    [[ "$size" == GITHUB_* || ! -v "$v" ]] || printf ', "%s": %s' "${size,,}" "$(json_string "${!v}")"
  done
}

# How Cloud Run starts the stand's containers, both of the sandcastle image
# (it sets no USER: its process is root, the owner of the mounted files).
# Each secret file <file> (the names of sandcastle-local's secrets.rs, and
# the fake GitHub's below) is the Secret Manager secret $GCP_PREFIX-<file>,
# mounted as a volume of its own (Cloud Run mounts no two at one path) at
# GCP_SECRETS/<file>, its one item at <file>, mode 0400 (default_mode 256):
# Cloud Run's default 0444 is refused by secret(), which takes only
# owner-only files. serve's data directory in the image,
# /var/lib/sandcastle/secrets, links each <file> to GCP_SECRETS/<file>/<file>,
# so that app_credentials and secret() read it as they are (the mode they
# check is the mount's, through the link). The instance settings are the
# secret $GCP_PREFIX-settings, mounted the same way at
# GCP_SECRETS/settings/settings.yaml. serve runs `sandcastle serve
# --settings /secrets/settings/settings.yaml --listen 0.0.0.0:8080`, its
# health GET /v1/health.
GCP_SECRETS=/secrets
GCP_PORT=8080
# The fake GitHub's arguments on Cloud Run (container args, one per line),
# serving demo/repos and the stand's control repository, both in its image
# at /stand/repos and /stand/control (the control repository and the roots
# example's, demo/platform, whose files on each branch link to secrets of the
# stand's, gcp-up.sh), as the local stand's github_launch
# does but for the stand's mode: its credential and the demo accounts'
# random tokens (stand-credential, github-tokens: `<login> <token>` per line),
# and its state kept in the bucket <state-bucket> across a replacement of its
# instance, every write conditional on the generation read (gcp-up.sh).
# Health: GET /repos/demo/hello.
gcp_github_args() { # serve-url state-bucket
  local s="$GCP_SECRETS"
  printf '%s\n' fake-github --listen "0.0.0.0:$GCP_PORT" \
    --repos /stand/repos --repos /stand/control \
    --client-id "$APP_CLIENT_ID" --client-secret-file "$s/github-app-client-secret/github-app-client-secret" \
    --webhook-url "$1$WEBHOOK_PATH" --webhook-secret-file "$s/github-webhook-secret/github-webhook-secret" \
    --app-id "$APP_ID" --app-public-key-file "$s/github-app-public-key/github-app-public-key" \
    --token-lifetime "$TOKEN_LIFETIME" \
    --stand-credential-file "$s/stand-credential/stand-credential" --tokens-file "$s/github-tokens/github-tokens" \
    --state-bucket "$2"
}

# The stand's env secret (config `env_secrets`, PRD §12): the Secret Manager
# secret GCP_ENV_SECRET, which gcp-up.sh creates (value random, in GCP_DIR)
# before the bootstrap and passes to it as env_secrets, so that the
# deployer may read it and serve its metadata. It starts with GCP_PREFIX, so
# that gcp_owned counts it and gcp-down.sh removes it, and with `env-`, which
# no secret of the instance (<prefix>-<file> of bootstrap/gcp's secrets.tf:
# signing-key, github-*, settings) has, so that it is never one of those. The
# example stack's variable demo_secret takes it; only a digest of it reaches
# a page.
GCP_ENV_SECRET="$GCP_PREFIX-env-demo-secret"

# The stand's private package, which the example's hello fetches at its
# build with the build secret pkg_token (builder-access-token: an access
# token of the builder, which reads the source bucket): the object
# GCP_PACKAGE of the source bucket, which gcp-up.sh places (its content
# random, made once in GCP_DIR) and which goes with the bucket
# (gcp-down.sh); its URL on Cloud Storage's JSON API, the object's name
# encoded as one path segment.
GCP_PACKAGE=stand/package.txt
gcp_package_url() { echo "https://storage.googleapis.com/storage/v1/b/$1/o/${GCP_PACKAGE//\//%2F}?alt=media"; } # source-bucket

# The stand's shared state (the config's read_state, PRD §12): the gcs
# backend's state under the prefix GCP_SHARED_PREFIX of a bucket of its
# own, gcp_shared_bucket of the project's number (Cloud Storage's names are
# global), which gcp-up.sh creates labelled GCP_LABEL from its creation,
# writes the object <prefix>/default.tfstate of (shared_state_json) and
# passes to the bootstrap as read_state before it applies; gcp-down.sh
# removes it with the key's other buckets and counts it in its inventory
# (shared-state=<count>). gcp_shared_source is the source the config and
# the bootstrap name.
GCP_SHARED_PREFIX=shared
gcp_shared_bucket() { echo "$GCP_PREFIX-shared-state-$1"; }                    # project-number
gcp_shared_source() { echo "gs://$(gcp_shared_bucket "$1")/$GCP_SHARED_PREFIX"; } # project-number

# The stand's config (stdout), the control repository's branch main:
# the service hello of demo/hello built and the asset service site of
# demo/site (its asset bundle, templated with the staging's name), deployed by
# Google Cloud's example stack (demo/infra-gcp's stack/) as the runtime
# identity, with the stand's accounts and limits; hello built with the build
# secret pkg_token, the builder's access token, and the stand's package's
# URL (gcp_package_url) as PKG_URL; the stack given the stand's shared
# state (read_state: the source gcp_shared_source); the roots of the roots
# example (roots_config), its repository in repos.
gcp_control() { # runtime-account source-bucket read-state-source
  cat <<YAML
version: 1
iac: {binary: tofu, version: 1.13.11}
allow: [demo-agent, $APPROVER, $READER]
repos: [demo/infra-gcp, demo/hello, demo/site, $PLATFORM_REPO]
env:
  TF_VAR_instance: $(q "$GCP_PREFIX")
  TF_VAR_project: $(q "$GCP_PROJECT")
  TF_VAR_region: $(q "$GCP_REGION")
  TF_VAR_service_account: $(q "$1")
  TF_VAR_labels: $(q "{\"${GCP_LABEL%%=*}\" = \"$EPIC_ID\"}")
env_secrets: {TF_VAR_demo_secret: $GCP_ENV_SECRET}
build_secrets: {pkg_token: builder-access-token}
read_state: [$(q "$3")]
stack: {repo: demo/infra-gcp, path: stack}
services:
  hello: {repo: demo/hello, build: {dockerfile: Dockerfile, args: {PKG_URL: $(q "$(gcp_package_url "$2")")}, secrets: [pkg_token]}}
  site: {repo: demo/site, build: {dockerfile: Dockerfile, target: assets, output: assets, args: {STAGING: "{name}"}}}
limits: {ttl: $(q "$TTL"), expiry_interval: $(q "$EXPIRY_INTERVAL"), stagings: $STAGINGS}
YAML
  roots_config
}

# The same config reading demo-second/hello too, the repository of the fake
# App's second installation (stdout): the control repository's branch
# two-installations, which approve-config refuses (its repositories span two
# installations) once a walk made it the default branch.
gcp_control_two_installations() { # runtime-account source-bucket read-state-source
  gcp_control "$1" "$2" "$3" | sed 's|^\(repos: .*\)\]$|\1, demo-second/hello]|'
}

# Of `<name>\t<owner>` lines of one kind of GCP_KINDS (gcp_list: gcloud's
# value(name, labels…) or, for the schedules, the tag keys and the
# accounts, which take no labels, value(name, description) (the log views too); a name may be a full resource path, its
# last segment is matched), the names of the prefix owned by this key (the
# owner exactly EPIC_ID as a label value, exactly GCP_LABEL as a
# description), and those of the prefix owned by any other or none.
gcp_owner() { if [[ " schedules tags views accounts " == *" $1 "* ]]; then echo "$GCP_LABEL"; else echo "$EPIC_ID"; fi; }
gcp_owned() { awk -F'\t' -v p="$GCP_PREFIX" -v o="$(gcp_owner "$1")" '{n = split($1, s, "/")} index(s[n], p) == 1 && ($2 "") == o {print $1}'; } # kind
gcp_foreign() { awk -F'\t' -v p="$GCP_PREFIX" -v o="$(gcp_owner "$1")" '{n = split($1, s, "/")} index(s[n], p) == 1 && ($2 "") != o {print $1}'; } # kind

# Exports GOOGLE_OAUTH_ACCESS_TOKEN newly from the host's gcloud (what
# tofu's google provider, sandcastle-gcp, crane and the spend read): a step
# that may outlast a token (the wait for the image, an apply) calls it right before its use,
# since gcloud hands back its cached token, which may have minutes left.
gcp_token() {
  GOOGLE_OAUTH_ACCESS_TOKEN="$(gcloud auth print-access-token)" && [[ -n "$GOOGLE_OAUTH_ACCESS_TOKEN" ]] || {
    echo "gcloud gave no access token: run gcloud auth login" >&2
    return 1
  }
  export GOOGLE_OAUTH_ACCESS_TOKEN
}

# Checks the project and the tools, and exports the token (gcp_token).
gcp_check() {
  local tool
  [[ "$GCP_PROJECT" =~ ^[a-z][a-z0-9-]{4,28}[a-z0-9]$ ]] || {
    echo "SANDCASTLE_GCP_TEST_PROJECT must name a Google Cloud project: '$GCP_PROJECT'" >&2
    return 2
  }
  gcp_spend_limit_check || return
  gcp_sizes_check || return
  check_limits || return
  for tool in gcloud tofu crane; do
    command -v "$tool" >/dev/null || { echo "$tool is not on PATH" >&2; return 1; }
  done
  gcp_token
}

# The command of one attempt as the converge identity (gcloud impersonating
# it, by the Token Creator grant gcp-up.sh gives the stand's account): a
# write of an object at a path of the Store's bucket, or a read of the App
# key's secret.
gcp_write_as() { # converge-identity bucket path
  printf 'printf attempt | gcloud storage cp - gs://%s/%s --impersonate-service-account=%s' "$2" "$3" "$1"
}
gcp_read_as() { # converge-identity secret
  printf 'gcloud secrets versions access latest --secret=%s --project=%s --impersonate-service-account=%s' "$2" "$GCP_PROJECT" "$1"
}

# What gcp-up.sh prints (stdout, one shell-quoted KEY=value per line,
# `eval`-able), after stack-up's lines of the local stand. The ATTEMPT_*
# values are commands, run as `eval "$SANDCASTLE_GCP_ATTEMPT_TRUST"`: TRUST,
# CONFIG (a write under trust/ and config/ of the Store's bucket) and APP_KEY
# (a read of the App key's secret) are refused (nonzero), STORE (a write
# under attempts/ of the same bucket) succeeds. APPROVE is the approver's
# step once the example's first staging waits for approval
# (gcp_approve_step), to copy, its <id> replaced. CREATE_APP is the local
# stand's SANDCASTLE_CREATE_APP for this stand, its browser let into the fake
# GitHub by GITHUB_PAGE first.
gcp_env() { # url github-url github-credential agent-github-token agent-token approver-github-token approver-token converge-identity store-bucket app-key-secret state-bucket images-repository converge-job
  printf '%s=%q\n' \
    SANDCASTLE_GCP_EPIC_ID "$EPIC_ID" \
    SANDCASTLE_GCP_PROJECT "$GCP_PROJECT" \
    SANDCASTLE_GCP_REGION "$GCP_REGION" \
    SANDCASTLE_GCP_PREFIX "$GCP_PREFIX" \
    SANDCASTLE_GCP_URL "$1" \
    SANDCASTLE_GCP_MCP_URL "$1/mcp" \
    SANDCASTLE_GCP_REST_URL "$1/v1" \
    SANDCASTLE_GCP_HEALTH_URL "$1/v1/health" \
    SANDCASTLE_GCP_GITHUB_URL "$2" \
    SANDCASTLE_GCP_GITHUB_CREDENTIAL "$3" \
    SANDCASTLE_GCP_GITHUB_TOKEN "$4" \
    SANDCASTLE_GCP_TOKEN "$5" \
    SANDCASTLE_GCP_APPROVER "$APPROVER" \
    SANDCASTLE_GCP_APPROVER_GITHUB_TOKEN "$6" \
    SANDCASTLE_GCP_APPROVER_TOKEN "$7" \
    SANDCASTLE_GCP_CONVERGE_IDENTITY "$8" \
    SANDCASTLE_GCP_STORE_BUCKET "$9" \
    SANDCASTLE_GCP_APP_KEY_SECRET "${10}" \
    SANDCASTLE_GCP_STATE_BUCKET "${11}" \
    SANDCASTLE_GCP_IMAGES_REPOSITORY "${12}" \
    SANDCASTLE_GCP_CONVERGE_JOB "${13}" \
    SANDCASTLE_GCP_ATTEMPT_TRUST "$(gcp_write_as "$8" "$9" trust/attempt)" \
    SANDCASTLE_GCP_ATTEMPT_CONFIG "$(gcp_write_as "$8" "$9" config/attempt)" \
    SANDCASTLE_GCP_ATTEMPT_APP_KEY "$(gcp_read_as "$8" "${10}")" \
    SANDCASTLE_GCP_ATTEMPT_STORE "$(gcp_write_as "$8" "$9" attempts/converge)" \
    SANDCASTLE_GCP_APPROVE "$(gcp_approve_step "$1")"
  # the link that lets a browser into the fake GitHub's pages (stand.rs's
  # ENTRY), quoted, not escaped as %q would: a person copies it
  printf "SANDCASTLE_GCP_GITHUB_PAGE='%s/demo/hello/issues?stand=%s'\n" "$2" "$3"
  create_app_line SANDCASTLE_GCP_CREATE_APP "$(script_path approver-cli)" "$1" "$2" --bootstrap "$GCP_DIR/created-app"
}

# The approver's step on a staging that waits for approval, REST's
# equivalent of the local stand's SANDCASTLE_APPROVE: the exact command, as
# the approver (its token SANDCASTLE_GCP_APPROVER_TOKEN), its <id> the
# result block's approval.id; the empty body's length, or Cloud Run's front
# end answers 411.
gcp_approve_step() { # url
  printf '%s' "curl -sS -X POST --data-binary '' \"$1/v1/approvals/<id>\" -H \"Authorization: Bearer \$SANDCASTLE_GCP_APPROVER_TOKEN\""
}

# The rest of what gcp-up.sh prints (stdout, after gcp_env's and the spend's
# lines of gcp_spend_env): the number of live stagings, the reconcile job and the Cloud
# Scheduler job that runs it every 5 minutes (each run's log is its job's,
# and `gcloud run jobs execute <job> --project <project> --region <region>
# --wait` runs a pass by hand), the image by
# digest and its build (SANDCASTLE_GCP_IMAGE_BUILD `built` when this start
# had GitHub Actions build it, `reused` when the instance's repository or
# ghcr held it; the URL of that Actions run and how long this start waited
# for it in seconds, e.g. 431s, each `unknown` when reused or not found),
# and each deployed size of GCP_SIZES (from GCP_<SIZE>, set by gcp-up.sh).
gcp_run_env() { # reconcile-job scheduler-job image built|reused build-url waited
  local size v
  printf '%s=%q\n' \
    SANDCASTLE_GCP_STAGINGS "$STAGINGS" \
    SANDCASTLE_GCP_RECONCILE_JOB "$1" \
    SANDCASTLE_GCP_SCHEDULER_JOB "$2" \
    SANDCASTLE_GCP_IMAGE "$3" \
    SANDCASTLE_GCP_IMAGE_BUILD "$4" \
    SANDCASTLE_GCP_IMAGE_BUILD_ID "$5" \
    SANDCASTLE_GCP_IMAGE_BUILD_DURATION "$6"
  for size in "${GCP_SIZES[@]}"; do
    v="GCP_$size"
    printf '%s=%q\n' "SANDCASTLE_GCP_$size" "${!v}"
  done
}

# stack-up's stdout with both stands: what QA needs of the local one (its
# URLs, the tokens of the allowed account and the approver, the fake
# GitHub's URL and tokens, a reconciler pass, the roots example's lines) and gcp.env but its attempt commands
# (SANDCASTLE_GCP_ATTEMPT_*, 47's walk), the identity and the key they
# try and the long SANDCASTLE_GCP_CREATE_APP, all but the roots examples' lines
# (stack-lib/roots.sh) small enough for the tail a runner
# keeps; SANDCASTLE_STACK_ENV and SANDCASTLE_GCP_ENV name the files of all
# the lines.
gcp_block() { # stack.env gcp.env
  # first, the local stand's, then this one's: what a tail too short for all
  # of it drops is in the files the rest names
  grep -E '^(# )?SANDCASTLE_ROOTS_' "$1" || true
  grep -E '^(# )?SANDCASTLE_GCP_ROOTS_' "$2" || true
  (
    source "$1"
    printf '%s=%q\n' \
      SANDCASTLE_EPIC_ID "$SANDCASTLE_EPIC_ID" \
      SANDCASTLE_URL "$SANDCASTLE_URL" \
      SANDCASTLE_MCP_URL "$SANDCASTLE_MCP_URL" \
      SANDCASTLE_REST_URL "$SANDCASTLE_REST_URL" \
      SANDCASTLE_TOKEN "$SANDCASTLE_TOKEN" \
      SANDCASTLE_APPROVER "$SANDCASTLE_APPROVER" \
      SANDCASTLE_APPROVER_TOKEN "$SANDCASTLE_APPROVER_TOKEN" \
      SANDCASTLE_GITHUB_URL "$SANDCASTLE_GITHUB_URL" \
      SANDCASTLE_GITHUB_TOKEN "$SANDCASTLE_GITHUB_TOKEN" \
      SANDCASTLE_APPROVER_GITHUB_TOKEN "$SANDCASTLE_APPROVER_GITHUB_TOKEN" \
      SANDCASTLE_APPROVE "$SANDCASTLE_APPROVE" \
      SANDCASTLE_RECONCILE "$SANDCASTLE_RECONCILE" \
      SANDCASTLE_STACK_ENV "$1" \
      SANDCASTLE_GCP_ENV "$2"
  )
  grep -Ev '^(# )?SANDCASTLE_GCP_(ATTEMPT_|ROOTS_|CONVERGE_IDENTITY=|APP_KEY_SECRET=|CREATE_APP=)' "$2"
}

# stack-up.sh's start of both stands: one measure of the spend decides for
# both before either starts (gcp_spend_check; refused, it returns BLOCKED and
# starts nothing), then <local-up...> and <gcp-up>, which takes that measure
# (_SANDCASTLE_GCP_SPEND_MEASURED) rather than measure again, so that no
# refusal can come once the local stand runs. Their logs go to
# GCP_DIR/stack-up.log, its last 40 lines to stderr on a failure.
gcp_stack_up() { # gcp-up local-up...
  local gcp_up="$1" code=0
  shift
  unset _SANDCASTLE_GCP_SPEND_MEASURED # stack-up measures for itself
  gcp_spend_check stack-up || return
  mkdir -p "$GCP_DIR"
  echo "stack-up: the logs of both stands of $EPIC_ID are in $GCP_DIR/stack-up.log" >&2
  { "$@" >/dev/null &&
    _SANDCASTLE_GCP_SPEND_MEASURED="$GCP_SPEND $GCP_SPEND_ESTIMATED $GCP_SPEND_SOURCE" "$gcp_up" >/dev/null; } \
    2>"$GCP_DIR/stack-up.log" || code=$?
  ((code == 0)) || tail -n 40 "$GCP_DIR/stack-up.log" >&2
  return "$code"
}

source "$ROOT/scripts/stack-lib/gcp-spend.sh"

# gcloud never asks: a question would hang the stand's scripts.
export CLOUDSDK_CORE_DISABLE_PROMPTS=1

# The kinds the stand creates, in the order gcp-down.sh removes them: the
# schedules (Cloud Scheduler's jobs, in the stand's region) first, so that no
# tick starts a job; then the Cloud Run jobs, so that no execution starts and
# makes a staging's service after the services are listed; the services and
# jobs before the accounts they run as and before the instance's tag key
# (`tags`, bootstrap/gcp's tags.tf: its bindings go with them), the
# accounts last.
GCP_KINDS=(schedules jobs services tags buckets repositories secrets views accounts)

# The project's enabled APIs (GCP_APIS, space-separated): a kind whose API
# is off holds nothing, and listing it would fail.
gcp_apis() {
  local apis
  apis="$(gcloud services list --enabled --project="$GCP_PROJECT" --format='value(config.name)')" || return 1
  GCP_APIS=" ${apis//$'\n'/ } "
}

# The `<name> <owner>` lines of one kind of GCP_KINDS in the project (what
# gcp_owned and gcp_foreign read), after gcp_apis; nothing while its API is off.
gcp_list() { # kind
  local api cmd key="${GCP_LABEL%%=*}"
  case "$1" in
    schedules) api=cloudscheduler cmd=(scheduler jobs list --location="$GCP_REGION" --format='value(name,description)') ;;
    services | jobs) api=run cmd=(run "$1" list --region="$GCP_REGION" --format="value(metadata.name,metadata.labels.$key)") ;;
    buckets) api=storage cmd=(storage buckets list --format="value(name,labels.$key)") ;;
    repositories) api=artifactregistry cmd=(artifacts repositories list --location="$GCP_REGION" --format="value(name,labels.$key)") ;;
    secrets) api=secretmanager cmd=(secrets list --format="value(name,labels.$key)") ;;
    tags) api=cloudresourcemanager cmd=(resource-manager tags keys list --parent="projects/$GCP_PROJECT" --format='value(shortName,description)') ;;
    views) api=logging cmd=(logging views list --bucket=_Default --location=global --format='value(name,description)') ;;
    accounts) api=iam cmd=(iam service-accounts list --format='value(email,description)') ;;
    *) return 2 ;;
  esac
  [[ "$GCP_APIS" == *" $api.googleapis.com "* ]] || return 0
  gcloud "${cmd[@]}" --project="$GCP_PROJECT"
}

# Runs a command until it succeeds, at most <tries> times GCP_RETRY_PAUSE
# (10) seconds apart: what IAM, a new API or a new Cloud Run revision take to
# propagate.
gcp_retry() { # tries command...
  local n="$1"
  shift
  until "$@"; do
    ((--n > 0)) || return 1
    sleep "${GCP_RETRY_PAUSE:-10}"
  done
}
