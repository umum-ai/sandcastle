#!/usr/bin/env bash
# The stand's OCI registry (keyed by EPIC_ID, default key `local`; started by
# stack-up.sh):
#   registry.sh list             every artifact it holds, tagged or not, one
#                                `<repository>@sha256:<hex>` per line (sorted;
#                                nothing when it holds none)
#   registry.sh delete <digest>  deletes the artifact `sha256:<hex>` from every
#                                repository holding it, printing each
#                                `<repository>@<digest>` deleted; fails when
#                                none holds it
# An artifact is a manifest: `list` reads the registry's storage (the HTTP API
# lists tags only, never untagged manifests); `delete` goes through the HTTP
# API (DELETE /v2/<repository>/manifests/<digest>), after which a pull of that
# digest answers 404. Its blobs stay in the storage until stack-down.sh.
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/instance.sh"

log() { echo "registry: $*" >&2; }
REGISTRY="sandcastle-registry-$KEY"
[ -f "$DATA/registry.addr" ] || { log "no registry of $KEY; run stack-up.sh first"; exit 1; }
[ "$(owner container "$REGISTRY")" = "$KEY" ] ||
  { log "the container $REGISTRY is not labelled sandcastle-instance=$KEY; not ours to read or change"; exit 1; }

list() {
  local repos=/var/lib/registry/docker/registry/v2/repositories
  # A deleted manifest loses its revision's `link`, so only held ones match;
  # an empty registry has no `repositories` yet.
  docker exec "$REGISTRY" sh -c "[ ! -d $repos ] || find $repos -path '*/_manifests/revisions/sha256/*/link'" |
    sed -E "s|^$repos/(.*)/_manifests/revisions/sha256/([0-9a-f]{64})/link$|\1@sha256:\2|" | sort
}

case "${1:-}" in
  list) list ;;
  delete)
    DIGEST="${2:-}"
    printf '%s' "$DIGEST" | grep -Eqx 'sha256:[0-9a-f]{64}' || { log "delete takes a digest sha256:<64 hex>"; exit 1; }
    found=""
    for artifact in $(list | grep -F "@$DIGEST" || true); do
      repo="${artifact%@*}"
      code="$(curl -s -o /dev/null -w '%{http_code}' -X DELETE "http://$(cat "$DATA/registry.addr")/v2/$repo/manifests/$DIGEST")"
      [ "$code" = 202 ] || { log "deleting $artifact answered $code"; exit 1; }
      echo "$artifact"
      found=1
    done
    [ -n "$found" ] || { log "$DIGEST is not in the registry of $KEY"; exit 1; }
    ;;
  *)
    log "usage: registry.sh list | registry.sh delete sha256:<hex>"
    exit 1
    ;;
esac
