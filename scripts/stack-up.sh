#!/usr/bin/env bash
# Starts a local sandcastle instance in the background: the fake GitHub serving
# fixtures/github, the fake OpenTofu release server, the stand's OCI registry
# (a `registry:2` container) and `sandcastle serve` with the local adapter.
# Keyed by EPIC_ID (default key `local`); safe to run again.
# Prints, one per line: SANDCASTLE_REST_URL, SANDCASTLE_MCP_URL,
# SANDCASTLE_TOKEN, SANDCASTLE_GITHUB_URL, SANDCASTLE_REGISTRY_URL (the stand's
# registry, `http://<host:port>`; the same host:port is in $DATA/registry.addr,
# where serve, converge and reconcile read it), SANDCASTLE_DATA_DIR,
# SANDCASTLE_INSTANCE, SANDCASTLE_RELEASES_URL (the fake release server; absent
# when SANDCASTLE_BIN has none) and SANDCASTLE_RELEASE_SOURCE (the base URL
# serve and its converges download OpenTofu releases from).
# The registry is the container `sandcastle-registry-<key>` (label
# sandcastle-instance=<key>, never sandcastle=<name>), its storage the volume
# of the same name; another start keeps both, stack-down.sh removes both.
# scripts/registry.sh lists its artifacts and deletes one by digest.
# SANDCASTLE_ASSETS=none starts an image-only stand: its config.yaml has only
# the image services and the fake GitHub serves the `milestone-7` branch of
# sandcastle-fixtures/infra as that repository's `main` (a stack with no
# `assets` input), so a milestone-7 binary runs on it unchanged. Like
# SANDCASTLE_IAC_VERSION it applies to a new stand; kept in $DATA/assets.
# SANDCASTLE_FIXTURES=milestone-8 starts a stand whose fake GitHub serves, for
# every fixture repository whose `main` milestone 9 changed (infra, hello,
# page: those with a `milestone-8` branch), that branch as its `main` (the
# stack and the service modules alike: no migration job, no `contains`), so a
# milestone-8 binary runs on it unchanged; not with SANDCASTLE_ASSETS=none.
# It applies to a new stand too; kept in $DATA/fixtures-main.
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
# SANDCASTLE_EXPIRY_RETRY (whole seconds, at least 1) is the base of the
# interval at which the reconciler queues a failed expiry destroy again
# (doubling with each failure, at most 6 hours). It applies when serve starts
# and is kept in $DATA/expiry-retry, where scripts/reconcile.sh reads it, so a
# pass uses serve's base; unset, a later start keeps it (a new stand: 5). A
# serve already running keeps its own (scripts/restart-serve.sh switches it).
# Passed as an environment variable: a binary that does not know it (a
# SANDCASTLE_BIN of milestones 5-10) starts as before.
# SANDCASTLE_TTL (default 72h) is the `limits.ttl` written into a new
# config.yaml; an existing one is kept (scripts/restart-serve.sh changes it).
# SANDCASTLE_STAGINGS (default 6) is the `limits.stagings` of a new
# config.yaml: a whole number (0 admits no new name) or `none`, which writes
# no `stagings` key (no limit); an existing one is kept
# (scripts/restart-serve.sh changes it).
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
# Unset only is the default: an empty value is refused like any other bad one.
STAGINGS="$(stagings_value "${SANDCASTLE_STAGINGS-6}")" ||
  { log "SANDCASTLE_STAGINGS=${SANDCASTLE_STAGINGS-} is not a whole number or none"; exit 1; }
SOURCE="${SANDCASTLE_RELEASE_SOURCE:-}"
[ -z "$SOURCE" ] || check_release_source "$SOURCE" ||
  { log "SANDCASTLE_RELEASE_SOURCE=$SOURCE is not public, fake, unreachable or an http(s) URL"; exit 1; }
IAC_VERSION="${SANDCASTLE_IAC_VERSION:-1.13.11}"
check_yaml_value "$IAC_VERSION" || { log "SANDCASTLE_IAC_VERSION has a quote, backslash or control character"; exit 1; }
# Unset keeps the stored base; set (also empty) is a value to check.
RETRY="${SANDCASTLE_EXPIRY_RETRY-}"
[ -z "${SANDCASTLE_EXPIRY_RETRY+set}" ] || check_expiry_retry "$RETRY" ||
  { log "SANDCASTLE_EXPIRY_RETRY=$RETRY is not a whole number of seconds from 1"; exit 1; }
