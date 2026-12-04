# Sourced by the scripts of the local instance: the key, the data directory and the binary of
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
# The binary of serve and of a pass: SANDCASTLE_BIN, else this checkout's build.
BIN="${SANDCASTLE_BIN:-$ROOT/target/debug/sandcastle}"

# True when $1 is a `limits.ttl` stack-up writes: a positive whole number and
# one of s, m, h, d.
check_ttl() {
  printf '%s' "$1" | grep -Eqx '[0-9]*[1-9][0-9]*[smhd]'
}
DATA="${TMP%/}/sandcastle-stack-$KEY"

# Prints the SANDCASTLE_STAGINGS value $1 normalized: `none` (no `stagings`
# key: no limit), or a whole number in decimal without leading zeros (0 admits
# no new name) up to 18446744073709551615, the u64 limits.stagings parses.
# Fails, printing nothing, on anything else: empty, a sign, a newline, larger.
# Compared as strings, never by Bash's signed 64-bit arithmetic.
stagings_value() {
  case "$1" in
    none) echo none; return 0 ;;
    "" | *[!0123456789]*) return 1 ;;
  esac
  local n="${1#"${1%%[!0]*}"}"
  n="${n:-0}"
  [ ${#n} -lt 20 ] || { [ ${#n} -eq 20 ] && ! [[ "$n" > 18446744073709551615 ]]; } || return 1
  echo "$n"
}

# The `limits` line of config.yaml for stagings $1 (as stagings_value prints
# it) and ttl $2.
limits_line() {
  if [ "$1" = none ]; then echo "limits: {ttl: $2}"; else echo "limits: {stagings: $1, ttl: $2}"; fi
}

# True when the pid in file $1 is alive and is one of ours (its command line
# names our data directory), so a reused pid of a stranger is never touched.
ours() {
  local pid
  [ -f "$1" ] || return 1
  pid="$(cat "$1")"
  [ -n "$pid" ] && ps -o args= -p "$pid" 2>/dev/null | grep -qF -- "--data-dir $DATA "
}

# The real OpenTofu release assets the fake release server serves besides its
# synthetic ones, shared by every stand and test (scripts/fetch-tofu-release.sh
# fills it): SANDCASTLE_TOFU_RELEASES_DIR, laid out `v<version>/<file>`.
TOFU_RELEASES_DIR="${SANDCASTLE_TOFU_RELEASES_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/sandcastle/tofu-releases}"
PUBLIC_RELEASES=https://github.com/opentofu/opentofu/releases/download
# Port 1 (tcpmux): nothing listens there, so a connection is refused at once.
UNREACHABLE_RELEASES=http://127.0.0.1:1

# True when $1 is a release source the stand takes: public, fake,
# unreachable, or one line of an http(s) URL with a host. C locale: byte
# ranges whatever the caller's locale.
check_release_source() {
  case "$1" in
    public | fake | unreachable) return 0 ;;
    *[[:cntrl:]]*) return 1 ;;
    http://* | https://*) printf '%s' "$1" | LC_ALL=C grep -Eqx 'https?://[A-Za-z0-9.-]+(:[0-9]+)?(/[!-~]*)?' ;;
    *) return 1 ;;
  esac
}

# True when $1 is a SANDCASTLE_EXPIRY_RETRY the stand takes: whole seconds,
# from 1, at most 10 digits (no leading zero). Matched on the whole value, so
# an empty or multi-line one is refused (grep -x would match one line of it).
check_expiry_retry() {
  local LC_ALL=C
  [[ $1 =~ ^[1-9][0-9]{0,9}$ ]]
}

# The expiry retry base of the stand's serve (seconds): the one kept in
# $DATA/expiry-retry, else 5 (a stand started before it was kept).
expiry_retry() {
  local kept
  kept="$(cat "$DATA/expiry-retry" 2>/dev/null || true)"
  if check_expiry_retry "$kept"; then echo "$kept"; else echo 5; fi
}

# True when $1 fits a one-line double-quoted YAML string: no quote, backslash
# or control character (a newline included) anywhere in it.
check_yaml_value() {
  case "$1" in *[\"\\[:cntrl:]]*) return 1 ;; esac
}

# Stops `serve` alone, if one of ours runs: executions lead process groups of
# their own and go on.
stop_serve() {
  local pid
  ours "$DATA/serve.pid" || return 0
  pid="$(cat "$DATA/serve.pid")"
  kill -TERM "$pid" 2>/dev/null || true
  for _ in $(seq 1 50); do
    kill -0 "$pid" 2>/dev/null || break
    sleep 0.1
  done
  kill -KILL "$pid" 2>/dev/null || true
  echo "stopped serve $pid" >&2
}

# The base URL of the stand's release source, kept in $DATA/release-source
# (absent: public).
release_url() {
  local source
  source="$(cat "$DATA/release-source" 2>/dev/null || echo public)"
  case "$source" in
    public) echo "$PUBLIC_RELEASES" ;;
    unreachable) echo "$UNREACHABLE_RELEASES" ;;
    fake)
      [ -f "$DATA/releases.addr" ] || { echo "the fake release server of $KEY is not running" >&2; return 1; }
      echo "http://$(cat "$DATA/releases.addr")"
      ;;
    *) echo "$source" ;;
  esac
}

# The `sandcastle-instance` label of the Docker $1 (`container` or `volume`)
# named $2: `-` when none of that name exists, empty when it has no such
# label. Only one labelled $KEY is ours to adopt, use or remove.
owner() {
  local labels=.Config.Labels found
  [ "$1" = volume ] && labels=.Labels
  found="$(docker "$1" inspect -f "{{index $labels \"sandcastle-instance\"}}" "$2" 2>/dev/null)" || found=-
  echo "$found"
}
