#!/usr/bin/env bash
# Removes the local instance of EPIC_ID and everything it and its stagings
# created: its processes (with their children), the containers, images,
# volumes and networks labelled sandcastle-instance=$EPIC_ID, and its data
# directory. Nothing of another EPIC_ID is touched.
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/stack-lib.sh"

pids="$(cat "$STACK_DIR/pids" 2>/dev/null || true)"
for pid in $pids; do
  kill -TERM -- "-$pid" 2>/dev/null || kill -TERM "$pid" 2>/dev/null || true
done
# Any process still running from this instance's copy of the binary.
pkill -TERM -f "$STACK_DIR/bin/" 2>/dev/null || true
for _ in $(seq 50); do
  alive=0
  for pid in $pids; do kill -0 "$pid" 2>/dev/null && alive=1; done
  pgrep -f "$STACK_DIR/bin/" >/dev/null 2>&1 && alive=1
  ((alive)) || break
  sleep 0.2
done
for pid in $pids; do kill -KILL -- "-$pid" 2>/dev/null || kill -KILL "$pid" 2>/dev/null || true; done
pkill -KILL -f "$STACK_DIR/bin/" 2>/dev/null || true

if docker info >/dev/null 2>&1; then
  ids="$(docker ps -aq --filter "label=$INSTANCE_LABEL")"
  [[ -z "$ids" ]] || docker rm -f $ids >/dev/null
  ids="$(docker images -q --filter "label=$INSTANCE_LABEL" | sort -u)"
  [[ -z "$ids" ]] || docker rmi -f $ids >/dev/null
  ids="$(docker volume ls -q --filter "label=$INSTANCE_LABEL")"
  [[ -z "$ids" ]] || docker volume rm -f $ids >/dev/null
  ids="$(docker network ls -q --filter "label=$INSTANCE_LABEL")"
  [[ -z "$ids" ]] || docker network rm $ids >/dev/null
else
  echo "stack-down: Docker is not reachable; containers and images of $EPIC_ID were not removed" >&2
fi

rm -rf "$STACK_DIR"
echo "stack-down: $EPIC_ID removed" >&2
