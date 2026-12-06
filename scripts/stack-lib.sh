# Shared by stack-up.sh and stack-down.sh: everything an instance owns lives
# under its EPIC_ID (default: "default" when unset; an empty value is refused).
EPIC_ID="${EPIC_ID-default}"
if [[ ! "$EPIC_ID" =~ ^[a-z0-9][a-z0-9-]{0,39}$ ]]; then
  echo "EPIC_ID must match [a-z0-9][a-z0-9-]{0,39}: '$EPIC_ID'" >&2
  exit 2
fi
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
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
# deliveries with and the token serve writes comments with as the App's bot
# (BOT_LOGIN), files of the same secret area (app_secret makes them), read by
# serve and the fake GitHub alike; the fake GitHub delivers each comment's
# issue_comment event to serve's WEBHOOK_PATH. Comments are on the issues
# ISSUES or the pull requests PULLS of ISSUE_REPO (ISSUES, PULLS and
# ISSUE_REPO of `sandcastle_local::fake_github`), each with its page (issue_page, pull_page).
WEBHOOK_SECRET_FILE="$STACK_DIR/data/github-webhook-secret"
BOT_TOKEN_FILE="$STACK_DIR/data/github-bot-token"
BOT_LOGIN='sandcastle-stand[bot]'
WEBHOOK_PATH=/github/webhook
ISSUE_REPO=demo/hello
ISSUES="1 2"
PULLS="3 4 5 6"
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

# Makes the App's client secret, its webhook secret and its installation's
# token once per stand (each random, readable only by its owner); a later
# call keeps them. Nothing prints them.
app_secret() {
  local file
  for file in "$APP_SECRET_FILE" "$WEBHOOK_SECRET_FILE" "$BOT_TOKEN_FILE"; do
    [[ -s "$file" ]] && continue
    mkdir -p "${file%/*}"
    (umask 077 && od -An -N24 -tx1 /dev/urandom | tr -d ' \n' >"$file.partial") &&
      mv "$file.partial" "$file" || return 1
  done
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

# The instance settings of this instance (stdout, settings.yaml): keyed by
# EPIC_ID, its data directory, the address of the stand's registry
# (registry_up), serve's URL, the fake GitHub with the stand's App, the demo
# clients, the control repository with the path of its config file, and the
# release sources of IaC binaries (iac_releases, OpenTofu's, default
# IAC_OFFICIAL; terraform_releases, Terraform's, default TERRAFORM_OFFICIAL;
# iac_source changes both).
stack_settings() { # serve-port github-url registry [iac-releases]
  cat <<YAML
version: 1
cloud:
  adapter: local
  local: {instance: $(q "$EPIC_ID"), data: $(q "$STACK_DIR/data"), registry: $(q "$3"), registry_container: $(q "$REGISTRY_NAME")}
public_url: $(q "$(instance_url "$1")")
github: {url: $(q "$2"), web: $(q "$2"), client_id: $(q "$APP_CLIENT_ID"), bot: $(q "$BOT_LOGIN")}
allow_http_client_ids: true
clients:
  - {id: $DEMO_CLIENT, name: "Sandcastle demo client", redirect_uris: [$(q "$(redirect_uri "$2")")]}
  - {id: $OTHER_CLIENT, name: "Sandcastle second demo client", redirect_uris: [$(q "$(redirect_uri "$2")")]}
control: {repo: $CONTROL_REPO, path: $CONTROL_PATH}
iac_releases: $(q "${4:-$IAC_OFFICIAL}")
terraform_releases: $(q "$TERRAFORM_OFFICIAL")
YAML
}

# OpenTofu's official releases, where the stand's executions download an IaC
# binary other than the shipped tofu (mise.toml's) by default.
IAC_OFFICIAL=https://github.com/opentofu/opentofu/releases/download
# HashiCorp's, where they are for Terraform.
TERRAFORM_OFFICIAL=https://releases.hashicorp.com/terraform

# Points the instance at the release source <source> its executions download
# IaC binaries from: settings.yaml's iac_releases (OpenTofu's) and
# terraform_releases (Terraform's) both, which each execution reads at its
# start (serve needs no restart). official: OpenTofu's GitHub releases and
# HashiCorp's; tampered: the fake GitHub's, whose archives do not match the
# checksums it publishes; silent: the fake GitHub's, which never answers; or
# any http(s) URL under which each binary's layout (v<version>/tofu_<file>,
# <version>/terraform_<file>) lies.
iac_source() { # official|tampered|silent|<url>
  local url tf tmp settings="$STACK_DIR/settings.yaml"
  case "${1-}" in
    official) url="$IAC_OFFICIAL" tf="$TERRAFORM_OFFICIAL" ;;
    tampered) url="$SANDCASTLE_GITHUB_URL/tampered-releases" tf="$url" ;;
    silent) url="$SANDCASTLE_GITHUB_URL/silent-releases" tf="$url" ;;
    http://* | https://*) url="$1" tf="$1" ;;
    *) echo "iac-source: give official, tampered, silent or an http(s) URL: '$*'" >&2; return 2 ;;
  esac
  if (($# != 1)) || [[ "$url" == *[[:space:]]* || "$url" == *[\"\'\\]* ]]; then
    echo "iac-source: give one source with no space or quote: '$*'" >&2
    return 2
  fi
  tmp="$(mktemp "$settings.XXXXXX")" || return 1
  if ! { grep -Ev '^(iac_releases|terraform_releases):' "$settings" &&
    echo "iac_releases: \"$url\"" && echo "terraform_releases: \"$tf\""; } >"$tmp" ||
    ! mv -fT "$tmp" "$settings"; then
    rm -f "$tmp"
    echo "iac-source: could not write $settings; the source is unchanged" >&2
    return 1
  fi
  echo "iac-source: the next execution downloads OpenTofu from $url and Terraform from $tf" >&2
}

# The stand's control repository, served by the fake GitHub from
# CONTROL_DIR (generated by control_repo before the fake GitHub first loads
# its repositories), and the path of the config file in it.
CONTROL_REPO=demo/control
CONTROL_PATH=sandcastle.yaml
CONTROL_DIR="$STACK_DIR/control"
# The configs of the control repository, each a branch holding only its
# file, which config_change makes the default branch: main, the stand's;
# no-agent, without demo-agent in allow; no-approver, without the approver
# in allow; low-stagings, limits.stagings 1 (lower than the stand's only
# when SANDCASTLE_STAGINGS is above 1: config_change refuses it otherwise);
# missing-repo, without demo/site (the service site's repository) in repos;
# tofu-older, tofu at OpenTofu's earlier release IAC_OLDER (downloaded);
# tofu-missing, tofu at IAC_MISSING, a version OpenTofu never released;
# tofu-tampered, tofu at IAC_TAMPERED, a version no other config names (so
# not yet kept when the tampered source serves it); terraform, Terraform at
# IAC_TERRAFORM (a current release, downloaded from HashiCorp's);
# terraform-missing, Terraform at IAC_TERRAFORM_MISSING, a version HashiCorp
# never released; terraform-tampered, Terraform at IAC_TERRAFORM_TAMPERED, a
# version no other config names; kubectl, binary kubectl; latest, version
# latest (those two are problems: never approved).
CONFIGS=(main no-agent no-approver low-stagings missing-repo tofu-older tofu-missing tofu-tampered terraform terraform-missing terraform-tampered kubectl latest)
IAC_OLDER=1.12.13
IAC_MISSING=0.0.1
IAC_TAMPERED=1.11.14
IAC_TERRAFORM=1.17.3
IAC_TERRAFORM_MISSING=0.0.1
IAC_TERRAFORM_TAMPERED=1.17.2

# The stand's config (stdout), the control repository's file of the config
# <variant> (default main): the demo project (hello and web images, the
# site's asset bundle, templated with the staging's name) served by the
# fake GitHub, the instance and the host its stagings publish on, with the
# limits above.
stack_control() { # publish-host [variant]
  local allow="demo-agent, $APPROVER, $READER" repos="demo/infra, demo/hello, demo/web, demo/site, demo/modules" stagings="$STAGINGS"
  local iac="{binary: tofu, version: 1.13.11}"
  case "${2:-main}" in
    main) ;;
    no-agent) allow="$APPROVER, $READER" ;;
    no-approver) allow="demo-agent, $READER" ;;
    low-stagings) stagings=1 ;;
    missing-repo) repos="demo/infra, demo/hello, demo/web, demo/modules" ;;
    tofu-older) iac="{binary: tofu, version: $IAC_OLDER}" ;;
    tofu-missing) iac="{binary: tofu, version: $IAC_MISSING}" ;;
    tofu-tampered) iac="{binary: tofu, version: $IAC_TAMPERED}" ;;
    terraform) iac="{binary: terraform, version: $IAC_TERRAFORM}" ;;
    terraform-missing) iac="{binary: terraform, version: $IAC_TERRAFORM_MISSING}" ;;
    terraform-tampered) iac="{binary: terraform, version: $IAC_TERRAFORM_TAMPERED}" ;;
    kubectl) iac="{binary: kubectl, version: 1.31.0}" ;;
    latest) iac="{binary: tofu, version: latest}" ;;
    *) echo "no config ${2}: one of ${CONFIGS[*]}" >&2; return 2 ;;
  esac
  cat <<YAML
