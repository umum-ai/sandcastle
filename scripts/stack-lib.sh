# Shared by stack-up.sh and stack-down.sh: everything an instance owns lives
# under its EPIC_ID (default: "default" when unset; an empty value is refused).
EPIC_ID="${EPIC_ID-default}"
if [[ ! "$EPIC_ID" =~ ^[a-z0-9][a-z0-9-]{0,39}$ ]]; then
  echo "EPIC_ID must match [a-z0-9][a-z0-9-]{0,39}: '$EPIC_ID'" >&2
  exit 2
fi
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
STACK_DIR="${XDG_STATE_HOME:-$HOME/.local/state}/sandcastle/stacks/$EPIC_ID"
INSTANCE_LABEL="sandcastle-instance=$EPIC_ID"
# This instance's copy of the binary; every serve/converge runs from it.
BIN="$STACK_DIR/bin/sandcastle"
# The command line of a process running exactly that binary.
BIN_RE="^$(printf %s "$BIN" | sed 's/[][\.*^$+?(){}|]/\\&/g')( |\$)"

# When a process started (one line), or nothing: with its pid, its identity.
started() { ps -o lstart= -p "$1" 2>/dev/null | xargs || true; }
