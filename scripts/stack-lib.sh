# Shared by stack-up.sh and stack-down.sh: everything an instance owns lives
# under its EPIC_ID (default: "default" when unset; an empty value is refused).
EPIC_ID="${EPIC_ID-default}"
if [[ ! "$EPIC_ID" =~ ^[a-z0-9][a-z0-9-]{0,39}$ ]]; then
  echo "EPIC_ID must match [a-z0-9][a-z0-9-]{0,39}: '$EPIC_ID'" >&2
  exit 2
fi
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# The exit of a stand's script that lacks what no code of this repository
# gives (a credential, a budget): the program that started it asks the owner
# and builds nothing again, where any other failure is taken as the work's.
BLOCKED=75
STACK_DIR="${XDG_STATE_HOME:-$HOME/.local/state}/sandcastle/stacks/$EPIC_ID"
INSTANCE_LABEL="sandcastle-instance=$EPIC_ID"
# This instance's copy of the binary; every serve/converge runs from it.
BIN="$STACK_DIR/bin/sandcastle"
# The command line of a process running exactly that binary.
BIN_RE="^$(printf %s "$BIN" | sed 's/[][\.*^$+?(){}|]/\\&/g')( |\$)"

# When a process started (one line), or nothing: with its pid, its identity.
# A zombie (dead, its parent has not reaped it yet) has ended: nothing.
started() {
  local s
  s="$(ps -o stat= -o lstart= -p "$1" 2>/dev/null | xargs)" || true
  [[ -z "$s" || "$s" == Z* ]] || echo "${s#* }"
}

# The step of every polling loop; a test replaces it so that it never sleeps.
pause() { sleep 0.2; }

# The stand's limits (PRD §12): durations such as 72h, 2m, 30s, and the number
# of live stagings. The defaults apply only when unset: an empty value reaches
# check_limits and is refused.
TTL="${SANDCASTLE_TTL-72h}"
EXPIRY_INTERVAL="${SANDCASTLE_EXPIRY_INTERVAL-5m}"
STAGINGS="${SANDCASTLE_STAGINGS-6}"
# SANDCASTLE_UNAPPROVED=1: a fresh start approves no config (fresh_env); unset
# or empty: it approves the first one. Checked with the limits.
UNAPPROVED="${SANDCASTLE_UNAPPROVED:-}"
check_limits() {
  local v
  [[ "$UNAPPROVED" == "" || "$UNAPPROVED" == 1 ]] || {
    echo "SANDCASTLE_UNAPPROVED must be 1 or unset: '$UNAPPROVED'" >&2
    return 2
  }
  [[ "$STAGINGS" =~ ^[1-9][0-9]{0,8}$ ]] || {
    echo "SANDCASTLE_STAGINGS must be a positive whole number such as 3: '$STAGINGS'" >&2
    return 2
  }
  for v in "$TTL" "$EXPIRY_INTERVAL"; do
    [[ "$v" =~ ^([0-9]+(ms|s|m|h))+$ && "$v" =~ [1-9] ]] || {
      echo "SANDCASTLE_TTL and SANDCASTLE_EXPIRY_INTERVAL must be nonzero durations such as 2m or 30s: '$v'" >&2
      return 2
    }
  done
}

# YAML double-quoted scalar, so a path keeps any character.
q() { local s="${1//\\/\\\\}"; s="${s//\"/\\\"}"; s="${s//$'\n'/\\n}"; printf '"%s"' "${s//$'\t'/\\t}"; }

# The instance's URL for serve's port: what settings.yaml names as public_url
# (the issuer and audience of its tokens), where serve listens (serve_fresh)
# and what stack_env prints, so the three agree.
instance_url() { echo "http://127.0.0.1:$1"; }

