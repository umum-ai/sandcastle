# A part of scripts/stack-lib.sh, which sources it: the PATH and the tool
# environment of serve's executions.

# A PATH with each relative entry (an empty one is the current directory)
# made absolute against the current directory, so that it finds the same
# tools from any other.
absolute_path() { # path
  local rest="$1:" e out=""
  while [[ -n "$rest" ]]; do
    e="${rest%%:*}"
    rest="${rest#*:}"
    [[ "$e" == /* ]] || e="$PWD${e:+/$e}"
    out+=":$e"
  done
  printf '%s' "${out#:}"
}

# The variables by which docker, buildx and tofu choose their daemon, builder
# and configuration: serve's executions read them from serve's environment.
# Those of TOOL_PATHS name a file or directory.
TOOL_VARS=(DOCKER_HOST DOCKER_CONTEXT DOCKER_CONFIG DOCKER_CERT_PATH DOCKER_TLS_VERIFY
  DOCKER_API_VERSION BUILDX_BUILDER BUILDX_CONFIG TF_CLI_CONFIG_FILE TF_PLUGIN_CACHE_DIR)
TOOL_PATHS=(DOCKER_CONFIG DOCKER_CERT_PATH BUILDX_CONFIG TF_CLI_CONFIG_FILE TF_PLUGIN_CACHE_DIR)

# Makes PATH and the set, nonempty TOOL_PATHS absolute against the current
# directory, so that the tools find the same files from any other.
anchor_tools() {
  local v
  PATH="$(absolute_path "$PATH")"
  for v in "${TOOL_PATHS[@]}"; do
    [[ -z "${!v:-}" || "${!v}" == /* ]] || export "$v=$PWD/${!v}"
  done
}

# serve's tool environment as `env` arguments (shell-quoted): `-u` for each of
# TOOL_VARS that is unset (a caller's DOCKER_HOST would outrank serve's
# DOCKER_CONTEXT), then its PATH and the set ones, anchored (anchor_tools).
# With neither DOCKER_HOST nor DOCKER_CONTEXT set, docker reads the current
# context from its config on every call, so a later `docker context use` would
# move the stand to another daemon: the context in effect now is pinned. A
# named context is pinned as DOCKER_CONTEXT; the built-in `default`, whether
# current or set in DOCKER_CONTEXT, has no
# entry under $DOCKER_CONFIG/contexts, where tools other than the docker CLI
# (tofu's docker provider) look a DOCKER_CONTEXT up and fail, so it is pinned
# as DOCKER_HOST, its endpoint. With DOCKER_HOST set, the docker CLI ignores
# DOCKER_CONTEXT but tofu's docker provider puts DOCKER_CONTEXT first, so
# DOCKER_CONTEXT is dropped: every tool reaches the CLI's daemon. Run in a
# command substitution, it changes nothing outside.
tool_env() {
  local v ctx host
  anchor_tools
  if [[ -n "${DOCKER_HOST:-}" ]]; then
    unset DOCKER_CONTEXT
  else
    ctx="${DOCKER_CONTEXT:-}"
    [[ -n "$ctx" ]] || ctx="$(docker context show 2>/dev/null)" || ctx=
    if [[ "$ctx" == default ]]; then
      if host="$(docker context inspect default --format '{{.Endpoints.docker.Host}}' 2>/dev/null)" && [[ -n "$host" ]]; then
        DOCKER_HOST="$host"
        unset DOCKER_CONTEXT
      fi
    elif [[ -n "$ctx" ]]; then
      DOCKER_CONTEXT="$ctx"
    fi
  fi
  for v in "${TOOL_VARS[@]}"; do
    [[ -n "${!v+set}" ]] || printf -- '-u %s ' "$v"
  done
  printf 'PATH=%q' "$PATH"
  for v in "${TOOL_VARS[@]}"; do
    [[ -z "${!v+set}" ]] || printf ' %s=%q' "$v" "${!v}"
  done
}
