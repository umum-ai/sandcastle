# Sourced by stack-up.sh and stack-down.sh: the key and the data directory of
# the local instance. Everything a stack creates is keyed by EPIC_ID when set.

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
KEY="$(printf '%s' "${EPIC_ID:-local}" | tr 'A-Z' 'a-z' | tr -c 'a-z0-9-' '-')"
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