case "${SANDCASTLE_ASSETS:-}" in "" | none) ;; *) log "SANDCASTLE_ASSETS=$SANDCASTLE_ASSETS is not none"; exit 1 ;; esac
case "${SANDCASTLE_FIXTURES:-}" in "" | milestone-8) ;; *) log "SANDCASTLE_FIXTURES=$SANDCASTLE_FIXTURES is not milestone-8"; exit 1 ;; esac
[ -z "${SANDCASTLE_FIXTURES:-}" ] || [ -z "${SANDCASTLE_ASSETS:-}" ] ||
  { log "SANDCASTLE_FIXTURES=milestone-8 is an assets stand: not with SANDCASTLE_ASSETS=none"; exit 1; }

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

# The stand's kind (`assets`, the default, or `none`: image-only) is chosen
# when its config.yaml is first written and kept.
if [ ! -f "$DATA/config.yaml" ]; then
  echo "${SANDCASTLE_ASSETS:-assets}" >"$DATA/assets"
  echo "${SANDCASTLE_FIXTURES:-main}" >"$DATA/fixtures-main"
fi
ASSETS="$(cat "$DATA/assets" 2>/dev/null || echo assets)"
[ -z "${SANDCASTLE_ASSETS:-}" ] || [ "$SANDCASTLE_ASSETS" = "$ASSETS" ] ||
  log "this stand is not image-only and stays so; stack-down.sh first"
