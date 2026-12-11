# The Google Cloud stand's example of long-lived roots and the scripts its
# start prints; sourced after stack-lib.sh and gcp.sh by gcp-up.sh, gcp-down.sh
# and those scripts. The example is the local stand's (roots.sh: demo/platform,
# its two pull requests, the lines printed of them); here is what differs: each
# root's state is in a bucket of the stand, its slow step asks the fake GitHub,
# since a run's container sees no file of the host, and its scripts reach the
# stand over HTTPS and with the host's gcloud.
source "$ROOT/scripts/stack-lib/gcp-running.sh"
ROOTS_ENV=SANDCASTLE_GCP_ROOTS

# The scripts (gcp_scripts): each one path that runs as it is copied, from any
# directory and shell (script_path), with the PATH (scripts_tools) and the
# gcloud configuration of the start that wrote it. Each holds the access it needs
# and mints its credentials when it runs:
# - approver-cli: the CLI (the stand's copy of the binary) as the approver, its
#   token directory its own;
# - approver-login: approver-cli's login by exchange of the approver's GitHub
#   token;
# - reconcile: one pass of the reconcile job now, waited for, as the host's
#   gcloud account;
# - comment: comment of http.sh, as one of the stand's demo accounts;
# - github-post: github_post, with the stand's credential;
# - roots-slow: arms the slow apply, with the stand's credential;
# - roots-interrupt: cancels the running apply's execution, as the host's
#   gcloud account;
# - roots-drift: changes a root outside Sandcastle, with a token of the roots
#   identity, which the host's gcloud account impersonates (gcp-up.sh's grant).
GCP_SCRIPTS="approver-cli approver-login reconcile comment github-post roots-slow roots-interrupt roots-drift"
SCRIPTS_DIR="$GCP_DIR/bin"
SCRIPTS_KEY="$EPIC_ID.$GCP_PROJECT"
ROOTS_POST="$(script_path github-post) "
# This PATH, absolute; a tool it finds as mise's shim, which knows a version
# only inside a checkout, comes first as the one this checkout's shim runs.
scripts_tools() {
  local tool found dirs=""
  for tool in tofu jq gcloud; do
    found="$(type -P "$tool")" && [[ "$(readlink -f "$found")" == */mise ]] || continue
    found="$(cd "$ROOT" && "$(readlink -f "$found")" which "$tool")" || return 1
    dirs+="${found%/*}:"
  done
  absolute_path "$dirs$PATH"
}
gcp_scripts() { # serve-url
  local name path
  path="$(scripts_tools)" && mkdir -p "$SCRIPTS_DIR" || return 1
  for name in $GCP_SCRIPTS; do
    printf '#!/usr/bin/env bash\nset -euo pipefail\nexport EPIC_ID=%q XDG_STATE_HOME=%q SANDCASTLE_GCP_TEST_PROJECT=%q PATH=%q CLOUDSDK_CONFIG=%q\nfor part in stack-lib stack-lib/gcp stack-lib/gcp-roots; do source %q/"$part.sh"; done\ngcp_stand\n%s "$@"\n' \
      "$EPIC_ID" "${XDG_STATE_HOME:-$HOME/.local/state}" "$GCP_PROJECT" "$path" \
      "${CLOUDSDK_CONFIG:-$HOME/.config/gcloud}" "$ROOT/scripts" "${name//-/_}" >"$SCRIPTS_DIR/$name" || return 1
  done
  # nothing the caller exports chooses its account or the login its hint names
  printf '#!/usr/bin/env bash\nexec env -u SANDCASTLE_TOKEN SANDCASTLE_URL=%q SANDCASTLE_TOKEN_DIR=%q SANDCASTLE_LOGIN=%q %q "$@"\n' \
    "$1" "$GCP_DIR/approver-cli-tokens" "$(script_path approver-login)" "$SCRIPTS_DIR/sandcastle" >"$SCRIPTS_DIR/approver-cli"
  for name in $GCP_SCRIPTS; do chmod u+x "$SCRIPTS_DIR/$name"; done
  link_scripts $GCP_SCRIPTS
}

