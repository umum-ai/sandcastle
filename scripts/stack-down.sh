#!/usr/bin/env bash
# Stops the local instance keyed by EPIC_ID (default key `local`) and removes
# everything it created: its processes (serve, the fake GitHub, running
# converge executions and their tofu/buildx children), the Docker containers
# carrying its key, and its data directory. Nothing of another key is touched.
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/instance.sh"

log() { echo "stack-down: $*" >&2; }

# Each process runs in its own process group (setsid, or the executor's), so
# signalling the group also reaches its children.
stop() {
  local file pid
  for file in "$@"; do
    ours "$file" || continue
    pid="$(cat "$file")"
    kill -TERM -- "-$pid" 2>/dev/null || kill -TERM "$pid" 2>/dev/null || true
    for _ in $(seq 1 50); do
      kill -0 "$pid" 2>/dev/null || break
      sleep 0.1
    done
    kill -KILL -- "-$pid" 2>/dev/null || kill -KILL "$pid" 2>/dev/null || true
  done
}

if [ -d "$DATA" ]; then
  # serve first, so it starts nothing new; then executions; then GitHub.
  stop "$DATA/serve.pid"
  stop "$DATA"/run/converge-*.pid
  stop "$DATA/github.pid"
fi

containers="$(docker ps -aq --filter "label=sandcastle-instance=$KEY")"
if [ -n "$containers" ]; then
  log "removing containers of $KEY"
  # shellcheck disable=SC2086
  docker rm -f $containers >/dev/null
fi

rm -rf "$DATA"
log "instance $KEY is down"