version: 1
iac: $iac
allow: [$allow]
repos: [$repos]
env: {TF_VAR_instance: $(q "$EPIC_ID"), TF_VAR_host: $(q "$1")}
stack: {repo: demo/infra, path: stack}
services:
  hello: {repo: demo/hello, build: {dockerfile: Dockerfile}}
  web: {repo: demo/web, build: {dockerfile: Dockerfile}, module: deploy}
  site: {repo: demo/site, build: {dockerfile: Dockerfile, target: assets, output: assets, args: {STAGING: "{name}"}}}
limits: {ttl: $(q "$TTL"), expiry_interval: $(q "$EXPIRY_INTERVAL"), stagings: $stagings}
YAML
}

# Writes the control repository under CONTROL_DIR anew: one branch per
# config of CONFIGS, each directory holding only its file.
control_repo() { # publish-host
  local v dir
  rm -rf "$CONTROL_DIR"
  for v in "${CONFIGS[@]}"; do
    dir="$CONTROL_DIR/$CONTROL_REPO/$v"
    mkdir -p "$dir" && stack_control "$1" "$v" >"$dir/$CONTROL_PATH" || return 1
  done
}


# A PATH with each relative entry (an empty one is the current directory)
# made absolute against the current directory, so that it finds the same
# tools from any other.
absolute_path() { # path
  local rest="$1:" e out=""
  while [[ -n "$rest" ]]; do
    e="${rest%%:*}"
    rest="${rest#*:}"
    [[ "$e" == /* ]] || e="$PWD${e:+/$e}"
    out+=":$e"
  done
  printf '%s' "${out#:}"
}

# The variables by which docker, buildx and tofu choose their daemon, builder
# and configuration: serve's executions read them from serve's environment.
# Those of TOOL_PATHS name a file or directory.
TOOL_VARS=(DOCKER_HOST DOCKER_CONTEXT DOCKER_CONFIG DOCKER_CERT_PATH DOCKER_TLS_VERIFY
  DOCKER_API_VERSION BUILDX_BUILDER BUILDX_CONFIG TF_CLI_CONFIG_FILE TF_PLUGIN_CACHE_DIR)
TOOL_PATHS=(DOCKER_CONFIG DOCKER_CERT_PATH BUILDX_CONFIG TF_CLI_CONFIG_FILE TF_PLUGIN_CACHE_DIR)

# Makes PATH and the set, nonempty TOOL_PATHS absolute against the current
# directory, so that the tools find the same files from any other.
anchor_tools() {
  local v
  PATH="$(absolute_path "$PATH")"
  for v in "${TOOL_PATHS[@]}"; do
    [[ -z "${!v:-}" || "${!v}" == /* ]] || export "$v=$PWD/${!v}"
  done
}

# serve's tool environment as `env` arguments (shell-quoted): `-u` for each of
# TOOL_VARS that is unset (a caller's DOCKER_HOST would outrank serve's
# DOCKER_CONTEXT), then its PATH and the set ones, anchored (anchor_tools).
# With neither DOCKER_HOST nor DOCKER_CONTEXT set, docker reads the current
# context from its config on every call, so a later `docker context use` would
# move the stand to another daemon: the context in effect now is pinned. A
# named context is pinned as DOCKER_CONTEXT; the built-in `default`, whether
# current or set in DOCKER_CONTEXT, has no
# entry under $DOCKER_CONFIG/contexts, where tools other than the docker CLI
# (tofu's docker provider) look a DOCKER_CONTEXT up and fail, so it is pinned
# as DOCKER_HOST, its endpoint. With DOCKER_HOST set, the docker CLI ignores
# DOCKER_CONTEXT but tofu's docker provider puts DOCKER_CONTEXT first, so
# DOCKER_CONTEXT is dropped: every tool reaches the CLI's daemon. Run in a
# command substitution, it changes nothing outside.
tool_env() {
  local v ctx host
  anchor_tools
  if [[ -n "${DOCKER_HOST:-}" ]]; then
    unset DOCKER_CONTEXT
  else
    ctx="${DOCKER_CONTEXT:-}"
    [[ -n "$ctx" ]] || ctx="$(docker context show 2>/dev/null)" || ctx=
    if [[ "$ctx" == default ]]; then
      if host="$(docker context inspect default --format '{{.Endpoints.docker.Host}}' 2>/dev/null)" && [[ -n "$host" ]]; then
        DOCKER_HOST="$host"
        unset DOCKER_CONTEXT
      fi
    elif [[ -n "$ctx" ]]; then
      DOCKER_CONTEXT="$ctx"
    fi
  fi
  for v in "${TOOL_VARS[@]}"; do
    [[ -n "${!v+set}" ]] || printf -- '-u %s ' "$v"
  done
  printf 'PATH=%q' "$PATH"
  for v in "${TOOL_VARS[@]}"; do
    [[ -z "${!v+set}" ]] || printf ' %s=%q' "$v" "${!v}"
  done
}

# The stand's scripts, each one path that runs as it is copied, from any
# directory and shell, so that stack-up prints it without quoting:
# - bin/run: the stand's binary with serve's tool environment (tool_env), where
#   its executions find buildx, tofu and docker and the daemon they use; a
#   restarted serve runs through it;
# - bin/tools: any command with that same environment (the stand's registry
#   container is handled through it, on the daemon serve uses);
# - reconcile: one reconciler pass of that binary against settings.yaml;
# - github-stop, github-start: stop the fake GitHub, and start it again on the
#   address stack.env records, serving the same demo/repos (so the same refs
#   at the same SHAs); serve, data/ and the running stagings stay;
# - registry-get: registry_get of its one argument against the stand's registry;
# - registry-blob: registry_blob of its one argument (a digest);
# - exchange: exchange of its one argument (a GitHub token) at the stand's
#   serve, printing a fresh Sandcastle token alone;
# - redeem: redeem of its arguments (a code and the client's id, by default
#   demo-client) at the stand's serve, printing the access and refresh token;
# - refresh: refresh of its arguments (a refresh token and the client's id,
#   by default demo-client), printing the new access and refresh token;
# - approver-cli: the CLI as the stand's approver, whatever the caller
#   exports: the stand's URL, the approver's own token directory, no
#   SANDCASTLE_TOKEN;
# - approver-login: approver-cli's login by exchange of the approver's
#   GitHub token;
# - stack-change: stack_change of its arguments (a repository and a ref of
#   demo/repos; by default demo/infra's stack-comment);
# - config-change: config_change of its argument (a config of CONFIGS; by
#   default main, the stand's);
# - iac-source: iac_source of its argument (official, tampered, silent or a
#   URL).
# Each is printed as a path that needs no quoting, so that it also runs as
# `eval "$SANDCASTLE_RECONCILE"` once stack.env is evaluated: where the stand's
# directory needs quoting (a space in XDG_STATE_HOME, say), that path is a link
# to the script in a directory of this user's under TMPDIR (or /tmp, when
# TMPDIR needs quoting too), named by EPIC_ID.
RUN="$STACK_DIR/bin/run"
script_path() { # name
  local p="$STACK_DIR/$1" t="${TMPDIR:-/tmp}"
  [[ "$(printf %q "$p")" == "$p" ]] && echo "$p" && return
  [[ "$(printf %q "$t")" == "$t" ]] || t=/tmp
  echo "$t/sandcastle-$(id -u)/$EPIC_ID-$1"
}
stack_scripts() {
  local action name link
  mkdir -p "$STACK_DIR/bin"
  printf '#!/usr/bin/env bash\nexec env %s %q "$@"\n' "$(tool_env)" "$BIN" >"$RUN"
  printf '#!/usr/bin/env bash\nexec env %s "$@"\n' "$(tool_env)" >"$STACK_DIR/bin/tools"
  # only serve gets the approvers (serve_start), whatever the caller exports
  printf '#!/usr/bin/env bash\nexec env -u %s %q reconcile --settings %q\n' "$APPROVERS_VAR" "$RUN" "$STACK_DIR/settings.yaml" \
    >"$STACK_DIR/reconcile"
  for action in github-stop github-start registry-get registry-blob exchange redeem refresh approver-login stack-change config-change iac-source comment; do
    printf '#!/usr/bin/env bash\nset -euo pipefail\nexport EPIC_ID=%q XDG_STATE_HOME=%q\nsource %q\nsource "$STACK_DIR/stack.env"\n%s "$@"\n' \
      "$EPIC_ID" "${XDG_STATE_HOME:-$HOME/.local/state}" "$ROOT/scripts/stack-lib.sh" "${action/-/_}" \
      >"$STACK_DIR/$action"
  done
  # the CLI: the stand's binary, its URL and throwaway token directory unless
  # the caller exports others; it does not source stack.env, whose
  # SANDCASTLE_TOKEN would override a stored token; the quoted directory is
  # assigned first, since a %q inside "${…:-…}" keeps its backslashes
  printf '#!/usr/bin/env bash\nset -euo pipefail\nurl="$(sed -n "s/^SANDCASTLE_URL=//p" %q)" dir=%q\nexport SANDCASTLE_URL="${SANDCASTLE_URL:-$url}" SANDCASTLE_TOKEN_DIR="${SANDCASTLE_TOKEN_DIR:-$dir}"\nexec %q "$@"\n' \
    "$STACK_DIR/stack.env" "$STACK_DIR/cli-tokens" "$BIN" >"$STACK_DIR/cli"
  # the approver's CLI: nothing the caller exports chooses its account
  printf '#!/usr/bin/env bash\nset -euo pipefail\nurl="$(sed -n "s/^SANDCASTLE_URL=//p" %q)"\nexec env -u SANDCASTLE_TOKEN SANDCASTLE_URL="$url" SANDCASTLE_TOKEN_DIR=%q %q "$@"\n' \
    "$STACK_DIR/stack.env" "$STACK_DIR/approver-cli-tokens" "$BIN" >"$STACK_DIR/approver-cli"
  chmod u+x "$RUN" "$STACK_DIR/bin/tools" "$STACK_DIR/reconcile" "$STACK_DIR/cli" "$STACK_DIR/approver-cli" "$STACK_DIR"/{github-stop,github-start,registry-get,registry-blob,exchange,redeem,refresh,approver-login,stack-change,config-change,iac-source,comment}
  for name in $STAND_SCRIPTS; do
    link="$(script_path "$name")"
    [[ "$link" != "$STACK_DIR/$name" ]] || continue
    mkdir -p -m 700 "${link%/*}"
    # a directory someone else made could redirect the link
    [[ -O "${link%/*}" ]] || { echo "${link%/*} is not this user's" >&2; return 1; }
    ln -sfn "$STACK_DIR/$name" "$link"
  done
}

# The scripts stack_scripts writes that stack-up prints, and stack-down unlinks.
STAND_SCRIPTS="reconcile github-stop github-start registry-get registry-blob exchange redeem refresh cli approver-cli approver-login stack-change config-change iac-source comment"

# Logs the approver's CLI (approver-cli) in by exchanging the approver's
# GitHub token, given on its standard input.
approver_login() {
  printf %s "$GITHUB_TOKEN_APPROVER" | "$STACK_DIR/approver-cli" login --github-token "$@"
}

# The ref of a repository of demo/repos (a directory of
# demo/repos/<owner>/<repo>) the fake GitHub names as that repository's default
# branch from now on, so the next create or update resolves to it. Arguments,
# in either order: the repository (one with a `/`, default demo/infra) and the
# ref; the ref is required for any repository but demo/infra, whose default is
# stack-comment (its stack is main's with one comment more; module-change,
# outside-change, remote-module, escaping-module, read-outside and the
# remote-* refs are each one case of the stack's closure, and main is the way
# back; demo/README.md). demo/modules, the module repository remote-pinned and
# remote-pin-change call, has main and banner-change. Only that repository's
# line of the file is replaced, the others stay.
STACK_REPO=demo/infra
stack_change() { # [<owner>/<repo>] [<ref>]
  local repo="" ref="" a tmp
  for a in "$@"; do
    if [[ "$a" == */* ]]; then
      [[ -z "$repo" ]] || repo="?"
      repo="${repo:-$a}"
    else
      [[ -z "$ref" ]] || ref="?"
      ref="${ref:-$a}"
    fi
  done
  repo="${repo:-$STACK_REPO}"
  [[ "$repo" != "$STACK_REPO" ]] || ref="${ref:-stack-comment}"
  if (($# > 2)) || [[ ! "$repo" =~ ^[A-Za-z0-9_-][A-Za-z0-9._-]*/[A-Za-z0-9_-][A-Za-z0-9._-]*$ ||
    ! "$ref" =~ ^[A-Za-z0-9_-][A-Za-z0-9._-]*$ || ! -d "$ROOT/demo/repos/$repo/$ref" ]]; then
    echo "stack-change: give [<owner>/<repo>] [<ref>], a ref that is a directory of demo/repos/<owner>/<repo> (the ref is required but for demo/infra, default stack-comment; demo/infra has main, stack-comment, module-change, outside-change, remote-module, escaping-module, read-outside, remote-pinned, remote-pin-change, remote-unlisted, remote-registry, remote-other-host; demo/modules has main, banner-change): '$*'" >&2
    return 2
  fi
  default_branch stack-change "$repo" "$ref" || return 1
  echo "stack-change: the default branch of $repo is $ref; the next create or update resolves to it" >&2
}

