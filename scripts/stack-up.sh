#!/usr/bin/env bash
# Starts a local sandcastle instance in the background: the fake GitHub serving
# fixtures/github and `sandcastle serve` with the local adapter. Keyed by
# EPIC_ID (default key `local`); safe to run again. Prints, one per line:
# SANDCASTLE_REST_URL, SANDCASTLE_MCP_URL, SANDCASTLE_TOKEN,
# SANDCASTLE_GITHUB_URL, SANDCASTLE_DATA_DIR, SANDCASTLE_INSTANCE.
# SANDCASTLE_RECONCILE_EVERY (seconds, default 3) is the reconciler tick of the
# serve it starts; a serve already running keeps the tick it started with.
# SANDCASTLE_TTL (default 72h) is the `limits.ttl` written into a new
# config.yaml; an existing one is kept (scripts/restart-serve.sh changes it).
# SANDCASTLE_BIN runs another sandcastle binary (e.g. the milestone-5 build of
# scripts/build-milestone-5.sh) instead of building this checkout's.
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/instance.sh"
cd "$ROOT"

log() { echo "stack-up: $*" >&2; }
TTL="${SANDCASTLE_TTL:-72h}"
check_ttl "$TTL" || { log "SANDCASTLE_TTL=$TTL is not a duration like 90s, 2m, 72h or 3d"; exit 1; }

# Tests do not go into the binary, so a newer test file is no reason to build.
if [ -n "${SANDCASTLE_BIN:-}" ]; then
  [ -x "$BIN" ] || { log "SANDCASTLE_BIN=$BIN is not an executable"; exit 1; }
elif [ ! -x "$BIN" ] || [ -n "$(find crates Cargo.toml Cargo.lock -name tests -prune -o -type f -newer "$BIN" -print -quit)" ]; then
  log "building sandcastle"
  # Through mise, so the pinned toolchain builds it whatever cargo PATH finds first.
  if command -v mise >/dev/null; then
    mise x -- cargo build --quiet -p sandcastle >&2
  else
    cargo build --quiet -p sandcastle >&2
  fi
fi

# Child processes (converge, tofu, buildx) run outside the repository, where
# mise shims do not resolve: hand them absolute paths.
tool() { mise which "$1" 2>/dev/null || command -v "$1"; }
export SANDCASTLE_TOFU SANDCASTLE_BUILDX
SANDCASTLE_TOFU="$(tool tofu)"
SANDCASTLE_BUILDX="$(tool buildx)"

mkdir -p "$DATA/logs"

# Starts "$@" detached from this shell, its pid in $DATA/$name.pid.
start() {
  local name="$1"
  shift
  rm -f "$DATA/$name.addr"
  if command -v setsid >/dev/null; then
    setsid "$@" </dev/null >>"$DATA/logs/$name.log" 2>&1 &
  else
    nohup "$@" </dev/null >>"$DATA/logs/$name.log" 2>&1 &
  fi
  echo $! >"$DATA/$name.pid"
}

# Waits until $DATA/$1.addr exists, then until `curl` with the rest of the
# arguments prints the expected HTTP status ($2) for the URL built from it.
wait_answer() {
  local name="$1" want="$2" path="$3" code=""
  for _ in $(seq 1 300); do
    if [ -f "$DATA/$name.addr" ]; then
      code="$(curl -s -o /dev/null -w '%{http_code}' -X "${4:-GET}" "http://$(cat "$DATA/$name.addr")$path" || true)"
      [ "$code" = "$want" ] && return 0
    fi
    # Alive is enough here: just after start the pid may still be the shell's
    # fork, whose command line does not name the data directory yet.
    kill -0 "$(cat "$DATA/$name.pid")" 2>/dev/null || { log "$name exited; see $DATA/logs/$name.log"; tail -n 20 "$DATA/logs/$name.log" >&2; exit 1; }
    sleep 0.2
  done
  log "$name does not answer (last status: ${code:-none}); see $DATA/logs/$name.log"
  exit 1
}

if ! ours "$DATA/github.pid"; then
  log "starting the fake GitHub"
  start github "$BIN" fake-github --data-dir "$DATA" --fixtures "$ROOT/fixtures/github"
fi
wait_answer github 200 /repos/sandcastle-fixtures/hello
GITHUB_URL="http://$(cat "$DATA/github.addr")"

if [ ! -f "$DATA/token" ]; then
  (umask 077 && head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n' >"$DATA/token")
fi

if [ ! -f "$DATA/config.yaml" ]; then
  log "writing the configuration"
  HOST="$("$BIN" published-host --instance "$KEY")"
  cat >"$DATA/config.yaml.tmp" <<EOF
version: 1
cloud:
  adapter: local
iac: {binary: tofu, version: 1.13.11}
allow: [sandcastle-dev]
limits: {stagings: 6, ttl: $TTL}
repos: [sandcastle-fixtures/infra, sandcastle-fixtures/hello, sandcastle-fixtures/world]
env:
  TF_VAR_instance: "$KEY"
  TF_VAR_host: "$HOST"
stack: {repo: sandcastle-fixtures/infra, path: stack}
services:
  hello: {repo: sandcastle-fixtures/hello, module: deploy, build: {dockerfile: Dockerfile}}
  world: {repo: sandcastle-fixtures/world, module: deploy, build: {dockerfile: Dockerfile}}
roots: []
EOF
  mv "$DATA/config.yaml.tmp" "$DATA/config.yaml"
fi

if ! ours "$DATA/serve.pid"; then
  log "starting serve"
  start serve "$BIN" serve --data-dir "$DATA" --instance "$KEY" --github-url "$GITHUB_URL" \
    --reconcile-every "${SANDCASTLE_RECONCILE_EVERY:-3}"
fi
wait_answer serve 200 /v1/health
wait_answer serve 401 /mcp POST
REST_URL="http://$(cat "$DATA/serve.addr")"

echo "SANDCASTLE_REST_URL=$REST_URL"
echo "SANDCASTLE_MCP_URL=$REST_URL/mcp"
echo "SANDCASTLE_TOKEN=$(cat "$DATA/token")"
echo "SANDCASTLE_GITHUB_URL=$GITHUB_URL"
echo "SANDCASTLE_DATA_DIR=$DATA"
echo "SANDCASTLE_INSTANCE=$KEY"
