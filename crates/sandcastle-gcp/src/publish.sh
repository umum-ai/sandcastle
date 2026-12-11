# The asset publishing step of a Cloud Build build (build.rs), run by bash in
# gcr.io/cloud-builders/gcloud as the builder identity: publishes the files
# the build step exported into <dir> as an asset bundle (PRD §9.3: the
# empty config, one gzipped tar of the files, the artifact type
# application/vnd.sandcastle.assets.v1) at <destination>
# (<host>/<project>/<repository>/<package>:<tag>) through the OCI
# distribution API, with the registry token the host's token service gives
# for the identity's Google token. Unproven against Google until the stand.
set -euo pipefail
dir="$1" destination="$2"
host="${destination%%/*}" rest="${destination#*/}"
repo="${rest%:*}" tag="${rest##*:}"
work="$(mktemp -d)"
# links kept as links, neither times nor owners, in the order of their names
tar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner -C "$dir" -cf - . | gzip -n >"$work/layer"
printf '{}' >"$work/config"
digest() { echo "sha256:$(sha256sum "$1" | cut -d' ' -f1)"; }
layer="$(digest "$work/layer")" config="$(digest "$work/config")"
json() { python3 -c 'import json, sys; print(json.load(sys.stdin)[sys.argv[1]])' "$1"; }
google="$(gcloud auth print-access-token)"
token="$(curl -fsS -u "oauth2accesstoken:$google" "https://$host/v2/token?service=$host&scope=repository:$repo:push,pull" | json token)"
auth=(-H "Authorization: Bearer $token")
# a monolithic upload: POST, then PUT the bytes at the location with ?digest=
upload() { # file digest
  local location sep='?'
  location="$(curl -fsS "${auth[@]}" -X POST -D - -o /dev/null "https://$host/v2/$repo/blobs/uploads/" |
    tr -d '\r' | sed -n 's/^[Ll]ocation: //p')"
  [[ "$location" == http* ]] || location="https://$host$location"
  [[ "$location" != *'?'* ]] || sep='&'
  curl -fsS "${auth[@]}" -X PUT -H 'Content-Type: application/octet-stream' --data-binary "@$1" \
    "$location${sep}digest=$2" >/dev/null
}
upload "$work/layer" "$layer"
upload "$work/config" "$config"
manifest="$(printf '{"schemaVersion":2,"mediaType":"application/vnd.oci.image.manifest.v1+json","artifactType":"application/vnd.sandcastle.assets.v1","config":{"mediaType":"application/vnd.oci.empty.v1+json","digest":"%s","size":%s},"layers":[{"mediaType":"application/vnd.oci.image.layer.v1.tar+gzip","digest":"%s","size":%s}]}' \
  "$config" "$(stat -c %s "$work/config")" "$layer" "$(stat -c %s "$work/layer")")"
curl -fsS "${auth[@]}" -X PUT -H 'Content-Type: application/vnd.oci.image.manifest.v1+json' --data-binary "$manifest" \
  "https://$host/v2/$repo/manifests/$tag" >/dev/null
echo "published $destination"