FIXTURES_MAIN="$(cat "$DATA/fixtures-main" 2>/dev/null || echo main)"
[ -z "${SANDCASTLE_FIXTURES:-}" ] || [ "$SANDCASTLE_FIXTURES" = "$FIXTURES_MAIN" ] ||
  log "this stand serves the fixtures' $FIXTURES_MAIN as main and stays so; stack-down.sh first"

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
  FIXTURES="$ROOT/fixtures/github"
  if [ "$ASSETS" = none ]; then
    # Every fake GitHub (a milestone-7 one too) serves `main` as the default
    # branch: an image-only stand serves a copy whose infra `main` is the
    # milestone-7 stack (copied again at each start of the fake GitHub).
    FIXTURES="$DATA/fixtures"
    rm -rf "$FIXTURES"
    cp -R "$ROOT/fixtures/github" "$FIXTURES"
    rm -rf "$FIXTURES/sandcastle-fixtures/infra/main"
    cp -R "$FIXTURES/sandcastle-fixtures/infra/milestone-7" "$FIXTURES/sandcastle-fixtures/infra/main"
  elif [ "$FIXTURES_MAIN" = milestone-8 ]; then
    # A copy whose `main` of each repository with a `milestone-8` branch is
    # that branch (copied again at each start of the fake GitHub).
    FIXTURES="$DATA/fixtures"
    rm -rf "$FIXTURES"
    cp -R "$ROOT/fixtures/github" "$FIXTURES"
    for kept in "$FIXTURES"/sandcastle-fixtures/*/milestone-8; do
      repo="$(dirname "$kept")"
      rm -rf "$repo/main"
      cp -R "$kept" "$repo/main"
    done
  fi
  log "starting the fake GitHub"
  start github "$BIN" fake-github --data-dir "$DATA" --fixtures "$FIXTURES"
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

# Where ports the Docker daemon publishes answer from here; found once.
if [ ! -s "$DATA/published-host" ]; then
  "$BIN" published-host --instance "$KEY" >"$DATA/published-host.tmp"
  mv "$DATA/published-host.tmp" "$DATA/published-host"
fi
HOST="$(cat "$DATA/published-host")"

# The stand's OCI registry: deletion enabled, a free port, its storage in a
# volume of its own. A stopped one is started again with its storage (and
# may get another port: registry.addr is rewritten at every start).
REGISTRY_IMAGE=registry:2@sha256:a3d8aaa63ed8681a604f1dea0aa03f100d5895b6a58ace528858a7b332415373
REGISTRY="sandcastle-registry-$KEY"
# Docker reuses a volume of the same name silently and the container is found
# by name: one not labelled with this key is someone else's, never adopted.
for kind in container volume; do
  case "$(owner "$kind" "$REGISTRY")" in
    - | "$KEY") ;;
    *) log "a $kind $REGISTRY exists that is not labelled sandcastle-instance=$KEY; remove it or use another EPIC_ID"; exit 1 ;;
  esac
done
case "$(docker inspect -f '{{.State.Running}}' "$REGISTRY" 2>/dev/null || true)" in
  true) ;;
  false)
    log "starting the registry again"
    docker start "$REGISTRY" >/dev/null
    ;;
  *)
    log "starting the registry"
    docker volume create --label "sandcastle-instance=$KEY" "$REGISTRY" >/dev/null
    docker run -d --name "$REGISTRY" --label "sandcastle-instance=$KEY" \
      -e REGISTRY_STORAGE_DELETE_ENABLED=true -v "$REGISTRY:/var/lib/registry" \
      -p 0:5000 "$REGISTRY_IMAGE" >/dev/null
    ;;
esac
PORT="$(docker port "$REGISTRY" 5000/tcp | head -n 1)"
REGISTRY_ADDR="$HOST:${PORT##*:}"
for i in $(seq 1 150); do
  [ "$(curl -s -o /dev/null -w '%{http_code}' "http://$REGISTRY_ADDR/v2/" || true)" = 200 ] && break
  [ "$i" -lt 150 ] || { log "the registry does not answer at $REGISTRY_ADDR; see docker logs $REGISTRY"; exit 1; }
  sleep 0.2
done
echo "$REGISTRY_ADDR" >"$DATA/registry.addr.tmp"
mv "$DATA/registry.addr.tmp" "$DATA/registry.addr"

# The default stand's asset service `page` and its repository, appended to
# config.yaml's `services` and `repos`; an image-only stand
# (SANDCASTLE_ASSETS=none) lists none.
ASSET_REPOS=""
ASSET_SERVICES=""
if [ "$ASSETS" != none ]; then
  ASSET_REPOS=", sandcastle-fixtures/page"
  ASSET_SERVICES="
  page: {repo: sandcastle-fixtures/page, module: deploy, build: {dockerfile: Dockerfile, target: assets, output: assets}}"
fi

if [ ! -f "$DATA/config.yaml" ]; then
  log "writing the configuration"
  cat >"$DATA/config.yaml.tmp" <<EOF
version: 1
cloud:
  adapter: local
$([ "$IAC_VERSION" = none ] || echo "iac: {binary: \"tofu\", version: \"$IAC_VERSION\"}")
allow: [sandcastle-dev]
$(limits_line "$STAGINGS" "$TTL")
repos: [sandcastle-fixtures/infra, sandcastle-fixtures/hello, sandcastle-fixtures/world$ASSET_REPOS]
env:
  TF_VAR_instance: "$KEY"
  TF_VAR_host: "$HOST"
stack: {repo: sandcastle-fixtures/infra, path: stack}
services:
  hello: {repo: sandcastle-fixtures/hello, module: deploy, build: {dockerfile: Dockerfile}}
  world: {repo: sandcastle-fixtures/world, module: deploy, build: {dockerfile: Dockerfile}}$ASSET_SERVICES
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
  if [ -n "$RETRY" ] || [ ! -f "$DATA/expiry-retry" ]; then
    echo "${RETRY:-5}" >"$DATA/expiry-retry.tmp"
    mv "$DATA/expiry-retry.tmp" "$DATA/expiry-retry"
  fi
  export SANDCASTLE_IAC_RELEASES SANDCASTLE_EXPIRY_RETRY
  SANDCASTLE_IAC_RELEASES="$(release_url)"
  SANDCASTLE_EXPIRY_RETRY="$(expiry_retry)"
  log "starting serve (release source $SANDCASTLE_IAC_RELEASES, expiry retry base ${SANDCASTLE_EXPIRY_RETRY}s)"
  start serve "$BIN" serve --data-dir "$DATA" --instance "$KEY" --github-url "$GITHUB_URL" \
    --reconcile-every "${SANDCASTLE_RECONCILE_EVERY:-3}"
fi
[ -z "$SOURCE" ] || [ "$SOURCE" = "$(cat "$DATA/release-source" 2>/dev/null || echo public)" ] ||
  log "serve runs and keeps its release source; scripts/restart-serve.sh switches it"
[ -z "$RETRY" ] || [ "$RETRY" = "$(expiry_retry)" ] ||
  log "serve runs and keeps its expiry retry base; scripts/restart-serve.sh switches it"
wait_answer serve 200 /v1/health
wait_answer serve 401 /mcp POST
REST_URL="http://$(cat "$DATA/serve.addr")"

echo "SANDCASTLE_REST_URL=$REST_URL"
echo "SANDCASTLE_MCP_URL=$REST_URL/mcp"
echo "SANDCASTLE_TOKEN=$(cat "$DATA/token")"
echo "SANDCASTLE_GITHUB_URL=$GITHUB_URL"
echo "SANDCASTLE_REGISTRY_URL=http://$REGISTRY_ADDR"
echo "SANDCASTLE_DATA_DIR=$DATA"
echo "SANDCASTLE_INSTANCE=$KEY"
[ ! -f "$DATA/releases.addr" ] || echo "SANDCASTLE_RELEASES_URL=http://$(cat "$DATA/releases.addr")"
echo "SANDCASTLE_RELEASE_SOURCE=$(release_url)"
echo "SANDCASTLE_EXPIRY_RETRY=$(expiry_retry)"