# The running stand, as the scripts use it: gcp.env's values, its fake GitHub
# and the demo accounts' tokens of its own in place of the local stand's.
gcp_stand() {
  local login token
  source "$GCP_DIR/gcp.env"
  SANDCASTLE_GITHUB_URL="$SANDCASTLE_GCP_GITHUB_URL"
  ROOTS_ENTRY="?stand=$SANDCASTLE_GCP_GITHUB_CREDENTIAL"
  while read -r login token; do
    case "$login" in
      demo-agent) GITHUB_TOKEN_ALLOWED="$token" ;;
      demo-outsider) GITHUB_TOKEN_DENIED="$token" ;;
      "$APPROVER") GITHUB_TOKEN_APPROVER="$token" ;;
      "$READER") GITHUB_TOKEN_READER="$token" ;;
      "$DEMO_BOT") DEMO_BOT_TOKEN="$token" ;;
    esac
  done <"$GCP_DIR/secrets/github-tokens"
}

# What gcp-up.sh prints of it (stdout, shell-quoted KEY=value lines) before
# roots_example's lines: the approver's CLI and its login, the script of one
# pass, the roots job, the identity and the bucket of the roots' states.
gcp_roots_env() { # roots-job roots-identity roots-bucket
  printf '%s=%q\n' \
    SANDCASTLE_GCP_APPROVER_CLI "$(script_path approver-cli)" \
    SANDCASTLE_GCP_APPROVER_LOGIN "$(script_path approver-login)" \
    SANDCASTLE_GCP_RECONCILE "$(script_path reconcile)" \
    SANDCASTLE_GCP_ROOTS_JOB "$1" \
    SANDCASTLE_GCP_ROOTS_IDENTITY "$2" \
    SANDCASTLE_GCP_ROOTS_STATE_BUCKET "$3"
}

