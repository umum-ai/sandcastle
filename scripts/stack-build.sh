#!/usr/bin/env bash
# Asks ahead for what a start of EPIC_ID's stand would wait for, and returns
# at once (the stack-build of t3.json: a program runs it when a milestone
# that gets a stand has passed its epic). With SANDCASTLE_GCP_TEST_PROJECT
# set that is the instance's image of the committed inputs
# (scripts/image-tag.sh): one ghcr lacks is asked of GitHub Actions
# (gcp_image_ask), one it holds is asked of nobody, as after a commit that
# changes only tests or examples of the crates or what a manifest says for
# them alone, which are no inputs. Without the project there is nothing to ask
# for: the local stand builds on this machine.
# gcp-up.sh does not rely on it: it asks itself for an image ghcr lacks, and
# waits. Exits 1 when the inputs have uncommitted changes, ghcr refuses the
# read or the push fails.
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/stack-lib.sh"
[[ -n "${SANDCASTLE_GCP_TEST_PROJECT:-}" ]] || exit 0
source "$ROOT/scripts/stack-lib/gcp.sh"
cd "$ROOT"
tag="$(scripts/image-tag.sh)" || exit 1
# ghcr is read anonymously: an empty docker config of its own
config="$(mktemp -d)"
trap 'rm -rf "$config"' EXIT
echo '{}' >"$config/config.json"
if err="$(DOCKER_CONFIG="$config" crane digest "$GHCR:$tag" 2>&1 >/dev/null)"; then
  echo "stack-build: $GHCR:$tag is built"
elif grep -q MANIFEST_UNKNOWN <<<"$err"; then
  gcp_image_ask "$tag" || {
    echo "stack-build: could not push HEAD to stand/$tag of origin" >&2
    exit 1
  }
  echo "stack-build: GitHub Actions builds $GHCR:$tag (HEAD went to stand/$tag of origin)"
else
  echo "stack-build: could not read $GHCR:$tag (the package must be public, $GHCR_SETTINGS): $err" >&2
  exit 1
fi
