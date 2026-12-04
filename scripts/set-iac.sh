#!/usr/bin/env bash
# Rewrites the `iac` key of the config of the local instance keyed by EPIC_ID
# (default key `local`) while it runs: no restart, the next apply reads it.
# SANDCASTLE_IAC_VERSION is the version (`none` removes the key),
# SANDCASTLE_IAC_BINARY the binary (default tofu). Neither is validated here,
# so a test can write a bad one: sandcastle validates it.
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/instance.sh"

log() { echo "set-iac: $*" >&2; }
[ -f "$DATA/config.yaml" ] || { log "no instance $KEY; run stack-up.sh first"; exit 1; }
VERSION="${SANDCASTLE_IAC_VERSION:?SANDCASTLE_IAC_VERSION is a version or none}"
BINARY="${SANDCASTLE_IAC_BINARY:-tofu}"
# Double-quoted YAML: a value only must not end the string or the line.
for value in "$VERSION" "$BINARY"; do
  check_yaml_value "$value" || { log "refusing a value with a quote, backslash or control character"; exit 1; }
done

trap 'rm -f "$DATA/config.yaml.tmp"' EXIT
# grep's 1 is "no line left"; a read error (2) or a failed write aborts before the rename.
{ grep -v '^iac:' "$DATA/config.yaml" || [ $? -eq 1 ]; } >"$DATA/config.yaml.tmp"
if [ "$VERSION" != none ]; then
  echo "iac: {binary: \"$BINARY\", version: \"$VERSION\"}" >>"$DATA/config.yaml.tmp"
fi
mv "$DATA/config.yaml.tmp" "$DATA/config.yaml"
if [ "$VERSION" = none ]; then log "iac removed"; else log "iac is now $BINARY $VERSION"; fi
