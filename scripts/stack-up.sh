#!/usr/bin/env bash
# Starts a local sandcastle instance in the background: the fake GitHub serving
# fixtures/github, the fake OpenTofu release server and `sandcastle serve` with
# the local adapter. Keyed by EPIC_ID (default key `local`); safe to run again.
# Prints, one per line: SANDCASTLE_REST_URL, SANDCASTLE_MCP_URL,
# SANDCASTLE_TOKEN, SANDCASTLE_GITHUB_URL, SANDCASTLE_DATA_DIR,
# SANDCASTLE_INSTANCE, SANDCASTLE_RELEASES_URL (the fake release server; absent
# when SANDCASTLE_BIN has none) and SANDCASTLE_RELEASE_SOURCE (the base URL
# serve and its converges download OpenTofu releases from).
# SANDCASTLE_RELEASE_SOURCE chooses that source when serve starts: `public`
# (the default: the OpenTofu releases on GitHub), `fake` (the fake release
# server), `unreachable` (a refused address) or an http(s) URL. It is kept in
# $DATA/release-source; unset, a later start keeps it; a serve already running
# keeps its own (scripts/restart-serve.sh switches it). The fake release server
# serves synthetic releases (`9.9.8-synthetic`, `9.9.9-mismatch`) and the real
# assets under SANDCASTLE_TOFU_RELEASES_DIR (scripts/fetch-tofu-release.sh).
# SANDCASTLE_IAC_VERSION (default 1.13.11, `none`: no `iac` key) is the
# `iac.version` of a new config.yaml (scripts/set-iac.sh changes it).
# SANDCASTLE_RECONCILE_EVERY (seconds, default 3) is the reconciler tick of the
# serve it starts; a serve already running keeps the tick it started with.
# SANDCASTLE_TTL (default 72h) is the `limits.ttl` written into a new
# config.yaml; an existing one is kept (scripts/restart-serve.sh changes it).
# SANDCASTLE_BIN runs another sandcastle binary (e.g. the milestone-5 build of
# scripts/build-milestone-5.sh) instead of building this checkout's.
# SANDCASTLE_TOFU (an absolute path, default the mise-pinned tofu) is the
# instance's default binary; scripts/reconcile.sh takes it the same way.
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/instance.sh"
cd "$ROOT"

log() { echo "stack-up: $*" >&2; }
TTL="${SANDCASTLE_TTL:-72h}"
check_ttl "$TTL" || { log "SANDCASTLE_TTL=$TTL is not a duration like 90s, 2m, 72h or 3d"; exit 1; }
SOURCE="${SANDCASTLE_RELEASE_SOURCE:-}"
[ -z "$SOURCE" ] || check_release_source "$SOURCE" ||
  { log "SANDCASTLE_RELEASE_SOURCE=$SOURCE is not public, fake, unreachable or an http(s) URL"; exit 1; }
IAC_VERSION="${SANDCASTLE_IAC_VERSION:-1.13.11}"
check_yaml_value "$IAC_VERSION" || { log "SANDCASTLE_IAC_VERSION has a quote, backslash or control character"; exit 1; }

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
SANDCASTLE_TOFU="${SANDCASTLE_TOFU:-$(tool tofu)}"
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

# A binary of an earlier milestone (SANDCASTLE_BIN) has no fake release server.
if "$BIN" fake-releases --help >/dev/null 2>&1; then
  if ! ours "$DATA/releases.pid"; then
    log "starting the fake release server"
    start releases "$BIN" fake-releases --data-dir "$DATA" --releases "$TOFU_RELEASES_DIR"
    RELEASES_STARTED=1
  fi
  wait_answer releases 200 /counts
fi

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
$([ "$IAC_VERSION" = none ] || echo "iac: {binary: \"tofu\", version: \"$IAC_VERSION\"}")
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

# A serve on the fake source of a release server that died would download from
# its dead port: restart it onto the new one.
if [ -n "${RELEASES_STARTED:-}" ] && ours "$DATA/serve.pid" &&
  [ "$(cat "$DATA/release-source" 2>/dev/null || echo public)" = fake ]; then
  log "the fake release server was restarted; restarting serve onto it"
  stop_serve
fi
if ! ours "$DATA/serve.pid"; then
  if [ -n "$SOURCE" ]; then
    echo "$SOURCE" >"$DATA/release-source.tmp"
    mv "$DATA/release-source.tmp" "$DATA/release-source"
  fi
  export SANDCASTLE_IAC_RELEASES
  SANDCASTLE_IAC_RELEASES="$(release_url)"
  log "starting serve (release source $SANDCASTLE_IAC_RELEASES)"
  start serve "$BIN" serve --data-dir "$DATA" --instance "$KEY" --github-url "$GITHUB_URL" \
    --reconcile-every "${SANDCASTLE_RECONCILE_EVERY:-3}"
fi
[ -z "$SOURCE" ] || [ "$SOURCE" = "$(cat "$DATA/release-source" 2>/dev/null || echo public)" ] ||
  log "serve runs and keeps its release source; scripts/restart-serve.sh switches it"
wait_answer serve 200 /v1/health
wait_answer serve 401 /mcp POST
REST_URL="http://$(cat "$DATA/serve.addr")"

echo "SANDCASTLE_REST_URL=$REST_URL"
echo "SANDCASTLE_MCP_URL=$REST_URL/mcp"
echo "SANDCASTLE_TOKEN=$(cat "$DATA/token")"
echo "SANDCASTLE_GITHUB_URL=$GITHUB_URL"
echo "SANDCASTLE_DATA_DIR=$DATA"
echo "SANDCASTLE_INSTANCE=$KEY"
[ ! -f "$DATA/releases.addr" ] || echo "SANDCASTLE_RELEASES_URL=http://$(cat "$DATA/releases.addr")"
echo "SANDCASTLE_RELEASE_SOURCE=$(release_url)"
