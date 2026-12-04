#!/usr/bin/env bash
# Stops the local instance keyed by EPIC_ID (default key `local`) and removes
# everything it created: its processes (serve, the fake GitHub, the fake
# release server, running
# converge executions and their tofu/buildx children), the Docker containers
# carrying its key (the stand's registry among them), the volumes carrying it
# (the registry's storage), the image tags of its builds, and its data
# directory.
# Nothing of another key is touched.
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

# The process groups of this instance's converge executions: every process
# carrying SANDCASTLE_EXECUTION_OF=$DATA (a converge and its tofu/buildx), and
# converges of milestone 2 by their arguments. A converge leads its group.
converge_groups() {
  local dir pid
  for dir in /proc/[0-9]*; do
    pid="${dir#/proc/}"
    if tr '\0' '\n' <"$dir/environ" 2>/dev/null | grep -qxF "SANDCASTLE_EXECUTION_OF=$DATA" ||
      tr '\0' ' ' <"$dir/cmdline" 2>/dev/null | grep -qF -- " converge --data-dir $DATA "; then
      ps -o pgid= -p "$pid" 2>/dev/null || true
    fi
  done | tr -d ' ' | sort -u
}

if [ -d "$DATA" ]; then
  # serve first, so it starts nothing new; then executions; then GitHub.
  stop "$DATA/serve.pid"
  for group in $(converge_groups); do
    kill -KILL -- "-$group" 2>/dev/null || true
  done
  stop "$DATA/github.pid" "$DATA/releases.pid"
fi

containers="$(docker ps -aq --filter "label=sandcastle-instance=$KEY")"
if [ -n "$containers" ]; then
  log "removing containers of $KEY"
  # shellcheck disable=SC2086
  docker rm -f -v $containers >/dev/null
fi
volumes="$(docker volume ls -q --filter "label=sandcastle-instance=$KEY")"
if [ -n "$volumes" ]; then
  # shellcheck disable=SC2086
  docker volume rm $volumes >/dev/null
fi

# The attempt tags of its builds: `sandcastle-build:<key>.<attempt>` (`.`
# never occurs in a key, so another key's tags never match). An image another
# instance still runs stays; only the tag goes.
tags="$(docker image ls --format '{{.Repository}}:{{.Tag}}' sandcastle-build | grep -F "sandcastle-build:$KEY." || true)"
if [ -n "$tags" ]; then
  # shellcheck disable=SC2086
  docker rmi $tags >/dev/null 2>&1 || true
fi

rm -rf "$DATA"
log "instance $KEY is down"
