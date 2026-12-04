#!/usr/bin/env bash
# Starts a local sandcastle instance for EPIC_ID in the background: `serve` on
# the local adapter and a fake GitHub serving demo/repos, each on a free port
# the system assigns, recorded in the instance's directory. Returns once the
# fake GitHub serves demo/hello, /v1/health answers and an MCP tools/list with
# the token lists the tools, within 60s, and prints (stdout, one shell-quoted
# KEY=value per line, `eval`-able; logs go to stderr):
#   SANDCASTLE_EPIC_ID, SANDCASTLE_MCP_URL, SANDCASTLE_HEALTH_URL,
#   SANDCASTLE_TOKEN, SANDCASTLE_GITHUB_URL, SANDCASTLE_DATA_DIR
# SANDCASTLE_PUBLISH_HOST overrides the host name in staging URLs.
# Running it again for a live instance prints the same values.
set -euo pipefail
umask 077 # the token is in config.yaml and stack.env
source "$(dirname "${BASH_SOURCE[0]}")/stack-lib.sh"
cd "$ROOT"
# Children (converge, tofu, buildx) run outside the repository, where mise's
# shims find no version: hand them the real tool paths.
if command -v mise >/dev/null; then eval "$(mise env -s bash)"; fi

# HTTP over bash's /dev/tcp: no client to install, and the token never shows in
# a process's arguments. Succeeds when the answer is 200 and, given a needle,
# its body holds it (an empty needle: any body); gives up at the deadline.
http_ok() { # port needle request-command...
  local left=$((deadline - SECONDS)) line code
  ((left > 0)) || return 1
  { exec 3<>"/dev/tcp/127.0.0.1/$1"; } 2>/dev/null || return 1
  "${@:3}" >&3
  read -r -t "$left" _ code _ <&3 || code=""
  if [[ "$code" == 200 && -n "$2" ]]; then
    code=""
    while left=$((deadline - SECONDS)) && ((left > 0)) && read -r -t "$left" line <&3; do
      [[ "$line" == *"$2"* ]] && code=200 && break
    done
  fi
  exec 3<&-
  [[ "$code" == 200 ]]
}
get() { printf 'GET %s HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n' "$1"; }
tools_list() {
  local body='{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientInfo":{"name":"stack-up","version":"0"},"io.modelcontextprotocol/clientCapabilities":{}}}}'
  printf 'POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nAuthorization: Bearer %s\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nMcp-Protocol-Version: 2026-07-28\r\nMcp-Method: tools/list\r\nContent-Length: %s\r\n\r\n%s' \
    "$1" "${#body}" "$body"
}
ready() { # github-port serve-port token
  http_ok "$1" "" get /repos/demo/hello &&
    http_ok "$2" "" get /v1/health &&
    http_ok "$2" '"wait_staging"' tools_list "$3"
}
port_of() { local p="${1#http://127.0.0.1:}"; echo "${p%%/*}"; }

if [[ -f "$STACK_DIR/stack.env" ]]; then
  source "$STACK_DIR/stack.env"
  deadline=$((SECONDS + 10))
  if ready "$(port_of "$SANDCASTLE_GITHUB_URL")" "$(port_of "$SANDCASTLE_HEALTH_URL")" "$SANDCASTLE_TOKEN"; then
    cat "$STACK_DIR/stack.env"
    exit 0
  fi
  echo "stack-up: $EPIC_ID left over and not answering; removing it first" >&2
fi
[[ -d "$STACK_DIR" ]] && "$ROOT/scripts/stack-down.sh" >&2

for tool in cargo docker tofu buildx; do
  command -v "$tool" >/dev/null || { echo "stack-up: $tool is not on PATH" >&2; exit 1; }
done
docker info >/dev/null 2>&1 || { echo "stack-up: Docker is not reachable" >&2; exit 1; }