# The fake GitHub's demo accounts' tokens (USERS of
# `sandcastle_local::fake_github`): demo-agent's, which the stand allows,
# and demo-outsider's,
# which it does not. They are the stand's own: stack.env and the helpers
# print them, settings.yaml, the control repository and the data directory never hold them.
GITHUB_TOKEN_ALLOWED=gho_fake_demo_agent_0123456789abcdef
GITHUB_TOKEN_DENIED=gho_fake_demo_outsider_0123456789abc
# The stand's human approver: in allow and the one approver, which serve
# reads from its environment (APPROVERS_VAR, set by serve_start), never from
# settings.yaml or the config; demo-agent stays an agent, no approver. Its GitHub token is
# the fake GitHub's, as the two above.
APPROVER=demo-approver
GITHUB_TOKEN_APPROVER=gho_fake_demo_approver_0123456789abc
# The account in allow without write access to the demo repository of the
# issues (ISSUE_REPO): its commands by comment are refused.
READER=demo-reader
GITHUB_TOKEN_READER=gho_fake_demo_reader_0123456789abcde
APPROVERS_VAR=SANDCASTLE_APPROVERS
# The fake GitHub's file of default branches (`<owner>/<repo> <branch>` per
# line, read at every request; none: main), which stack_change writes: it
# lives with the stand, through restarts of the fake GitHub.
DEFAULT_BRANCHES="$STACK_DIR/default-branches"

# The stand's GitHub App, the fake GitHub's: its client id, and the file of
# its client secret in the secret area of serve's data directory, beside the
# signing key and outside the Store (app_secret makes it). settings.yaml names
# the id only; serve and the fake GitHub read the secret from the file.
APP_CLIENT_ID=Iv23.sandcastle-stand
APP_SECRET_FILE="$STACK_DIR/data/github-app-client-secret"
# The App's installation, the fake GitHub's: the secret it signs webhook
# deliveries with, a file of the same secret area (app_secret makes it), read
# by serve and the fake GitHub alike; the fake GitHub delivers each comment's
# issue_comment event to serve's WEBHOOK_PATH. Comments are on the issues
# ISSUES or the pull requests PULLS of ISSUE_REPO (ISSUES, PULLS and
# ISSUE_REPO of `sandcastle_local::fake_github`), each with its page (issue_page, pull_page).
WEBHOOK_SECRET_FILE="$STACK_DIR/data/github-webhook-secret"
# The App authenticating as itself: its id (APP_ID, in the secret area's
# APP_ID_FILE, which app_secret writes) and its private key (APP_KEY_FILE,
# which app_key makes once with the stand's binary), with which serve,
# reconcile and converge sign its JWTs, mint installation tokens and act on
# the fake GitHub as the App's bot (BOT_LOGIN). The fake GitHub verifies the
# JWTs with the public key (APP_PUBLIC_KEY_FILE, beside the stand: no secret)
# and its tokens live TOKEN_LIFETIME, a few minutes, so a walk sees one
# expire and its successor minted before it did (GitHub's live an hour).
APP_ID=4242
APP_ID_FILE="$STACK_DIR/data/github-app-id"
APP_KEY_FILE="$STACK_DIR/data/github-app-key"
APP_PUBLIC_KEY_FILE="$STACK_DIR/github-app-public-key.pem"
TOKEN_LIFETIME=8m
BOT_LOGIN='sandcastle-stand[bot]'
# A demo bot of the fake GitHub (BOTS of `sandcastle_local::fake_github`):
# another App's bot, whose comments Sandcastle ignores as it does any bot's.
DEMO_BOT='demo-bot[bot]'
DEMO_BOT_TOKEN=ghs_fake_demo_bot_0123456789abcdefgh
WEBHOOK_PATH=/github/webhook
ISSUE_REPO=demo/hello
ISSUES="1 2 7 8"
PULLS="3 4 5 6 9 10"
issue_page() { echo "$1/$ISSUE_REPO/issues/$2"; } # github-url number
pull_page() { echo "$1/$ISSUE_REPO/pull/$2"; } # github-url number
# The stand's pre-registered OAuth clients, both with the redirect URI of the
# fake GitHub's demo page (redirect_uri): the demo client of the printed
# authorization URL, and a second one, only to check that a code is bound to
# its client. The printed URL carries a fixed state.
DEMO_CLIENT=demo-client
OTHER_CLIENT=demo-other-client
DEMO_STATE=demo-state
redirect_uri() { echo "$1/demo/callback"; } # github-url
# The stand's document client: its id is the URL of its Client ID Metadata
# Document, which the fake GitHub serves (its redirect URI the demo page,
# too); settings.yaml allows plain http client ids for it. Beside it the fake
# serves one wrong document per refusal (WRONG_DOCUMENTS of
# `sandcastle_local::fake_github`; stack-up's header lists them).
document_client() { echo "$1/clients/demo.json"; } # github-url

