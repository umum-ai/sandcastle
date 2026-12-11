# A part of scripts/stack-lib.sh, which sources it: the stand's registry and
# its gate.

# The stand's OCI registry (PRD §8 `Registry`): one container of the image
# below per EPIC_ID, labelled with the instance, its data on a volume of the
# same name and label (no anonymous volume, no host directory), so that its
# content lives as long as the stand, through restarts of serve and of the
# container. It publishes its port on 127.0.0.1 of the daemon's host, reached
# at registry_address over plain HTTP, no authentication; deleting is enabled
# for the sweeper. stack-down removes the container and the volume with the
# instance's other labelled objects. Every docker command on it runs with the
# stand's saved tool environment (bin/tools, written by stack_scripts), so a
# rerun of stack-up from another shell reaches the daemon serve uses.
REGISTRY_NAME="sandcastle-registry-$EPIC_ID"
REGISTRY_IMAGE=registry:3.0.0
# Before stack_scripts wrote bin/tools (a start that failed early, which made
# nothing on a daemon) the caller's docker stands in.
stand_docker() {
  if [[ -x "$STACK_DIR/bin/tools" ]]; then "$STACK_DIR/bin/tools" docker "$@"; else docker "$@"; fi
}
registry_run() { # host-port, empty: one the daemon picks
  stand_docker run -d --name "$REGISTRY_NAME" --label "$INSTANCE_LABEL" \
    -e REGISTRY_STORAGE_DELETE_ENABLED=true \
    -v "$REGISTRY_NAME:/var/lib/registry" -p "127.0.0.1:$1:5000" "$REGISTRY_IMAGE" >/dev/null
}
registry_port() { stand_docker port "$REGISTRY_NAME" 5000/tcp | sed -n 's/^127\.0\.0\.1:\([0-9]*\)$/\1/p' | head -n 1; }

# The instance's registry gate (cloud.local.registry_container's doc in
# sandcastle-core's config.rs): a created, never started container whose
# name makes taking it atomic. A reclamation holds it (kind `reclaim`) from
# before it stops the registry until the registry answers again; stack-up
# holds it (kind `stack-up`) while it decides to start a stopped registry and
# starts it, so a start never overlaps a collection. The holder is named as
# the local Executor names a process, <pid>@<start in clock ticks>, so a
# gate a killed stack-up left is seen dead and removed by its id.
REGISTRY_GATE="$REGISTRY_NAME-gate"
# The identity of process <pid> (pid@start ticks, from /proc), or nothing
# when it is gone or a zombie.
proc_identity() { # pid
  local s
  s="$(cat "/proc/$1/stat" 2>/dev/null)" || return 0
  s="${s##*) }"
  set -- "$1" $s
  [[ "$2" == [ZXx] ]] || echo "$1@${21}"
}
# Takes the gate for this stack-up, held by process <pid>, and prints its
# id. Returns 3 while another live holder (a reclamation, alive or not, or a
# live stack-up) holds it, 1 when docker fails. Every gate is removed with -v:
# created from the registry's image, it has an anonymous volume of its own.
registry_gate_take() { # holder-pid
  local id kind holder _
  for _ in 1 2 3; do
    id="$(stand_docker create --name "$REGISTRY_GATE" --label "$INSTANCE_LABEL" \
      --label sandcastle-gate=stack-up --label "sandcastle-gate-holder=$(proc_identity "$1")" \
      "$REGISTRY_IMAGE" 2>/dev/null)" && echo "$id" && return 0
    read -r id kind holder < <(stand_docker inspect -f \
      '{{.Id}} {{index .Config.Labels "sandcastle-gate"}} {{index .Config.Labels "sandcastle-gate-holder"}}' \
      "$REGISTRY_GATE" 2>/dev/null) || continue # gone meanwhile, or docker fails
    if [[ "$kind" == stack-up && "$(proc_identity "${holder%@*}")" != "$holder" ]]; then
      stand_docker rm -v "$id" >/dev/null 2>&1 || true # a killed stack-up's: by id, never a newer one
      continue
    fi
    echo "stack-up: the registry gate $REGISTRY_GATE is held (${kind:-?} ${holder:-?}); the registry is left to its holder" >&2
    return 3
  done
  return 1
}
# Runs command... holding the gate, in a worker that is the gate's holder and
# outlives a killed stack-up: it ignores the signals a terminal or a kill of
# the stand's scripts sends, so the gate stays live until the command (a
# docker start or create the daemon may still carry out) has returned, then
# releases it by id. Returns 3 while another holds the gate, 1 on a failure.
registry_gated() { # command...
  (
    trap '' INT TERM HUP PIPE
    me=$BASHPID rc=0
    gate="$(registry_gate_take "$me")" || exit
    "$@" || rc=1
    stand_docker rm -v "$gate" >/dev/null 2>&1 || rc=1
    exit "$rc"
  )
}
# Holds the gate while a reclamation (or another stack-up) holds it: then
# the registry is not ours to start, nor to wait for.
registry_gate_held() { stand_docker inspect "$REGISTRY_GATE" >/dev/null 2>&1; }

