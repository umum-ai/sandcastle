# The collector of the registry's stored bytes, the one owner of what counts
# as a link. Run as `sh -c "$script" collector <root> check|delete <digest>...`
# on registry:3.0.0's storage, <root> being its docker/registry/v2 (in the
# registry container's own image, its volumes mounted; its tests run it on a
# directory tree). A digest is linked when a `link` file in any repository's
# `_layers` or `_manifests` (nested repository names included) names it; an
# empty `_layers/sha256/<hex>/` or `_manifests/revisions/sha256/<hex>/` with
# no `link` (what a DELETE leaves) links nothing. For each digest it prints
# one line:
#   unlinked <digest> <bytes>  its data is stored and nothing links it (check:
#                              eligible; delete: its data deleted)
#   linked <digest>            a link names it: its data stays
#   absent <digest>            no data stored
#   unresolved <digest> <why>  the links could not be read: never taken as
#                              linked or free
# Check deletes nothing; delete deletes exactly what check names unlinked
# on the same tree. Only the data of the digests given is touched: no
# manifest, tag or link, nor any other blob.
set -u
root=${1:?root} mode=${2:?mode}
shift 2
case $mode in
check | delete) ;;
*)
  echo "collector: mode $mode: check or delete" >&2
  exit 2
  ;;
esac
paths=$(mktemp) && links=$(mktemp) && errs=$(mktemp) || exit 1
trap 'rm -f "$paths" "$links" "$errs"' EXIT
why=
if [ ! -d "$root" ]; then
  why="no storage at $root"
elif [ -e "$root/repositories" ]; then
  find "$root/repositories" -type f -name link \( -path '*/_layers/*' -o -path '*/_manifests/*' \) \
    >"$paths" 2>"$errs" || why="the link scan failed: $(head -n 1 "$errs")"
  # each link's content, a digest, on a line of its own (the registry
  # writes none after it); a link that cannot be read fails the scan
  while [ -z "$why" ] && IFS= read -r path; do
    { cat -- "$path" && echo; } >>"$links" 2>"$errs" ||
      why="the link scan failed: $(head -n 1 "$errs")"
  done <"$paths"
fi
for d; do
  hex=${d#sha256:}
  if [ "$d" = "$hex" ] || [ ${#hex} -ne 64 ] || [ -n "$(printf %s "$hex" | tr -d 0-9a-f)" ]; then
    echo "unresolved $d not a sha256 digest"
    continue
  fi
  if [ -n "$why" ]; then
    echo "unresolved $d $why"
    continue
  fi
  # grep: 0 a match, 1 none; anything else is a failed lookup, never "none"
  grep -qxF "$d" "$links" 2>"$errs"
  case $? in
  0)
    echo "linked $d"
    continue
    ;;
  1) ;;
  *)
    echo "unresolved $d the link lookup failed: $(head -n 1 "$errs")"
    continue
    ;;
  esac
  dir=$root/blobs/sha256/${hex%"${hex#??}"}/$hex
  if [ ! -e "$dir/data" ]; then
    echo "absent $d"
    continue
  fi
  if ! size=$(wc -c <"$dir/data"); then
    echo "unresolved $d its data could not be read"
    continue
  fi
  if [ "$mode" = delete ]; then
    if ! rm -f "$dir/data"; then
      echo "unresolved $d its data could not be deleted"
      continue
    fi
    rmdir "$dir" 2>/dev/null
  fi
  echo "unlinked $d $((size))"
done
