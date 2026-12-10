# A part of scripts/stack-lib.sh, which sources it: the stand's scripts, the
# approver's login, the stack's and the config's changes, and the values
# stack-up prints.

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
# - agent-login: cli's login as demo-agent by exchange of demo-agent's
#   GitHub token;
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
#   URL);
# - base-move: base_move of its arguments (commit, or head <number>): a move
#   of the roots example's base by someone else, armed for Sandcastle's next
#   advance of it (stack-lib/roots.sh);
# - roots-slow, roots-interrupt, roots-drift: roots_slow, roots_interrupt and
#   roots_drift (its argument network or app) of the roots example: the next
#   apply made slow, a running apply killed, a root changed outside
#   Sandcastle (stack-lib/roots.sh).
# Each is printed as a path that needs no quoting, so that it also runs as
# `eval "$SANDCASTLE_RECONCILE"` once stack.env is evaluated: where the stand's
# directory needs quoting (a space in XDG_STATE_HOME, say), that path is a link
# to the script in a directory of this user's under TMPDIR (or /tmp, when
# TMPDIR needs quoting too), named by EPIC_ID. The directory and the links'
# name are SCRIPTS_DIR and SCRIPTS_KEY, which the Google Cloud stand's scripts
# (stack-lib/gcp-roots.sh) set to their own.
RUN="$STACK_DIR/bin/run"
SCRIPTS_DIR="$STACK_DIR"
SCRIPTS_KEY="$EPIC_ID"
script_path() { # name
  local p="$SCRIPTS_DIR/$1" t="${TMPDIR:-/tmp}"
  [[ "$(printf %q "$p")" == "$p" ]] && echo "$p" && return
  [[ "$(printf %q "$t")" == "$t" ]] || t=/tmp
  echo "$t/sandcastle-$(id -u)/$SCRIPTS_KEY-$1"
}
# Makes the link of each script <name> of SCRIPTS_DIR whose path is one.
link_scripts() { # name...
  local name link
  for name in "$@"; do
    link="$(script_path "$name")"
    [[ "$link" != "$SCRIPTS_DIR/$name" ]] || continue
    mkdir -p -m 700 "${link%/*}"
    # a directory someone else made could redirect the link
    [[ -O "${link%/*}" ]] || { echo "${link%/*} is not this user's" >&2; return 1; }
    ln -sfn "$SCRIPTS_DIR/$name" "$link"
  done
}
# Removes those links.
unlink_scripts() { # name...
  local name link
  for name in "$@"; do
    link="$(script_path "$name")"
    [[ "$link" == "$SCRIPTS_DIR/$name" ]] || rm -f "$link"
  done
}
stack_scripts() {
  local action
  mkdir -p "$STACK_DIR/bin"
  printf '#!/usr/bin/env bash\nexec env %s %q "$@"\n' "$(tool_env)" "$BIN" >"$RUN"
  printf '#!/usr/bin/env bash\nexec env %s "$@"\n' "$(tool_env)" >"$STACK_DIR/bin/tools"
  # only serve gets the approvers (serve_start), whatever the caller exports
  printf '#!/usr/bin/env bash\nexec env -u %s %q reconcile --settings %q\n' "$APPROVERS_VAR" "$RUN" "$STACK_DIR/settings.yaml" \
    >"$STACK_DIR/reconcile"
  for action in github-stop github-start registry-get registry-blob exchange redeem refresh agent-login approver-login stack-change config-change iac-source comment base-move roots-slow roots-interrupt roots-drift; do
    printf '#!/usr/bin/env bash\nset -euo pipefail\nexport EPIC_ID=%q XDG_STATE_HOME=%q\nsource %q\nsource "$STACK_DIR/stack.env"\n%s "$@"\n' \
      "$EPIC_ID" "${XDG_STATE_HOME:-$HOME/.local/state}" "$ROOT/scripts/stack-lib.sh" "${action/-/_}" \
      >"$STACK_DIR/$action"
  done
  # the CLI: the stand's binary, its URL and throwaway token directory unless
  # the caller exports others; it does not source stack.env, whose
  # SANDCASTLE_TOKEN would override a stored token; the quoted directory is
  # assigned first, since a %q inside "${…:-…}" keeps its backslashes
  # SANDCASTLE_LOGIN, its login script, is what its no-token hint names
  printf '#!/usr/bin/env bash\nset -euo pipefail\nurl="$(sed -n "s/^SANDCASTLE_URL=//p" %q)" dir=%q login=%q\nexport SANDCASTLE_URL="${SANDCASTLE_URL:-$url}" SANDCASTLE_TOKEN_DIR="${SANDCASTLE_TOKEN_DIR:-$dir}" SANDCASTLE_LOGIN="${SANDCASTLE_LOGIN:-$login}"\nexec %q "$@"\n' \
    "$STACK_DIR/stack.env" "$STACK_DIR/cli-tokens" "$(script_path agent-login)" "$BIN" >"$STACK_DIR/cli"
  # the approver's CLI: nothing the caller exports chooses its account or
  # the login its hint names
  printf '#!/usr/bin/env bash\nset -euo pipefail\nurl="$(sed -n "s/^SANDCASTLE_URL=//p" %q)"\nexec env -u SANDCASTLE_TOKEN SANDCASTLE_URL="$url" SANDCASTLE_TOKEN_DIR=%q SANDCASTLE_LOGIN=%q %q "$@"\n' \
    "$STACK_DIR/stack.env" "$STACK_DIR/approver-cli-tokens" "$(script_path approver-login)" "$BIN" >"$STACK_DIR/approver-cli"
  chmod u+x "$RUN" "$STACK_DIR/bin/tools" "$STACK_DIR/reconcile" "$STACK_DIR/cli" "$STACK_DIR/approver-cli" "$STACK_DIR"/{github-stop,github-start,registry-get,registry-blob,exchange,redeem,refresh,agent-login,approver-login,stack-change,config-change,iac-source,comment,base-move,roots-slow,roots-interrupt,roots-drift}
  link_scripts $STAND_SCRIPTS
}

