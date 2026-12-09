# A part of scripts/stack-lib.sh, which sources it: the stand's processes
# (serve and the fake GitHub), their start, restart and stop.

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
  cli_lines
  stack_env "$1" "$2" "$token" "$3" "$approver"
}

# Names each CLI of the stand and how it logs in, on stderr, at every start
# of stack-up (fresh or reused): a CLI is logged in when its token
# directory holds a login. demo-agent's stays logged out at a fresh start.
# Then the approver's step once the first staging waits for approval.
cli_lines() {
  cli_line "$APPROVER" SANDCASTLE_APPROVER_CLI SANDCASTLE_APPROVER_LOGIN "$STACK_DIR/approver-cli-tokens" ""
  cli_line demo-agent SANDCASTLE_CLI SANDCASTLE_LOGIN "$STACK_DIR/cli-tokens" " (or export SANDCASTLE_TOKEN)"
  echo "stack-up: once the example's first staging waits for approval (awaiting_approval), $APPROVER approves it, <id> its approval.id: $(approve_step)" >&2
}

# The approver's step on a staging that waits for approval: the exact
# command, its <id> the result block's approval.id (stack_env prints it as
# SANDCASTLE_APPROVE).
approve_step() { echo "$(script_path approver-cli) approve <id>"; }

cli_line() { # account cli-var login-var token-dir alternative
  local cli="\"\$$2\"" login="\"\$$3\""
  if [[ -n "$(ls -A "$4" 2>/dev/null)" ]]; then
    echo "stack-up: $1's CLI ($cli) is logged in; $login logs it in again" >&2
  else
    echo "stack-up: $1's CLI ($cli) is not logged in: run $login once$5 to act as $1" >&2
  fi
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
  # the CLI's own "logged in to <url>" names no account: cli_lines says whose
  out="$(printf %s "$GITHUB_TOKEN_APPROVER" | approver_cli "$1" login --github-token 2>&1)" ||
    fail "the login of $APPROVER's CLI failed: $out"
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

# Starts the fake GitHub on <address>, serving demo/repos, the control
# repository (CONTROL_DIR) and the roots example's (PLATFORM_DIR) with the stand's
# App (its client id, and the file of its client secret, which it reads at
# every start) and its installation (delivering to serve's WEBHOOK_PATH at
# <serve-port> with the file of the webhook secret; the App's id and the
# file of its public key, its tokens living TOKEN_LIFETIME), and prints its
# port.
github_launch() { # address serve-port
  start github "$1" "$BIN" fake-github --repos "$ROOT/demo/repos" --repos "$CONTROL_DIR" --repos "$PLATFORM_DIR" \
    --client-id "$APP_CLIENT_ID" --client-secret-file "$APP_SECRET_FILE" \
    --webhook-url "$(instance_url "$2")$WEBHOOK_PATH" \
    --webhook-secret-file "$WEBHOOK_SECRET_FILE" \
    --app-id "$APP_ID" --app-public-key-file "$APP_PUBLIC_KEY_FILE" \
    --token-lifetime "$TOKEN_LIFETIME" \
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
