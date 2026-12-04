# Shared by stack-up.sh and stack-down.sh: everything an instance owns is
# derived from EPIC_ID (default: "default").
EPIC_ID="${EPIC_ID:-default}"
if [[ ! "$EPIC_ID" =~ ^[a-z0-9][a-z0-9-]{0,39}$ ]]; then
  echo "EPIC_ID must match [a-z0-9][a-z0-9-]{0,39}: '$EPIC_ID'" >&2
  exit 2
fi
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
STACK_DIR="${XDG_STATE_HOME:-$HOME/.local/state}/sandcastle/stacks/$EPIC_ID"
# Two ports per instance in 20000-29999, below the ephemeral ranges of Linux
# and macOS. shortcut: two ids can hash to the same ports (1 in 5000); stack-up
# then fails to bind and says so.
hash="$(printf %s "$EPIC_ID" | cksum | cut -d' ' -f1)"
SERVE_PORT=$((20000 + (hash % 5000) * 2))
GITHUB_PORT=$((SERVE_PORT + 1))
INSTANCE_LABEL="sandcastle-instance=$EPIC_ID"
