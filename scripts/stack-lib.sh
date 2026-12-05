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

# The stand's limits (PRD §12): durations such as 72h, 2m, 30s, and the number
# of live stagings. The defaults apply only when unset: an empty value reaches
# check_limits and is refused.
TTL="${SANDCASTLE_TTL-72h}"
EXPIRY_INTERVAL="${SANDCASTLE_EXPIRY_INTERVAL-5m}"
STAGINGS="${SANDCASTLE_STAGINGS-6}"
check_limits() {
  local v
  [[ "$STAGINGS" =~ ^[1-9][0-9]{0,8}$ ]] || {
    echo "SANDCASTLE_STAGINGS must be a positive whole number such as 3: '$STAGINGS'" >&2
    return 2
  }
  for v in "$TTL" "$EXPIRY_INTERVAL"; do
    [[ "$v" =~ ^([0-9]+(ms|s|m|h))+$ && "$v" =~ [1-9] ]] || {
      echo "SANDCASTLE_TTL and SANDCASTLE_EXPIRY_INTERVAL must be nonzero durations such as 2m or 30s: '$v'" >&2
      return 2
    }
  done
}

# YAML double-quoted scalar, so a path keeps any character.
q() { local s="${1//\\/\\\\}"; s="${s//\"/\\\"}"; s="${s//$'\n'/\\n}"; printf '"%s"' "${s//$'\t'/\\t}"; }

# The config.yaml of this instance (stdout): the two-service demo project
# served by the fake GitHub, keyed by EPIC_ID, with the limits above.
stack_config() { # token github-url publish-host
  cat <<YAML
version: 1
cloud:
  adapter: local
  local: {instance: $(q "$EPIC_ID"), data: $(q "$STACK_DIR/data")}
iac: {binary: tofu, version: 1.13.11}
allow: [demo-agent]
tokens: {demo-agent: $(q "$1")}
github: {url: $(q "$2")}
repos: [demo/infra, demo/hello, demo/web]
env: {TF_VAR_instance: $(q "$EPIC_ID"), TF_VAR_host: $(q "$3")}
stack: {repo: demo/infra, path: stack}
services:
  hello: {repo: demo/hello, build: {dockerfile: Dockerfile}}
  web: {repo: demo/web, build: {dockerfile: Dockerfile}}
limits: {ttl: $(q "$TTL"), expiry_interval: $(q "$EXPIRY_INTERVAL"), stagings: $STAGINGS}
YAML
}

# The values stack-up prints once the instance is ready (stdout, one
# shell-quoted KEY=value per line, `eval`-able): the values in effect.
stack_env() { # serve-port github-url token
  printf '%s=%q\n' \
    SANDCASTLE_EPIC_ID "$EPIC_ID" \
    SANDCASTLE_MCP_URL "http://127.0.0.1:$1/mcp" \
    SANDCASTLE_HEALTH_URL "http://127.0.0.1:$1/v1/health" \
    SANDCASTLE_TOKEN "$3" \
    SANDCASTLE_GITHUB_URL "$2" \
    SANDCASTLE_DATA_DIR "$STACK_DIR" \
    SANDCASTLE_TTL "$TTL" \
    SANDCASTLE_EXPIRY_INTERVAL "$EXPIRY_INTERVAL" \
    SANDCASTLE_STAGINGS "$STAGINGS"
}