# The scripts stack_scripts writes that stack-up prints, and stack-down unlinks.
STAND_SCRIPTS="reconcile github-stop github-start registry-get registry-blob exchange redeem refresh cli agent-login approver-cli approver-login stack-change config-change iac-source comment base-move roots-slow roots-interrupt roots-drift"

# Logs the stand's CLI (cli) in as demo-agent by exchanging demo-agent's
# GitHub token, given on its standard input, and says whom it logged in.
agent_login() {
  printf %s "$GITHUB_TOKEN_ALLOWED" | "$STACK_DIR/cli" login --github-token "$@" || return
  echo "agent-login: logged in as demo-agent"
}

# Logs the approver's CLI (approver-cli) in by exchanging the approver's
# GitHub token, given on its standard input, and says whom it logged in.
approver_login() {
  printf %s "$GITHUB_TOKEN_APPROVER" | "$SCRIPTS_DIR/approver-cli" login --github-token "$@" || return
  echo "approver-login: logged in as $APPROVER"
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
    SANDCASTLE_LOGIN "$(script_path agent-login)" \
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
  printf "SANDCASTLE_APPROVE='%s'\n" "$(approve_step)"
  create_app_line SANDCASTLE_CREATE_APP "$(script_path cli)" "$(instance_url "$1")" "$2" --data "$STACK_DIR/created-app"
}

# The line <key> of the command, ready to copy or `eval`, that creates a GitHub
# App of the instance at <url> on the fake GitHub at <github-url>, beside the
# stand's own, its values going to the directory <dir> that --data or
# --bootstrap (<option>) names.
create_app_line() { # key cli url github-url option dir
  local command
  command="$(printf '%s create-app --url %q --name sandcastle-demo %s %q --github-api %q --github-web %q' "$2" "$3" "$5" "$6" "$4" "$4")"
  printf '%s=%s\n' "$1" "${command@Q}"
}