# Makes <ref> the default branch of <repo> in the fake GitHub's file of
# default branches; <who> names the caller in its errors.
default_branch() { # who repo ref
  local tmp
  # a temporary file of its own beside the file, renamed over it (never into a
  # directory of that name): success is said only once the file names $3
  tmp="$(mktemp "$DEFAULT_BRANCHES.XXXXXX")" || { echo "$1: cannot write beside $DEFAULT_BRANCHES" >&2; return 1; }
  if ! { { [[ ! -f "$DEFAULT_BRANCHES" ]] || cat "$DEFAULT_BRANCHES"; } |
    awk -v r="$2" -v b="$3" '$1 == r { next } { print } END { print r " " b }' >"$tmp" &&
    mv -fT "$tmp" "$DEFAULT_BRANCHES"; }; then
    rm -f "$tmp"
    echo "$1: could not replace $DEFAULT_BRANCHES; the default branch is unchanged" >&2
    return 1
  fi
}

# Switches the control repository's config to <config> (one of CONFIGS,
# default main) by making its branch the default one: the next reconciler
# pass reads it.
config_change() { # [<config>]
  local v="${1:-main}"
  if (($# > 1)) || [[ ! " ${CONFIGS[*]} " == *" $v "* || ! -d "$CONTROL_DIR/$CONTROL_REPO/$v" ]]; then
    echo "config-change: give one of ${CONFIGS[*]} (default main): '$*'" >&2
    return 2
  fi
  # a config no different from the stand's could never become pending
  if [[ "$v" != main ]] && cmp -s "$CONTROL_DIR/$CONTROL_REPO/"{main,"$v"}"/$CONTROL_PATH"; then
    echo "config-change: $v is the stand's own config: low-stagings lowers limits.stagings to 1 only on a stand whose SANDCASTLE_STAGINGS is above 1; the default branch is unchanged" >&2
    return 2
  fi
  default_branch config-change "$CONTROL_REPO" "$v" || return 1
  echo "config-change: the control repository $CONTROL_REPO holds the config $v; the next reconciler pass reads it" >&2
}

# The values stack-up prints once the instance is ready (stdout, one
# shell-quoted KEY=value per line, `eval`-able): the values in effect, and the
# paths of the stand's scripts (stack_scripts). The demo client's verifier is
# made here, once per stand (stack.env keeps it).
stack_env() { # serve-port github-url token registry [approver-token]
  local verifier
  verifier="$(random_verifier)"
  printf '%s=%q\n' \
    SANDCASTLE_EPIC_ID "$EPIC_ID" \
    SANDCASTLE_URL "$(instance_url "$1")" \
    SANDCASTLE_MCP_URL "$(instance_url "$1")/mcp" \
    SANDCASTLE_REST_URL "$(instance_url "$1")/v1" \
    SANDCASTLE_HEALTH_URL "$(instance_url "$1")/v1/health" \
    SANDCASTLE_TOKEN "$3" \
    SANDCASTLE_GITHUB_TOKEN "$GITHUB_TOKEN_ALLOWED" \
    SANDCASTLE_GITHUB_TOKEN_DENIED "$GITHUB_TOKEN_DENIED" \
    SANDCASTLE_EXCHANGE "$(script_path exchange)" \
    SANDCASTLE_CODE_VERIFIER "$verifier" \
    SANDCASTLE_REDEEM "$(script_path redeem)" \
    SANDCASTLE_REFRESH "$(script_path refresh)" \
    SANDCASTLE_DOCUMENT_CLIENT "$(document_client "$2")" \
    SANDCASTLE_GITHUB_URL "$2" \
    SANDCASTLE_DATA_DIR "$STACK_DIR" \
    SANDCASTLE_TTL "$TTL" \
    SANDCASTLE_EXPIRY_INTERVAL "$EXPIRY_INTERVAL" \
    SANDCASTLE_STAGINGS "$STAGINGS" \
    SANDCASTLE_RECONCILE "$(script_path reconcile)" \
    SANDCASTLE_GITHUB_STOP "$(script_path github-stop)" \
    SANDCASTLE_GITHUB_START "$(script_path github-start)" \
    SANDCASTLE_REGISTRY "$4" \
    SANDCASTLE_REGISTRY_CONTAINER "$REGISTRY_NAME" \
    SANDCASTLE_REGISTRY_GET "$(script_path registry-get)" \
    SANDCASTLE_REGISTRY_BLOB "$(script_path registry-blob)" \
    SANDCASTLE_BIN "$BIN" \
    SANDCASTLE_CLI "$(script_path cli)" \
    SANDCASTLE_CLI_TOKENS "$STACK_DIR/cli-tokens" \
    SANDCASTLE_APPROVER "$APPROVER" \
    SANDCASTLE_APPROVER_TOKEN "${5-}" \
    SANDCASTLE_APPROVER_GITHUB_TOKEN "$GITHUB_TOKEN_APPROVER" \
    SANDCASTLE_APPROVER_CLI "$(script_path approver-cli)" \
    SANDCASTLE_APPROVER_LOGIN "$(script_path approver-login)" \
    SANDCASTLE_APPROVER_CLI_TOKENS "$STACK_DIR/approver-cli-tokens" \
    SANDCASTLE_STACK_CHANGE "$(script_path stack-change)" \
    SANDCASTLE_CONFIG_CHANGE "$(script_path config-change)" \
    SANDCASTLE_IAC_SOURCE "$(script_path iac-source)" \
    SANDCASTLE_READER "$READER" \
    SANDCASTLE_READER_GITHUB_TOKEN "$GITHUB_TOKEN_READER" \
    SANDCASTLE_BOT "$BOT_LOGIN" \
    SANDCASTLE_WEBHOOK_URL "$(instance_url "$1")$WEBHOOK_PATH" \
    SANDCASTLE_ISSUE_PAGE "$(issue_page "$2" 1)" \
    SANDCASTLE_OTHER_ISSUE_PAGE "$(issue_page "$2" 2)" \
    SANDCASTLE_PR_PAGE "$(pull_page "$2" 3)" \
    SANDCASTLE_COMMENT "$(script_path comment)"
  # in single quotes, so the URL reads as it is between them (it has none)
  printf "SANDCASTLE_AUTHORIZE_URL='%s'\n" "$(authorize_url "$1" "$2" "$verifier")"
  printf "SANDCASTLE_DOCUMENT_AUTHORIZE_URL='%s'\n" "$(authorize_url "$1" "$2" "$verifier" "$(document_client "$2")")"
  # a command to copy; script_path's paths need no quoting
  printf "SANDCASTLE_POST_COMMENT='%s demo-agent 1 \"sandcastle list\"'\n" "$(script_path comment)"
}
# HTTP over bash's /dev/tcp: no client to install, and a token never shows in
# a process's arguments. Succeeds when the answer is 200 and, given a needle,
# its body holds it (an empty needle: any body); gives up at the deadline.
# A bare port is one on 127.0.0.1. http_is: the same for another status.
http_ok() { http_is 200 "$@"; }
http_is() { # status port|host:port needle request-command...
  local want="$1" left=$((deadline - SECONDS)) line code at="$2"
  shift
  ((left > 0)) || return 1
  [[ "$at" == *:* ]] || at="127.0.0.1:$at"
  { exec 3<>"/dev/tcp/${at%:*}/${at##*:}"; } 2>/dev/null || return 1
  "${@:3}" >&3
  read -r -t "$left" _ code _ <&3 || code=""
  if [[ "$code" == 200 && -n "$2" ]]; then
    code=""
    while left=$((deadline - SECONDS)) && ((left > 0)) && read -r -t "$left" line <&3; do
      [[ "$line" == *"$2"* ]] && code=200 && break
    done
  fi
  exec 3<&-
  [[ "$code" == "$want" ]]
}
get() { printf 'GET %s HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n' "$1"; }
tools_list() {
  local body='{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientInfo":{"name":"stack-up","version":"0"},"io.modelcontextprotocol/clientCapabilities":{}}}}'
  printf 'POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nMcp-Protocol-Version: 2026-07-28\r\nMcp-Method: tools/list\r\nContent-Length: %s\r\n\r\n%s' \
    "${#body}" "$body"
}
# Whether the stand answers, judged without any token (the printed one
# expires, and its account may be out of allow): the fake GitHub serves
# demo/hello, serve's health answers, and /mcp answers (its 401 challenge to a
# call without a token counts).
ready() { # github-port serve-port
  http_ok "$1" "" get /repos/demo/hello &&
    http_ok "$2" "" get /v1/health &&
    http_is 401 "$2" "" tools_list
}

# Exchanges the GitHub token <token> at the stand's POST /oauth/token (RFC
# 8693, $SANDCASTLE_URL) and prints the Sandcastle access_token alone; on an
# OAuth error, or no answer, prints no token, says why on stderr and fails.
# Bash builtins only: it runs in an empty environment, and the GitHub token
# goes only into the request.
exchange() { # github-token
  if (($# != 1)) || [[ -z "$1" ]]; then
    echo "exchange: give one GitHub token" >&2
    return 2
  fi
  token_request exchange "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Atoken-exchange&subject_token_type=urn%3Aietf%3Aparams%3Aoauth%3Atoken-type%3Aaccess_token&subject_token=$(urlencode "$1")"
}
# Redeems the code <code> of a demo client (its id, by default demo-client;
# the redirect URI of the demo page and the verifier of the printed
# authorization URLs) at the stand's POST /oauth/token and prints two lines,
# access_token=<token> and refresh_token=<token>; on an OAuth error, or no
# answer, prints no token, says why (the error's code first) on stderr and
# fails. Bash builtins only, as exchange.
redeem() { # code [client-id]
  if (($# < 1 || $# > 2)) || [[ -z "$1" ]]; then
    echo "redeem: give a code, as the demo page shows it, and the client's id (default $DEMO_CLIENT)" >&2
    return 2
  fi
  token_request redeem "grant_type=authorization_code&code=$(urlencode "$1")&client_id=$(urlencode "${2:-$DEMO_CLIENT}")&redirect_uri=$(urlencode "$(redirect_uri "$SANDCASTLE_GITHUB_URL")")&code_verifier=$(urlencode "$SANDCASTLE_CODE_VERIFIER")" pair
}
# Refreshes with the refresh token <token> of a demo client (its id, by
# default demo-client) at the stand's POST /oauth/token and prints the new
# pair as redeem does; fails as redeem does.
refresh() { # refresh-token [client-id]
  if (($# < 1 || $# > 2)) || [[ -z "$1" ]]; then
    echo "refresh: give a refresh token and the client's id (default $DEMO_CLIENT)" >&2
    return 2
  fi
  token_request refresh "grant_type=refresh_token&refresh_token=$(urlencode "$1")&client_id=$(urlencode "${2:-$DEMO_CLIENT}")" pair
}
# POSTs the form <body> to the stand's /oauth/token and prints the
# access_token of a 200 alone, or with `pair` the lines access_token=<token>
# and refresh_token=<token>; else says why, as <name>, and fails.
token_request() { # name body [pair]
  local name="$1" body="$2" pair="${3:-}" at="${SANDCASTLE_URL#http://}" code line json="" re='"access_token":"([^"]+)"' access
  local re_refresh='"refresh_token":"([^"]+)"' re_error='"error":"([^"]+)"'
  at="${at%%/*}"
  { exec 3<>"/dev/tcp/${at%:*}/${at##*:}"; } 2>/dev/null || {
    echo "$name: $SANDCASTLE_URL does not answer" >&2
    return 1
  }
  printf 'POST /oauth/token HTTP/1.1\r\nHost: %s\r\nContent-Type: application/x-www-form-urlencoded\r\nAccept: application/json\r\nConnection: close\r\nContent-Length: %s\r\n\r\n%s' \
    "$at" "${#body}" "$body" >&3
  read -r -t 10 _ code _ <&3 || code=""
  while IFS= read -r -t 10 line <&3 && [[ -n "${line%$'\r'}" ]]; do :; done
  IFS= read -r -d '' -t 10 json <&3 || true # the body, to the end of the connection
  exec 3<&-
  if [[ "$code" == 200 && "$json" =~ $re ]]; then
    access="${BASH_REMATCH[1]}"
    if [[ -z "$pair" ]]; then
      echo "$access"
      return 0
    elif [[ "$json" =~ $re_refresh ]]; then
      printf 'access_token=%s\nrefresh_token=%s\n' "$access" "${BASH_REMATCH[1]}"
      return 0
    fi
  fi
  if [[ "$json" =~ $re_error ]]; then
    echo "$name: ${BASH_REMATCH[1]} (${code:-no answer} from $SANDCASTLE_URL/oauth/token): $json" >&2
  else
    echo "$name: ${code:-no answer} from $SANDCASTLE_URL/oauth/token: $json" >&2
  fi
  return 1
}
# The fake GitHub's token of <account>: a demo account's, or the bot's (the
# installation's, from its file).
account_token() { # account
  case "$1" in
    demo-agent) echo "$GITHUB_TOKEN_ALLOWED" ;;
    demo-outsider) echo "$GITHUB_TOKEN_DENIED" ;;
    "$APPROVER") echo "$GITHUB_TOKEN_APPROVER" ;;
    "$READER") echo "$GITHUB_TOKEN_READER" ;;
    "$BOT_LOGIN") cat "$BOT_TOKEN_FILE" ;;
    *) return 1 ;;
  esac
}
# Posts <body> as <account>'s comment on the demo issue or pull request
# <number> of ISSUE_REPO through the fake GitHub's API (as GitHub's POST
# /repos/{owner}/{repo}/issues/{number}/comments), or with `edit
# <comment-id>` replaces that comment's body (its author only; PATCH
# /repos/{owner}/{repo}/issues/comments/{comment_id}), and prints the
# comment's JSON (its id among it); on a refusal, or no answer, says the
# status and the answer on stderr and fails. Bash builtins only, as exchange.
comment() { # account <number>|edit <comment-id> body
  local LC_ALL=C method=POST path token body at code line json=""
  if [[ "${2:-}" == edit && $# == 4 ]]; then
    method=PATCH path="/repos/$ISSUE_REPO/issues/comments/$3" body="$4"
  elif [[ $# == 3 && "$2" =~ ^[0-9]+$ ]]; then
    path="/repos/$ISSUE_REPO/issues/$2/comments" body="$3"
  else
    echo "comment: give an account, an issue or pull request number ($ISSUES $PULLS) and a body, or an account, edit, a comment id and a body" >&2
    return 2
  fi
  token="$(account_token "$1")" || {
    echo "comment: $1 is none of demo-agent, demo-outsider, $APPROVER, $READER, $BOT_LOGIN" >&2
    return 2
  }
  body="{\"body\":$(json_string "$body")}"
  at="${SANDCASTLE_GITHUB_URL#http://}"
  at="${at%%/*}"
  { exec 3<>"/dev/tcp/${at%:*}/${at##*:}"; } 2>/dev/null || {
    echo "comment: $SANDCASTLE_GITHUB_URL does not answer" >&2
    return 1
  }
  printf '%s %s HTTP/1.1\r\nHost: %s\r\nAuthorization: Bearer %s\r\nContent-Type: application/json\r\nAccept: application/vnd.github+json\r\nConnection: close\r\nContent-Length: %s\r\n\r\n%s' \
    "$method" "$path" "$at" "$token" "${#body}" "$body" >&3
  read -r -t 10 _ code _ <&3 || code=""
  while IFS= read -r -t 10 line <&3 && [[ -n "${line%$'\r'}" ]]; do :; done
  IFS= read -r -d '' -t 10 json <&3 || true # the body, to the end of the connection
  exec 3<&-
  if [[ "$code" == 20[01] ]]; then
    echo "$json"
    return 0
  fi
  echo "comment: ${code:-no answer} from $SANDCASTLE_GITHUB_URL$path: $json" >&2
  return 1
}
# A JSON string of <text>, byte by byte (UTF-8 passes as it is).
json_string() { # text
  local LC_ALL=C s="$1" out="" c i
  for ((i = 0; i < ${#s}; i++)); do
    c="${s:i:1}"
    case "$c" in
      '"') out+='\"' ;;
      '\') out+='\\' ;;
      $'\n') out+='\n' ;;
      $'\t') out+='\t' ;;
      $'\r') out+='\r' ;;
      *) [[ "$c" > $'\x1f' ]] || printf -v c '\\u%04x' "'$c"; out+="$c" ;;
    esac
  done
  printf '"%s"' "$out"
}
# Percent-encodes a form value byte by byte.
urlencode() { # value
  local LC_ALL=C s="$1" out="" c i
  for ((i = 0; i < ${#s}; i++)); do
    c="${s:i:1}"
    case "$c" in
      [A-Za-z0-9._~-]) out+="$c" ;;
      *) printf -v c '%%%02X' "'$c" && out+="$c" ;;
    esac
  done
  printf '%s' "$out"
}
port_of() { local p="${1#http://127.0.0.1:}"; echo "${p%%/*}"; }

# The stand's OCI registry (PRD §8 `Registry`): one container of the image
# below per EPIC_ID, labelled with the instance, its data on a volume of the
# same name and label (no anonymous volume, no host directory), so that its
# content lives as long as the stand, through restarts of serve and of the
# container. It publishes its port on 127.0.0.1 of the daemon's host, reached
# at registry_address over plain HTTP, no authentication; deleting is enabled
# for the sweeper. stack-down removes the container and the volume with the
# instance's other labelled objects. Every docker command on it runs with the
# stand's saved tool environment (bin/tools, written by stack_scripts), so a
# rerun of stack-up from another shell reaches the daemon serve uses.
REGISTRY_NAME="sandcastle-registry-$EPIC_ID"
REGISTRY_IMAGE=registry:3.0.0
# Before stack_scripts wrote bin/tools (a start that failed early, which made
# nothing on a daemon) the caller's docker stands in.
stand_docker() {
  if [[ -x "$STACK_DIR/bin/tools" ]]; then "$STACK_DIR/bin/tools" docker "$@"; else docker "$@"; fi
}
registry_run() { # host-port, empty: one the daemon picks
  stand_docker run -d --name "$REGISTRY_NAME" --label "$INSTANCE_LABEL" \
    -e REGISTRY_STORAGE_DELETE_ENABLED=true \
    -v "$REGISTRY_NAME:/var/lib/registry" -p "127.0.0.1:$1:5000" "$REGISTRY_IMAGE" >/dev/null
}
registry_port() { stand_docker port "$REGISTRY_NAME" 5000/tcp | sed -n 's/^127\.0\.0\.1:\([0-9]*\)$/\1/p' | head -n 1; }

# The instance's registry gate (cloud.local.registry_container's doc in
# sandcastle-core's config.rs): a created, never started container whose
# name makes taking it atomic. A reclamation holds it (kind `reclaim`) from
# before it stops the registry until the registry answers again; stack-up
# holds it (kind `stack-up`) while it decides to start a stopped registry and
# starts it, so a start never overlaps a collection. The holder is named as
# the local Executor names a process, <pid>@<start in clock ticks>, so a
# gate a killed stack-up left is seen dead and removed by its id.
REGISTRY_GATE="$REGISTRY_NAME-gate"
# The identity of process <pid> (pid@start ticks, from /proc), or nothing
# when it is gone or a zombie.
proc_identity() { # pid
  local s
  s="$(cat "/proc/$1/stat" 2>/dev/null)" || return 0
  s="${s##*) }"
  set -- "$1" $s
  [[ "$2" == [ZXx] ]] || echo "$1@${21}"
}
# Takes the gate for this stack-up, held by process <pid>, and prints its
# id. Returns 3 while another live holder (a reclamation, alive or not, or a
# live stack-up) holds it, 1 when docker fails. Every gate is removed with -v:
# created from the registry's image, it has an anonymous volume of its own.
registry_gate_take() { # holder-pid
  local id kind holder _
  for _ in 1 2 3; do
    id="$(stand_docker create --name "$REGISTRY_GATE" --label "$INSTANCE_LABEL" \
      --label sandcastle-gate=stack-up --label "sandcastle-gate-holder=$(proc_identity "$1")" \
      "$REGISTRY_IMAGE" 2>/dev/null)" && echo "$id" && return 0
    read -r id kind holder < <(stand_docker inspect -f \
      '{{.Id}} {{index .Config.Labels "sandcastle-gate"}} {{index .Config.Labels "sandcastle-gate-holder"}}' \
      "$REGISTRY_GATE" 2>/dev/null) || continue # gone meanwhile, or docker fails
    if [[ "$kind" == stack-up && "$(proc_identity "${holder%@*}")" != "$holder" ]]; then
      stand_docker rm -v "$id" >/dev/null 2>&1 || true # a killed stack-up's: by id, never a newer one
      continue
    fi
    echo "stack-up: the registry gate $REGISTRY_GATE is held (${kind:-?} ${holder:-?}); the registry is left to its holder" >&2
    return 3
  done
  return 1
}
# Runs command... holding the gate, in a worker that is the gate's holder and
# outlives a killed stack-up: it ignores the signals a terminal or a kill of
# the stand's scripts sends, so the gate stays live until the command (a
# docker start or create the daemon may still carry out) has returned, then
# releases it by id. Returns 3 while another holds the gate, 1 on a failure.
registry_gated() { # command...
  (
    trap '' INT TERM HUP PIPE
    me=$BASHPID rc=0
    gate="$(registry_gate_take "$me")" || exit
    "$@" || rc=1
    stand_docker rm -v "$gate" >/dev/null 2>&1 || rc=1
    exit "$rc"
  )
}
# Holds the gate while a reclamation (or another stack-up) holds it: then
# the registry is not ours to start, nor to wait for.
registry_gate_held() { stand_docker inspect "$REGISTRY_GATE" >/dev/null 2>&1; }

# Runs the stand's registry, on <port> when given, and prints its port: a
# stopped one is started again (on the port it was created with), a missing
# one created anew on the same volume, each decided and done while holding
# the registry gate; one that runs is left as it is. A fresh one gets a port
# the daemon picks, then is created again bound to it, so that a `docker
# start` after a `docker stop` keeps the address settings.yaml holds; a given
# port is printed as it is. Returns
# 3, printing nothing and starting nothing, while another holds the gate (a
# reclamation starts the registry itself). Fails, creating nothing more, at
# the first docker command that fails (it runs in a command substitution,
# where errexit does not hold).
registry_state() { stand_docker inspect -f '{{.State.Running}}' "$REGISTRY_NAME" 2>/dev/null || true; }
registry_up() { # [port]
  local port="${1:-}"
  if [[ "$(registry_state)" != true ]]; then
    registry_gated registry_start "$port" || return
  fi
  # A saved port stays the registry's (a start keeps it): not looked up, as a
  # reclamation's stop would make the lookup fail.
  [[ -n "$port" ]] || { port="$(registry_port)" && [[ -n "$port" ]]; } || return 1
  echo "$port"
}
registry_start() { # [port]; with the gate held
  local port="${1:-}"
  case "$(registry_state)" in
    true) ;;
    false) stand_docker start "$REGISTRY_NAME" >/dev/null || return 1 ;;
    *)
      stand_docker volume create --label "$INSTANCE_LABEL" "$REGISTRY_NAME" >/dev/null || return 1
      registry_run "$port" || return 1
      if [[ -z "$port" ]]; then
        port="$(registry_port)" && [[ -n "$port" ]] || return 1
        stand_docker rm -f "$REGISTRY_NAME" >/dev/null || return 1
        registry_run "$port" || return 1
      fi
      ;;
  esac
}

# The registry's address, host:port, on a host where its loopback-published
# <port> answers /v2/ (from this machine: localhost, or host.docker.internal
# where the daemon runs in a VM, as on OrbStack), whatever SANDCASTLE_PUBLISH_HOST
# names for staging URLs; fails while neither answers.
registry_address() { # port
  local h
  for h in host.docker.internal localhost; do
    http_ok "$h:$1" "" get /v2/ && echo "$h:$1" && return 0
  done
  return 1
}

# Asks the stand's registry for the manifest of <reference>, the full
# reference the events name ([<registry>/]<repository>@<digest>): prints the
# manifest and succeeds when the registry has it; fails naming the status (or
# that the registry does not answer) when not, 2 for a malformed reference.
registry_get() { # reference
  if (($# != 1)); then
    echo "registry-get: give one reference, as the events name it: <registry>/<repository>@sha256:<digest>" >&2
    return 2
  fi
  local ref="${1#"$SANDCASTLE_REGISTRY"/}" code line
  if [[ ! "$ref" =~ ^[a-z0-9][a-z0-9._/-]*@sha256:[0-9a-f]{64}$ ]]; then
    echo "registry-get: give the reference as the events name it, <registry>/<repository>@sha256:<digest>: '$1'" >&2
    return 2
  fi
  { exec 3<>"/dev/tcp/${SANDCASTLE_REGISTRY%:*}/${SANDCASTLE_REGISTRY##*:}"; } 2>/dev/null || {
    echo "registry-get: the registry $SANDCASTLE_REGISTRY does not answer" >&2
    return 1
  }
  printf 'GET /v2/%s/manifests/%s HTTP/1.1\r\nHost: %s\r\nAccept: %s\r\nConnection: close\r\n\r\n' \
    "${ref%@*}" "${ref#*@}" "$SANDCASTLE_REGISTRY" \
    "application/vnd.oci.image.manifest.v1+json, application/vnd.oci.image.index.v1+json" >&3
  read -r -t 10 _ code _ <&3 || code=""
  while IFS= read -r -t 10 line <&3 && [[ -n "${line%$'\r'}" ]]; do :; done
  [[ "$code" != 200 ]] || cat <&3 # the manifest's bytes as served, so they hash to its digest
  exec 3<&-
  [[ "$code" == 200 ]] || {
    echo "registry-get: ${code:-no answer} from $SANDCASTLE_REGISTRY for $ref" >&2
    return 1
  }
}

# Tells whether the registry's storage holds the data of the blob <digest>,
# reading its volume read-only (a container of the registry's image with the
# registry container's volumes, removed after), not over HTTP, so it answers
# while the registry is stopped too: prints `<digest> stored <bytes>` and
# succeeds, or prints `<digest> not stored` and returns 1; 2 for a malformed
# digest, 3 when the volume could not be read.
REGISTRY_BLOBS=/var/lib/registry/docker/registry/v2/blobs
registry_blob() { # digest
  if (($# != 1)) || [[ ! "$1" =~ ^sha256:[0-9a-f]{64}$ ]]; then
    echo "registry-blob: give one digest, sha256:<64 hex>" >&2
    return 2
  fi
  local hex="${1#sha256:}" out
  # Only a lookup that finds no such file is "not stored"; any other failure
  # of it (a directory not readable, a path that is no directory) is exit 3.
  out="$(stand_docker run --rm --label "$INSTANCE_LABEL" --volumes-from "$REGISTRY_NAME:ro" \
    --entrypoint sh "$REGISTRY_IMAGE" -c 'if s="$(stat -c "%F %s" "$1" 2>&1)"; then echo "$s"; else case "$s" in *": No such file or directory"*) echo none ;; *) echo "$s" >&2 ;; esac; fi' \
    sh "$REGISTRY_BLOBS/sha256/${hex:0:2}/$hex/data")" || out=""
  case "$out" in
    none) echo "$1 not stored" && return 1 ;;
    "regular file "[0-9]* | "regular empty file "[0-9]*) echo "$1 stored ${out##* }" ;;
    *) echo "registry-blob: the volume of $REGISTRY_NAME could not be read" >&2 && return 3 ;;
  esac
}


# Runs stack-down holding the registry gate, so that no reclamation is
# under way while the instance is removed (stack-down removes the gate with
# it); while one holds the gate, removes nothing, saying so, and returns 3.
# When the gate could be neither taken nor seen held (docker fails), stack-down
# runs, and keeps the state itself where Docker does not answer.
teardown() {
  local rc=0
  registry_gate_take $$ >/dev/null || rc=$?
  if ((rc == 3)); then
    echo "stack-up: $EPIC_ID is left as it is while its registry gate is held; run stack-up again once it is released" >&2
    return 3
  fi
  "$ROOT/scripts/stack-down.sh" >&2
}

# Ends stack-up with $1 and the last lines of the logs. With TEARDOWN set (a
# fresh start sets it), what was started is removed (teardown); else (a
# restart of serve) the stand stays as it is, its data and running stagings
# with it.
TEARDOWN="" # never inherited from the environment
fail() {
  echo "stack-up: $1; the logs:" >&2
  tail -n 20 "$STACK_DIR"/logs/*.log >&2 || true
  [[ -z "${TEARDOWN:-}" ]] || teardown || true
  exit 1
}

# Starts `command... --listen <address>` as the leader of its own process group
# (job control), so stack-down can end it with every child it starts (converge,
# tofu, buildx), and records "<pid> <start>" in <name>.id and in pids, which
# stack-down reads. Prints the port it logs that it listens on. Its output is
# appended to logs/<name>.log: a restart keeps the earlier lines, and only
# the lines after them tell the port.
start() { # name address command...
  local name="$1" address="$2" log="$STACK_DIR/logs/$1.log" pid port="" from
  shift 2
  from=$(($({ wc -c <"$log"; } 2>/dev/null || echo 0) + 1))
  set -m
  "$@" --listen "$address" >>"$log" 2>&1 </dev/null &
  pid=$!
  set +m
  echo "$pid $(started "$pid")" >"$STACK_DIR/$name.id"
  cat "$STACK_DIR/$name.id" >>"$STACK_DIR/pids"
  until port="$(tail -c "+$from" "$log" | sed -n 's/^listening on 127\.0\.0\.1:\([0-9]*\)$/\1/p')" && [[ -n "$port" ]]; do
    kill -0 "$pid" 2>/dev/null || fail "$name exited"
    ((SECONDS < deadline)) || fail "$name did not listen in 60s"
    pause
  done
  echo "$port"
}

# The process <name>.id records still runs: the same pid with the same start
# (a pid handed to a new process does not count, nor a group whose leader is
# gone while children of it live on).
alive() { # name
  local pid start
  read -r pid start <"$STACK_DIR/$1.id" 2>/dev/null || return 1
  [[ -n "$start" && "$(started "$pid")" == "$start" ]]
}

# What stack-up does with a stand whose stack.env it sourced: `print` its values
# when it answers; `restore` it when one of serve and the fake GitHub is gone
# and the other runs; else `rebuild` it (stack-down, then a fresh start).
stand_plan() {
  local gone=0
  alive serve || gone=$((gone + 1))
  alive github || gone=$((gone + 1))
  if ready "$(port_of "$SANDCASTLE_GITHUB_URL")" "$(port_of "$SANDCASTLE_HEALTH_URL")"; then
    echo print
  elif ((gone == 1)); then
    echo restore
  else
    echo rebuild
  fi
}

# Starts what of the stand is gone (the fake GitHub, then serve) again.
restore() {
  alive github || github_start
  alive serve || restart_serve
}

# Starts serve on <address> with settings.yaml and prints its port, fresh or
# restarted alike through bin/run: with the tool environment the stand saved,
# so serve, its executions and a manual reconcile reach the same daemon and
# tools whatever the starting shell or Docker's current context says.
serve_start() { # address
  start serve "$1" env "$APPROVERS_VAR=$APPROVER" "$RUN" serve --settings "$STACK_DIR/settings.yaml"
}

# A port of 127.0.0.1 nothing listens on: settings.yaml names serve's URL
# before serve binds it. shortcut: another process may bind it between this
# check and serve's start, which then fails and stack-up removes the stand;
# let serve bind port 0 and report its URL once that bites.
free_port() {
  local port i
  for ((i = 0; i < 50; i++)); do
    port=$((20000 + RANDOM % 12000)) # below Linux's ephemeral ports
    if { exec 3<>"/dev/tcp/127.0.0.1/$port"; } 2>/dev/null; then
      exec 3<&-
      continue
    fi
    echo "$port"
    return 0
  done
  return 1
}

# A fresh start's serve: on <port> (stack-up's, chosen before the fake GitHub
# that delivers to it) or a free port, written into settings.yaml as
# public_url (instance_url) and listened on, and prints that port.
serve_fresh() { # github-url registry [port]
  local port="${3:-}"
  [[ -n "$port" ]] || port="$(free_port)" || fail "found no free port for serve"
  stack_settings "$port" "$1" "$2" >"$STACK_DIR/settings.yaml"
  serve_start "127.0.0.1:$port" >/dev/null
  echo "$port"
}

# After a fresh start: waits until the stand is ready, approves the first
# config as the approver (approve_first_config), gets the tokens to print by
# the same exchange as SANDCASTLE_EXCHANGE (of demo-agent's and the
# approver's GitHub tokens), and prints the values of stack.env. With
# SANDCASTLE_UNAPPROVED=1 it approves nothing and prints SANDCASTLE_TOKEN
# empty: demo-agent gets no token while no approved config allows it.
fresh_env() { # serve-port github-url registry
  local token="" approver
  until ready "$(port_of "$2")" "$1"; do
    alive_all
    ((SECONDS < deadline)) || fail "$EPIC_ID did not become ready in 60s"
    pause
  done
  if [[ "$UNAPPROVED" == 1 ]]; then
    echo "stack-up: SANDCASTLE_UNAPPROVED=1: no config is approved; SANDCASTLE_TOKEN is empty until one allowing demo-agent is (then \"\$SANDCASTLE_EXCHANGE\" \"\$SANDCASTLE_GITHUB_TOKEN\")" >&2
  else
    approve_first_config "$1"
    token="$(SANDCASTLE_URL="$(instance_url "$1")" exchange "$GITHUB_TOKEN_ALLOWED")" ||
      fail "the exchange of demo-agent's GitHub token failed"
  fi
  approver="$(SANDCASTLE_URL="$(instance_url "$1")" exchange "$GITHUB_TOKEN_APPROVER")" ||
    fail "the exchange of $APPROVER's GitHub token failed"
  stack_env "$1" "$2" "$token" "$3" "$approver"
}

# Fails when a process stack-up started (pids) has exited.
alive_all() {
  local pid
  while read -r pid _; do kill -0 "$pid" 2>/dev/null || fail "a process of $EPIC_ID exited"; done <"$STACK_DIR/pids"
}

# The CLI as the stand's approver at serve's port, as approver-cli runs it
# (the approver's token directory, no SANDCASTLE_TOKEN), before stack.env,
# where approver-cli reads the URL, is written.
approver_cli() { # serve-port command...
  local url
  url="$(instance_url "$1")"
  shift
  env -u SANDCASTLE_TOKEN SANDCASTLE_URL="$url" SANDCASTLE_TOKEN_DIR="$STACK_DIR/approver-cli-tokens" "$BIN" "$@"
}

# The id of the pending config in the YAML of the CLI's `config` (stdin),
# quoted or not, or nothing.
pending_id() {
  sed -n "/^pending:/,/^[^ ]/ s/^  id: ['\"]\{0,1\}\([0-9a-f]\{16\}\)['\"]\{0,1\}\$/\1/p"
}

# A fresh instance approves nothing until an approver does: the approver's
# CLI logs in by exchange of its GitHub token, waits (until the deadline)
# for the config of the control repository's head to show as pending (serve's
# reconciler pass at its start reads it), and approves that id through
# `approve-config`. Never the Store: what an approver does on any instance.
approve_first_config() { # serve-port
  local out id=""
  printf %s "$GITHUB_TOKEN_APPROVER" | approver_cli "$1" login --github-token >&2 ||
    fail "the login of $APPROVER's CLI failed"
  until out="$(approver_cli "$1" config 2>&1)" && id="$(pending_id <<<"$out")" && [[ -n "$id" ]]; do
    alive_all
    ((SECONDS < deadline)) || fail "no config of $CONTROL_REPO showed as pending in 60s: $out"
    pause
  done
  approver_cli "$1" approve-config "$id" >&2 || fail "$APPROVER's approval of the config $id failed"
  echo "stack-up: $APPROVER approved the config $id of $CONTROL_REPO" >&2
}

# Starts serve again on the stand's address with its settings.yaml (the same
# public URL; the config is the control repository's) and returns once it answers (ready: no token
# needed); data/ with the signing key, the fake GitHub and the running
# executions stay. A failure leaves the stand as it is.
# serve runs with the tool environment the stand saved in bin/run (serve_start), not this
# shell's: the restarted serve and a manual reconcile reach the same daemon
# and tools.
restart_serve() {
  local port
  port="$(port_of "$SANDCASTLE_HEALTH_URL")"
  echo "stack-up: serve of $EPIC_ID is gone; starting it again on port $port" >&2
  TEARDOWN=""
  deadline=$((SECONDS + 60))
  serve_start "127.0.0.1:$port" >/dev/null
  until ready "$(port_of "$SANDCASTLE_GITHUB_URL")" "$port"; do
    alive serve || fail "serve exited"
    ((SECONDS < deadline)) || fail "serve did not answer in 60s"
    pause
  done
}

# Stops the fake GitHub alone (its process group), as when GitHub does not
# answer: serve, data/ and the running stagings stay. github_start (or
# stack-up) starts it again.
github_stop() {
  local pid _start
  if ! alive github; then
    echo "the fake GitHub of $EPIC_ID is not running" >&2
    return 0
  fi
  read -r pid _start <"$STACK_DIR/github.id"
  deadline=$((SECONDS + 10))
  kill -TERM -- "-$pid" 2>/dev/null || true
  while alive github; do
    ((SECONDS < deadline)) || kill -KILL -- "-$pid" 2>/dev/null || true
    pause
  done
  echo "the fake GitHub of $EPIC_ID stopped; $SANDCASTLE_GITHUB_START starts it again" >&2
}

# Starts the fake GitHub on <address>, serving demo/repos and the control
# repository (CONTROL_DIR) with the stand's
# App (its client id, and the file of its client secret, which it reads at
# every start) and its installation (delivering to serve's WEBHOOK_PATH at
# <serve-port>, with the files of the webhook secret and the bot's token),
# and prints its port.
github_launch() { # address serve-port
  start github "$1" "$BIN" fake-github --repos "$ROOT/demo/repos" --repos "$CONTROL_DIR" \
    --client-id "$APP_CLIENT_ID" --client-secret-file "$APP_SECRET_FILE" \
    --webhook-url "$(instance_url "$2")$WEBHOOK_PATH" \
    --webhook-secret-file "$WEBHOOK_SECRET_FILE" --bot-token-file "$BOT_TOKEN_FILE" \
    --default-branches "$DEFAULT_BRANCHES"
}

# Starts the fake GitHub again on the address stack.env records, serving
# demo/repos as at the stand's start (a ref's SHA is a hash of its files), and
# returns once it listens; a failure leaves the rest of the stand as it is.
github_start() {
  local port
  port="$(port_of "$SANDCASTLE_GITHUB_URL")"
  if alive github; then
    echo "the fake GitHub of $EPIC_ID runs already" >&2
    return 0
  fi
  TEARDOWN=""
  deadline=$((SECONDS + 60))
  github_launch "127.0.0.1:$port" "$(port_of "$SANDCASTLE_URL")" >/dev/null
  echo "the fake GitHub of $EPIC_ID serves on port $port again" >&2
}
