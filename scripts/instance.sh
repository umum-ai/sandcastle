# Sourced by stack-up.sh and stack-down.sh: the key and the data directory of
# the local instance. Everything a stack creates is keyed by EPIC_ID when set.

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# An EPIC_ID of [a-z0-9][a-z0-9-]* (at most 40 characters) is the key as is.
# Any other is lowercased and stripped to those characters, and `_` plus a hash
# of the whole ID is appended: no other EPIC_ID gives the same key, and `_`
# never occurs in a key used as is.
RAW="${EPIC_ID:-local}"
if printf '%s' "$RAW" | grep -Eqx '[a-z0-9][a-z0-9-]{0,39}'; then
  KEY="$RAW"
else
  HASH="$(printf '%s' "$RAW" | { sha256sum 2>/dev/null || shasum -a 256; } | cut -c1-12)"
  KEY="$(printf '%s' "$RAW" | tr 'A-Z' 'a-z' | tr -cd 'a-z0-9-' | cut -c1-24)_$HASH"
fi
TMP="${TMPDIR:-/tmp}"
DATA="${TMP%/}/sandcastle-stack-$KEY"

# True when the pid in file $1 is alive and is one of ours (its command line
# names our data directory), so a reused pid of a stranger is never touched.
ours() {
  local pid
  [ -f "$1" ] || return 1
  pid="$(cat "$1")"
  [ -n "$pid" ] && ps -o args= -p "$pid" 2>/dev/null | grep -qF -- "--data-dir $DATA "
}