# Runs the stand's registry, on <port> when given, and prints its port: a
# stopped one is started again (on the port it was created with), a missing
# one created anew on the same volume, each decided and done while holding
# the registry gate; one that runs is left as it is. A fresh one gets a port
# the daemon picks, then is created again bound to it, so that a `docker
# start` after a `docker stop` keeps the address settings.yaml holds; a given
# port is printed as it is. Returns
# 3, printing nothing and starting nothing, while another holds the gate (a
# reclamation starts the registry itself). Fails, creating nothing more, at
# the first docker command that fails (it runs in a command substitution,
# where errexit does not hold).
registry_state() { stand_docker inspect -f '{{.State.Running}}' "$REGISTRY_NAME" 2>/dev/null || true; }
registry_up() { # [port]
  local port="${1:-}"
  if [[ "$(registry_state)" != true ]]; then
    registry_gated registry_start "$port" || return
  fi
  # A saved port stays the registry's (a start keeps it): not looked up, as a
  # reclamation's stop would make the lookup fail.
  [[ -n "$port" ]] || { port="$(registry_port)" && [[ -n "$port" ]]; } || return 1
  echo "$port"
}
registry_start() { # [port]; with the gate held
  local port="${1:-}"
  case "$(registry_state)" in
    true) ;;
    false) stand_docker start "$REGISTRY_NAME" >/dev/null || return 1 ;;
    *)
      stand_docker volume create --label "$INSTANCE_LABEL" "$REGISTRY_NAME" >/dev/null || return 1
      registry_run "$port" || return 1
      if [[ -z "$port" ]]; then
        port="$(registry_port)" && [[ -n "$port" ]] || return 1
        stand_docker rm -f "$REGISTRY_NAME" >/dev/null || return 1
        registry_run "$port" || return 1
      fi
      ;;
  esac
}

# The registry's address, host:port, on a host where its loopback-published
# <port> answers /v2/ (from this machine: localhost, or host.docker.internal
# where the daemon runs in a VM, as on OrbStack), whatever SANDCASTLE_PUBLISH_HOST
# names for staging URLs; fails while neither answers.
registry_address() { # port
  local h
  for h in host.docker.internal localhost; do
    http_ok "$h:$1" "" get /v2/ && echo "$h:$1" && return 0
  done
  return 1
}

# Asks the stand's registry for the manifest of <reference>, the full
# reference the events name ([<registry>/]<repository>@<digest>): prints the
# manifest and succeeds when the registry has it; fails naming the status (or
# that the registry does not answer) when not, 2 for a malformed reference.
registry_get() { # reference
  if (($# != 1)); then
    echo "registry-get: give one reference, as the events name it: <registry>/<repository>@sha256:<digest>" >&2
    return 2
  fi
  local ref="${1#"$SANDCASTLE_REGISTRY"/}" code line
  if [[ ! "$ref" =~ ^[a-z0-9][a-z0-9._/-]*@sha256:[0-9a-f]{64}$ ]]; then
    echo "registry-get: give the reference as the events name it, <registry>/<repository>@sha256:<digest>: '$1'" >&2
    return 2
  fi
  { exec 3<>"/dev/tcp/${SANDCASTLE_REGISTRY%:*}/${SANDCASTLE_REGISTRY##*:}"; } 2>/dev/null || {
    echo "registry-get: the registry $SANDCASTLE_REGISTRY does not answer" >&2
    return 1
  }
  printf 'GET /v2/%s/manifests/%s HTTP/1.1\r\nHost: %s\r\nAccept: %s\r\nConnection: close\r\n\r\n' \
    "${ref%@*}" "${ref#*@}" "$SANDCASTLE_REGISTRY" \
    "application/vnd.oci.image.manifest.v1+json, application/vnd.oci.image.index.v1+json" >&3
  read -r -t 10 _ code _ <&3 || code=""
  while IFS= read -r -t 10 line <&3 && [[ -n "${line%$'\r'}" ]]; do :; done
  [[ "$code" != 200 ]] || cat <&3 # the manifest's bytes as served, so they hash to its digest
  exec 3<&-
  [[ "$code" == 200 ]] || {
    echo "registry-get: ${code:-no answer} from $SANDCASTLE_REGISTRY for $ref" >&2
    return 1
  }
}

# Tells whether the registry's storage holds the data of the blob <digest>,
# reading its volume read-only (a container of the registry's image with the
# registry container's volumes, removed after), not over HTTP, so it answers
# while the registry is stopped too: prints `<digest> stored <bytes>` and
# succeeds, or prints `<digest> not stored` and returns 1; 2 for a malformed
# digest, 3 when the volume could not be read.
REGISTRY_BLOBS=/var/lib/registry/docker/registry/v2/blobs
registry_blob() { # digest
  if (($# != 1)) || [[ ! "$1" =~ ^sha256:[0-9a-f]{64}$ ]]; then
    echo "registry-blob: give one digest, sha256:<64 hex>" >&2
    return 2
  fi
  local hex="${1#sha256:}" out
  # Only a lookup that finds no such file is "not stored"; any other failure
  # of it (a directory not readable, a path that is no directory) is exit 3.
  out="$(stand_docker run --rm --label "$INSTANCE_LABEL" --volumes-from "$REGISTRY_NAME:ro" \
    --entrypoint sh "$REGISTRY_IMAGE" -c 'if s="$(stat -c "%F %s" "$1" 2>&1)"; then echo "$s"; else case "$s" in *": No such file or directory"*) echo none ;; *) echo "$s" >&2 ;; esac; fi' \
    sh "$REGISTRY_BLOBS/sha256/${hex:0:2}/$hex/data")" || out=""
  case "$out" in
    none) echo "$1 not stored" && return 1 ;;
    "regular file "[0-9]* | "regular empty file "[0-9]*) echo "$1 stored ${out##* }" ;;
    *) echo "registry-blob: the volume of $REGISTRY_NAME could not be read" >&2 && return 3 ;;
  esac
}