# github_api of http.sh over HTTPS: the same answer; on a /_stand/ route with
# the stand's credential, which as the token never is in the arguments.
github_api() { # method path [token] [body]
  local out auth=""
  [[ -z "${3:-}" ]] || auth="header = \"Authorization: Bearer $3\""
  [[ "$2" != /_stand/* ]] || auth="user = \"stand:$SANDCASTLE_GCP_GITHUB_CREDENTIAL\""
  out="$(printf '%s\n' "$auth" | curl -sS --max-time 30 -K - -X "$1" -H 'Content-Type: application/json' \
    -H 'Accept: application/vnd.github+json' -w '\n%{http_code}' --data-binary "${4:-}" "$SANDCASTLE_GITHUB_URL$2")" || return 1
  printf '%s\n%s' "${out##*$'\n'}" "${out%$'\n'*}"
}
# Over the Internet: a poll every 2 seconds.
pause() { sleep 2; }

# github-post: POSTs to <path> of the fake GitHub, a control of the stand, with
# its credential; an empty body says its length, or Cloud Run's front end
# answers 411.
github_post() { # path [curl argument...]
  local path="${1:?github-post: give a path of the fake GitHub}"
  shift
  (($#)) || set -- --data-binary ''
  printf 'user = "stand:%s"\n' "$SANDCASTLE_GCP_GITHUB_CREDENTIAL" |
    curl -sS --max-time 60 -K - -X POST "$@" "$SANDCASTLE_GITHUB_URL$path"
}

# reconcile: one pass of the reconcile job now, waited for.
reconcile() {
  gcloud run jobs execute "$SANDCASTLE_GCP_RECONCILE_JOB" --project="$SANDCASTLE_GCP_PROJECT" \
    --region="$SANDCASTLE_GCP_REGION" --wait >&2 || return
  echo "reconcile: one pass of $SANDCASTLE_GCP_RECONCILE_JOB ended" >&2
}

# The roots' states: the gcs backend, each root's prefix its name, in a bucket
# of the stand's own, gcp_roots_bucket of the project's number, which gcp-up.sh
# creates labelled GCP_LABEL and passes to the bootstrap as root_states
# (gcp_root_states) before it applies; it goes with the key's other buckets.
gcp_roots_bucket() { echo "$GCP_PREFIX-roots-state-$1"; } # project-number
gcp_root_states() { printf '["gs://%s/network", "gs://%s/app"]' "$1" "$1"; } # roots-bucket
root_backend() { # name
  printf '  backend "gcs" {\n    bucket = %s\n    prefix = %s\n  }' "$(q "$SANDCASTLE_GCP_ROOTS_STATE_BUCKET")" "$(q "$1")"
}

# The slow step: a second resource beside the root's own, made anew with it,
# that sleeps as long as the fake GitHub answers: its /roots-wait is a state
# document whose output `seconds` is 300 once while the slow apply is armed,
# else 0, read by the built-in terraform_remote_state. The address carries the
# id of the root's resource, unknown while a change of it is planned, so the
# read waits for the apply; an id the fake has seen disarms nothing, so a plan
# of an unchanged root takes none.
root_wait() { :; }
root_wait_beside() { # name
  cat <<HCL
data "terraform_remote_state" "wait" {
  backend = "http"
  config  = { address = "$SANDCASTLE_GCP_GITHUB_URL/roots-wait?of=\${terraform_data.$1.id}" }
}

resource "terraform_data" "wait" {
  triggers_replace = terraform_data.$1.id

  provisioner "local-exec" {
    command = "sleep \${data.terraform_remote_state.wait.outputs.seconds}"
  }
}
HCL
}
roots_arm() { # [off]
  local out armed=true
  [[ -z "${1-}" ]] || armed=false
  out="$(github_api POST /_stand/roots-slow "" "{\"armed\":$armed}")" && [[ "${out%%$'\n'*}" == 200 ]] || {
    echo "the fake GitHub at $SANDCASTLE_GITHUB_URL did not take armed=$armed of the slow apply: ${out:-no answer}" >&2
    return 1
  }
}

# demo/platform as the fake GitHub serves it: the image links each file of its
# branches (bootstrap/gcp/Dockerfile, /stand/control) to a secret of the
# stand's, GCP_ROOTS_FILES, written here into <dir> (gcp-up.sh uploads them):
# each root as it is on main and as the example's pull requests change it.
GCP_ROOTS_FILES=(roots-network roots-app roots-network-change roots-app-change)
gcp_platform() { # dir
  local root
  for root in network app; do
    root_code "$root" "$(root_text "$root")" >"$1/roots-$root" &&
      root_code "$root" "$(root_text "$root" changed)" >"$1/roots-$root-change" || return 1
  done
}

# roots-interrupt: cancels the stand's running apply runs, the executions of
# the roots job whose args begin root-apply, and takes back an armed slow
# apply. The root's state keeps its lock and the root its hold; the passes
# read the apply interrupted once the run's last renewal is 90 s old
# (engineering/gcp-recovery.md#launches-and-leases).
roots_interrupt() {
  local names name
  names="$(gcp_running "$SANDCASTLE_GCP_ROOTS_JOB" '"args":["root-apply",')" || {
    echo "roots-interrupt: could not list the executions of $SANDCASTLE_GCP_ROOTS_JOB" >&2
    return 1
  }
  [[ -n "$names" ]] || { roots_nothing_runs; return; }
  for name in $names; do
    gcloud run jobs executions cancel "$name" --project="$SANDCASTLE_GCP_PROJECT" --region="$SANDCASTLE_GCP_REGION" --quiet >&2 || {
      echo "roots-interrupt: could not cancel $name" >&2
      return 1
    }
    echo "roots-interrupt: $name is cancelled; a pass ($(script_path reconcile)) reads the apply interrupted once the run's last renewal is 90 s old" >&2
  done
  roots_arm off
}

# tofu with access to the roots' states: a token of the roots identity.
roots_tofu() {
  local token
  token="$(gcloud auth print-access-token --impersonate-service-account="$SANDCASTLE_GCP_ROOTS_IDENTITY")" && [[ -n "$token" ]] || {
    echo "gcloud gave no token of $SANDCASTLE_GCP_ROOTS_IDENTITY" >&2
    return 1
  }
  GOOGLE_OAUTH_ACCESS_TOKEN="$token" tofu "$@"
}
