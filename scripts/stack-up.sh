#!/usr/bin/env bash
# Starts a local sandcastle instance for EPIC_ID in the background: `serve` on
# the local adapter and a fake GitHub serving demo/repos. Returns once
# /v1/health answers and /mcp accepts the token, and prints (stdout, one
# KEY=value per line, `eval`-able; logs go to stderr):
#   SANDCASTLE_EPIC_ID, SANDCASTLE_MCP_URL, SANDCASTLE_HEALTH_URL,
#   SANDCASTLE_TOKEN, SANDCASTLE_GITHUB_URL, SANDCASTLE_DATA_DIR
# SANDCASTLE_PUBLISH_HOST overrides the host name in staging URLs.
# Running it again for a live instance prints the same values.
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/stack-lib.sh"
cd "$ROOT"
# Children (converge, tofu, buildx) run outside the repository, where mise's
# shims find no version: hand them the real tool paths.
if command -v mise >/dev/null; then eval "$(mise env -s bash)"; fi

BASE="http://127.0.0.1:$SERVE_PORT"
HEALTH_URL="$BASE/v1/health"
MCP_URL="$BASE/mcp"
GITHUB_URL="http://127.0.0.1:$GITHUB_PORT"

http_code() { curl -sS -o /dev/null -w '%{http_code}' --max-time 5 "$@" 2>/dev/null || true; }

mcp_accepts() {
  http_code -X POST "$MCP_URL" -H "authorization: Bearer $1" \
    -H 'content-type: application/json' -H 'accept: application/json, text/event-stream' \
    -H 'mcp-protocol-version: 2026-07-28' -H 'mcp-method: tools/list' \
    -d '{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{"_meta":{
      "io.modelcontextprotocol/protocolVersion":"2026-07-28",
      "io.modelcontextprotocol/clientInfo":{"name":"stack-up","version":"0"},
      "io.modelcontextprotocol/clientCapabilities":{}}}}'
}

if [[ -f "$STACK_DIR/stack.env" ]]; then
  if [[ "$(http_code "$HEALTH_URL")" == 200 ]]; then
    cat "$STACK_DIR/stack.env"
    exit 0
  fi
  echo "stack-up: $EPIC_ID left over and not answering; removing it first" >&2
fi
[[ -d "$STACK_DIR" ]] && "$ROOT/scripts/stack-down.sh" >&2

for tool in cargo docker tofu buildx curl; do
  command -v "$tool" >/dev/null || { echo "stack-up: $tool is not on PATH" >&2; exit 1; }
done
docker info >/dev/null 2>&1 || { echo "stack-up: Docker is not reachable" >&2; exit 1; }

cargo build --locked -p sandcastle >&2
mkdir -p "$STACK_DIR"/{bin,logs,data}
cp target/debug/sandcastle "$STACK_DIR/bin/sandcastle"
# Where the daemon's published ports answer: on this machine, unless it runs
# beside the daemon (in a container, or Docker Desktop/OrbStack's VM).
PUBLISH_HOST="${SANDCASTLE_PUBLISH_HOST:-}"
if [[ -z "$PUBLISH_HOST" ]]; then
  if getent hosts host.docker.internal >/dev/null 2>&1; then PUBLISH_HOST=host.docker.internal; else PUBLISH_HOST=localhost; fi
fi
TOKEN="$(od -An -N24 -tx1 /dev/urandom | tr -d ' \n')"

cat >"$STACK_DIR/config.yaml" <<YAML
version: 1
cloud:
  adapter: local
  local: {instance: "$EPIC_ID", data: "$STACK_DIR/data"}
iac: {binary: tofu, version: 1.13.11}
allow: [demo-agent]
tokens: {demo-agent: "$TOKEN"}
github: {url: "$GITHUB_URL"}
repos: [demo/infra, demo/hello]
env: {TF_VAR_instance: "$EPIC_ID", TF_VAR_host: "$PUBLISH_HOST"}
stack: {repo: demo/infra, path: stack}
services:
  hello: {repo: demo/hello, build: {dockerfile: Dockerfile}}
YAML

# Each process leads its own session, so stack-down can end it with every
# child it started (converge, tofu, buildx).
start() {
  local name="$1"; shift
  if command -v setsid >/dev/null; then
    setsid "$@" >"$STACK_DIR/logs/$name.log" 2>&1 </dev/null &
  else
    nohup "$@" >"$STACK_DIR/logs/$name.log" 2>&1 </dev/null &
  fi
  echo "$!" >>"$STACK_DIR/pids"
}
start github "$STACK_DIR/bin/sandcastle" fake-github --repos "$ROOT/demo/repos" --listen "127.0.0.1:$GITHUB_PORT"
start serve "$STACK_DIR/bin/sandcastle" serve --config "$STACK_DIR/config.yaml" --listen "127.0.0.1:$SERVE_PORT"

ready() {
  [[ "$(http_code "$GITHUB_URL/repos/demo/hello")" == 200 ]] &&
    [[ "$(http_code "$HEALTH_URL")" == 200 ]] &&
    [[ "$(mcp_accepts "$TOKEN")" == 200 ]]
}
for _ in $(seq 300); do
  ready && break
  while read -r pid; do
    if ! kill -0 "$pid" 2>/dev/null; then
      echo "stack-up: a process of $EPIC_ID exited; its log:" >&2
      tail -n 20 "$STACK_DIR"/logs/*.log >&2
      "$ROOT/scripts/stack-down.sh" >&2
      exit 1
    fi
  done <"$STACK_DIR/pids"
  sleep 0.2
done
if ! ready; then
  echo "stack-up: $EPIC_ID did not become ready in 60s" >&2
  "$ROOT/scripts/stack-down.sh" >&2
  exit 1
fi

cat >"$STACK_DIR/stack.env" <<ENV
SANDCASTLE_EPIC_ID=$EPIC_ID
SANDCASTLE_MCP_URL=$MCP_URL
SANDCASTLE_HEALTH_URL=$HEALTH_URL
SANDCASTLE_TOKEN=$TOKEN
SANDCASTLE_GITHUB_URL=$GITHUB_URL
SANDCASTLE_DATA_DIR=$STACK_DIR
ENV
cat "$STACK_DIR/stack.env"