cargo build --locked -p sandcastle >&2
mkdir -p "$STACK_DIR"/{bin,logs,data}
cp target/debug/sandcastle "$BIN"
# Where the daemon's published ports answer: on this machine, unless it runs
# beside the daemon (in a container, or Docker Desktop/OrbStack's VM).
PUBLISH_HOST="${SANDCASTLE_PUBLISH_HOST:-}"
if [[ -z "$PUBLISH_HOST" ]]; then
  if getent hosts host.docker.internal >/dev/null 2>&1; then PUBLISH_HOST=host.docker.internal; else PUBLISH_HOST=localhost; fi
fi
TOKEN="$(od -An -N24 -tx1 /dev/urandom | tr -d ' \n')"

deadline=$((SECONDS + 60))
fail() {
  echo "stack-up: $1; the logs:" >&2
  tail -n 20 "$STACK_DIR"/logs/*.log >&2 || true
  "$ROOT/scripts/stack-down.sh" >&2
  exit 1
}
# Each process leads its own process group (job control), so stack-down can end
# it with every child it starts (converge, tofu, buildx). It binds port 0 and
# logs the port the system chose. Prints that port.
start() {
  local name="$1" log="$STACK_DIR/logs/$1.log" pid port=""
  shift
  set -m
  "$@" --listen 127.0.0.1:0 >"$log" 2>&1 </dev/null &
  pid=$!
  set +m
  echo "$pid $(started "$pid")" >>"$STACK_DIR/pids"
  until port="$(sed -n 's/^listening on 127\.0\.0\.1:\([0-9]*\)$/\1/p' "$log")" && [[ -n "$port" ]]; do
    kill -0 "$pid" 2>/dev/null || fail "$name exited"
    ((SECONDS < deadline)) || fail "$name did not listen in 60s"
    sleep 0.2
  done
  echo "$port"
}
GITHUB_PORT="$(start github "$BIN" fake-github --repos "$ROOT/demo/repos")"
GITHUB_URL="http://127.0.0.1:$GITHUB_PORT"

# YAML double-quoted scalar, so a path keeps any character.
q() { local s="${1//\\/\\\\}"; s="${s//\"/\\\"}"; s="${s//$'\n'/\\n}"; printf '"%s"' "${s//$'\t'/\\t}"; }
cat >"$STACK_DIR/config.yaml" <<YAML
version: 1
cloud:
  adapter: local
  local: {instance: $(q "$EPIC_ID"), data: $(q "$STACK_DIR/data")}
iac: {binary: tofu, version: 1.13.11}
allow: [demo-agent]
tokens: {demo-agent: $(q "$TOKEN")}
github: {url: $(q "$GITHUB_URL")}
repos: [demo/infra, demo/hello]
env: {TF_VAR_instance: $(q "$EPIC_ID"), TF_VAR_host: $(q "$PUBLISH_HOST")}
stack: {repo: demo/infra, path: stack}
services:
  hello: {repo: demo/hello, build: {dockerfile: Dockerfile}}
YAML
SERVE_PORT="$(start serve "$BIN" serve --config "$STACK_DIR/config.yaml")"

until ready "$GITHUB_PORT" "$SERVE_PORT" "$TOKEN"; do
  while read -r pid _; do kill -0 "$pid" 2>/dev/null || fail "a process of $EPIC_ID exited"; done <"$STACK_DIR/pids"
  ((SECONDS < deadline)) || fail "$EPIC_ID did not become ready in 60s"
  sleep 0.2
done

printf '%s=%q\n' \
  SANDCASTLE_EPIC_ID "$EPIC_ID" \
  SANDCASTLE_MCP_URL "http://127.0.0.1:$SERVE_PORT/mcp" \
  SANDCASTLE_HEALTH_URL "http://127.0.0.1:$SERVE_PORT/v1/health" \
  SANDCASTLE_TOKEN "$TOKEN" \
  SANDCASTLE_GITHUB_URL "$GITHUB_URL" \
  SANDCASTLE_DATA_DIR "$STACK_DIR" >"$STACK_DIR/stack.env"
cat "$STACK_DIR/stack.env"
