#!/usr/bin/env bash
# Restarts only `serve` of the local instance keyed by EPIC_ID (default key
# `local`), on the same data directory and instance key: its stagings, the
# fake GitHub, the fake release server (its counts too) and running converge
# executions stay. SANDCASTLE_TTL, when set, first replaces `limits.ttl` in its
# config.yaml (it applies to the next create, not to stagings already live);
# SANDCASTLE_STAGINGS, when set, its `limits.stagings` (a whole number, or
# `none`: no `stagings` key, no limit; it applies to the next admission);
# SANDCASTLE_IAC_VERSION (and SANDCASTLE_IAC_BINARY), when set, its `iac`, as
# scripts/set-iac.sh does. SANDCASTLE_RELEASE_SOURCE, when set, switches the
# release source (`public`, `fake`, `unreachable` or a URL; see stack-up.sh)
# for the new serve, the converges it starts and scripts/reconcile.sh; unset,
# the source is kept. SANDCASTLE_EXPIRY_RETRY, when set, switches the expiry
# retry base the same way (for the new serve and scripts/reconcile.sh); unset,
# it is kept. The new serve is started by
# stack-up.sh, so SANDCASTLE_BIN chooses its binary (unset: this checkout's
# build, which swaps a milestone-5 serve for the current one) and
# SANDCASTLE_RECONCILE_EVERY its tick. Prints what stack-up.sh prints.
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/instance.sh"

log() { echo "restart-serve: $*" >&2; }
[ -f "$DATA/config.yaml" ] || { log "no instance $KEY; run stack-up.sh first"; exit 1; }
# Checked before anything is rewritten; set (also empty) is a value to check.
STAGINGS=
if [ -n "${SANDCASTLE_STAGINGS+set}" ]; then
  STAGINGS="$(stagings_value "$SANDCASTLE_STAGINGS")" ||
    { log "SANDCASTLE_STAGINGS=$SANDCASTLE_STAGINGS is not a whole number or none"; exit 1; }
fi
[ -z "${SANDCASTLE_EXPIRY_RETRY+set}" ] || check_expiry_retry "$SANDCASTLE_EXPIRY_RETRY" ||
  { log "SANDCASTLE_EXPIRY_RETRY=$SANDCASTLE_EXPIRY_RETRY is not a whole number of seconds from 1"; exit 1; }

if [ -n "${SANDCASTLE_TTL:-}" ]; then
  check_ttl "$SANDCASTLE_TTL" || { log "SANDCASTLE_TTL=$SANDCASTLE_TTL is not a duration like 90s, 2m, 72h or 3d"; exit 1; }
  grep -Eq '^limits: \{.*ttl: [^,}]+' "$DATA/config.yaml" || { log "no limits.ttl in $DATA/config.yaml"; exit 1; }
  sed -E "/^limits: /s/ttl: [^,}]+/ttl: $SANDCASTLE_TTL/" "$DATA/config.yaml" >"$DATA/config.yaml.tmp"
  mv "$DATA/config.yaml.tmp" "$DATA/config.yaml"
  log "limits.ttl is now $SANDCASTLE_TTL"
fi
if [ -n "$STAGINGS" ]; then
  TTL="$(sed -nE 's/^limits: \{.*ttl: ([^,}]+).*/\1/p' "$DATA/config.yaml")"
  [ -n "$TTL" ] || { log "no limits.ttl in $DATA/config.yaml"; exit 1; }
  sed -E "s/^limits: .*/$(limits_line "$STAGINGS" "$TTL")/" "$DATA/config.yaml" >"$DATA/config.yaml.tmp"
  mv "$DATA/config.yaml.tmp" "$DATA/config.yaml"
  log "limits.stagings is now $STAGINGS"
fi

[ -z "${SANDCASTLE_RELEASE_SOURCE:-}" ] || check_release_source "$SANDCASTLE_RELEASE_SOURCE" ||
  { log "SANDCASTLE_RELEASE_SOURCE=$SANDCASTLE_RELEASE_SOURCE is not public, fake, unreachable or an http(s) URL"; exit 1; }
if [ -n "${SANDCASTLE_IAC_VERSION:-}" ]; then
  "$ROOT/scripts/set-iac.sh"
fi

stop_serve
exec "$ROOT/scripts/stack-up.sh"
