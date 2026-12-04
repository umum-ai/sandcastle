#!/usr/bin/env bash
# Restarts only `serve` of the local instance keyed by EPIC_ID (default key
# `local`), on the same data directory and instance key: its stagings, the
# fake GitHub, the fake release server (its counts too) and running converge
# executions stay. SANDCASTLE_TTL, when set, first replaces `limits.ttl` in its
# config.yaml (it applies to the next create, not to stagings already live);
# SANDCASTLE_IAC_VERSION (and SANDCASTLE_IAC_BINARY), when set, its `iac`, as
# scripts/set-iac.sh does. SANDCASTLE_RELEASE_SOURCE, when set, switches the
# release source (`public`, `fake`, `unreachable` or a URL; see stack-up.sh)
# for the new serve, the converges it starts and scripts/reconcile.sh; unset,
# the source is kept. The new serve is started by
# stack-up.sh, so SANDCASTLE_BIN chooses its binary (unset: this checkout's
# build, which swaps a milestone-5 serve for the current one) and
# SANDCASTLE_RECONCILE_EVERY its tick. Prints what stack-up.sh prints.
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/instance.sh"

log() { echo "restart-serve: $*" >&2; }
[ -f "$DATA/config.yaml" ] || { log "no instance $KEY; run stack-up.sh first"; exit 1; }

if [ -n "${SANDCASTLE_TTL:-}" ]; then
  check_ttl "$SANDCASTLE_TTL" || { log "SANDCASTLE_TTL=$SANDCASTLE_TTL is not a duration like 90s, 2m, 72h or 3d"; exit 1; }
  grep -Eq '^limits: \{.*ttl: [^,}]+' "$DATA/config.yaml" || { log "no limits.ttl in $DATA/config.yaml"; exit 1; }
  sed -E "/^limits: /s/ttl: [^,}]+/ttl: $SANDCASTLE_TTL/" "$DATA/config.yaml" >"$DATA/config.yaml.tmp"
  mv "$DATA/config.yaml.tmp" "$DATA/config.yaml"
  log "limits.ttl is now $SANDCASTLE_TTL"
fi

[ -z "${SANDCASTLE_RELEASE_SOURCE:-}" ] || check_release_source "$SANDCASTLE_RELEASE_SOURCE" ||
  { log "SANDCASTLE_RELEASE_SOURCE=$SANDCASTLE_RELEASE_SOURCE is not public, fake, unreachable or an http(s) URL"; exit 1; }
if [ -n "${SANDCASTLE_IAC_VERSION:-}" ]; then
  "$ROOT/scripts/set-iac.sh"
fi

# serve alone: executions lead process groups of their own and go on.
if ours "$DATA/serve.pid"; then
  pid="$(cat "$DATA/serve.pid")"
  kill -TERM "$pid" 2>/dev/null || true
  for _ in $(seq 1 50); do
    kill -0 "$pid" 2>/dev/null || break
    sleep 0.1
  done
  kill -KILL "$pid" 2>/dev/null || true
  log "stopped serve $pid"
fi
exec "$ROOT/scripts/stack-up.sh"