# Makes the App's client secret and its webhook secret once per stand (each
# random, readable only by its owner), and writes its id; a later call keeps
# them. Nothing prints them.
app_secret() {
  local file
  for file in "$APP_SECRET_FILE" "$WEBHOOK_SECRET_FILE"; do
    [[ -s "$file" ]] && continue
    mkdir -p "${file%/*}"
    (umask 077 && od -An -N24 -tx1 /dev/urandom | tr -d ' \n' >"$file.partial") &&
      mv "$file.partial" "$file" || return 1
  done
  [[ -s "$APP_ID_FILE" ]] || (umask 077 && echo "$APP_ID" >"$APP_ID_FILE")
}

# The stand's env secret (config `env_secrets`, PRD §12): the secret
# DEMO_SECRET, a line `NAME=value` of the instance's env file ENV_SECRETS_FILE, in
# its data directory, which settings.yaml names as cloud.local.env_file. The
# demo stack's variable demo_secret takes it; only a digest of it reaches a
# page. demo_secret makes the file once per stand (random, readable only by
# its owner); a later call keeps it. Nothing prints it. env_secret <name>
# adds the line of <name> the same way, and env_value prints its value.
DEMO_SECRET=demo-secret
ENV_SECRETS_FILE="$STACK_DIR/data/env-secrets"
demo_secret() { env_secret "$DEMO_SECRET"; }
env_secret() { # name
  grep -q "^$1=" "$ENV_SECRETS_FILE" 2>/dev/null && return 0
  mkdir -p "${ENV_SECRETS_FILE%/*}"
  (umask 077 && { cat "$ENV_SECRETS_FILE" 2>/dev/null; printf '%s=%s\n' "$1" "$(od -An -N24 -tx1 /dev/urandom | tr -d ' \n')"; } >"$ENV_SECRETS_FILE.partial") &&
    mv "$ENV_SECRETS_FILE.partial" "$ENV_SECRETS_FILE"
}
env_value() { sed -n "s/^$1=//p" "$ENV_SECRETS_FILE"; } # name

# Makes the App's key pair once per stand with the stand's binary (BIN
# app-key: an RSA key of aws-lc-rs, no host openssl): the private key in the
# secret area, its public key in APP_PUBLIC_KEY_FILE; a later call keeps both.
app_key() {
  [[ -s "$APP_PUBLIC_KEY_FILE" ]] && return 0
  "$BIN" app-key --data "$STACK_DIR/data" >"$APP_PUBLIC_KEY_FILE.partial" &&
    mv "$APP_PUBLIC_KEY_FILE.partial" "$APP_PUBLIC_KEY_FILE"
}

# A PKCE verifier (RFC 7636: 64 hex digits) and the S256 challenge of one.
random_verifier() { od -An -N32 -tx1 /dev/urandom | tr -d ' \n'; }
challenge() { # verifier
  printf "$(printf %s "$1" | sha256sum | sed 's/ .*//; s/../\\x&/g')" | base64 | tr '+/' '-_' | tr -d '=\n'
}
# The ready authorization URL of a demo client (default demo-client) at
# serve's port.
authorize_url() { # serve-port github-url verifier [client-id]
  printf '%s/authorize?response_type=code&client_id=%s&redirect_uri=%s&state=%s&code_challenge=%s&code_challenge_method=S256' \
    "$(instance_url "$1")" "$(urlencode "${4:-$DEMO_CLIENT}")" "$(urlencode "$(redirect_uri "$2")")" "$DEMO_STATE" "$(challenge "$3")"
}

# The parts, in this order: each may use what an earlier one defines.
source "$ROOT/scripts/stack-lib/shared-state.sh"
source "$ROOT/scripts/stack-lib/settings.sh"
source "$ROOT/scripts/stack-lib/tools.sh"
source "$ROOT/scripts/stack-lib/stand.sh"
source "$ROOT/scripts/stack-lib/http.sh"
source "$ROOT/scripts/stack-lib/registry.sh"
source "$ROOT/scripts/stack-lib/package.sh"
source "$ROOT/scripts/stack-lib/processes.sh"
source "$ROOT/scripts/stack-lib/roots.sh"
