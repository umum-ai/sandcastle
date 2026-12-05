#!/usr/bin/env bash
# Removes the local instance of EPIC_ID and everything it and its stagings
# created: its process groups (serve and the fake GitHub with every child, such
# as converge, tofu and buildx), the containers, images, volumes and networks
# labelled sandcastle-instance=$EPIC_ID (the stand's registry container and
# its volume among them), and its data directory. Nothing of
# another EPIC_ID is touched. Exits nonzero, keeping the data directory so that
# it can run again, when a process does not end or Docker cannot be cleaned.
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/stack-lib.sh"

# stack-up records "<pid> <start>" of each group leader. A group is ours while
# its leader is that same process or, once the leader is gone, while the group
# lives: its id cannot be handed to a new process meanwhile.
groups=""
if [[ -f "$STACK_DIR/pids" ]]; then
  while read -r pid start; do
    now="$(started "$pid")"
    if [[ -n "$now" && "$now" == "$start" ]] || { [[ -z "$now" ]] && kill -0 -- "-$pid" 2>/dev/null; }; then
      groups="$groups $pid"
    fi
  done <"$STACK_DIR/pids"
fi
signal() {
  for g in $groups; do kill "-$1" -- "-$g" 2>/dev/null || true; done
  # A process of this instance's binary that left its group.
  pkill "-$1" -f "$BIN_RE" 2>/dev/null || true
}
running() {
  for g in $groups; do kill -0 -- "-$g" 2>/dev/null && return 0; done
  pgrep -f "$BIN_RE" >/dev/null 2>&1
}
wait_gone() { for _ in $(seq "$1"); do running || return 0; sleep 0.2; done; ! running; }
signal TERM
wait_gone 50 || { signal KILL; wait_gone 25; } || {
  echo "stack-down: processes of $EPIC_ID did not end; state kept, run stack-down again" >&2
  exit 1
}

if ! docker info >/dev/null 2>&1; then
  echo "stack-down: Docker is not reachable; containers and images of $EPIC_ID remain; state kept, run stack-down again" >&2
  exit 1
fi
ids="$(docker ps -aq --filter "label=$INSTANCE_LABEL")"
[[ -z "$ids" ]] || docker rm -f $ids >/dev/null
ids="$(docker images -q --filter "label=$INSTANCE_LABEL" | sort -u)"
[[ -z "$ids" ]] || docker rmi -f $ids >/dev/null
ids="$(docker volume ls -q --filter "label=$INSTANCE_LABEL")"
[[ -z "$ids" ]] || docker volume rm -f $ids >/dev/null
ids="$(docker network ls -q --filter "label=$INSTANCE_LABEL")"
[[ -z "$ids" ]] || docker network rm $ids >/dev/null

for name in $STAND_SCRIPTS; do
  link="$(script_path "$name")"
  [[ "$link" == "$STACK_DIR/$name" ]] || rm -f "$link"
done
rm -rf "$STACK_DIR"
echo "stack-down: $EPIC_ID removed" >&2
