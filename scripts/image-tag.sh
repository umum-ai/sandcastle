#!/usr/bin/env bash
# Prints the tag of the sandcastle image (bootstrap/gcp/Dockerfile) of HEAD:
# src- and 16 hex of the SHA-256 of git's entries (mode, object, path) of
# the image's inputs, so that the same inputs give the same tag on any
# commit, and a mode or a link target changed alone gives another. GitHub
# Actions tags the image with it (.github/workflows/image.yml), gcp-up.sh
# pulls it by it. Refuses (exit 1) while an input has uncommitted changes:
# the image is built from the commit, not from the working tree.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
# What the image is built from; the paths of image.yml's push list the same.
inputs=(Cargo.toml Cargo.lock crates xtask skills demo/repos bootstrap/gcp/Dockerfile .github/workflows/image.yml)
changed="$(git status --porcelain -- "${inputs[@]}" | cut -c4- | tr '\n' ' ')"
[[ -z "$changed" ]] || {
  echo "image-tag: the image's inputs have uncommitted changes, commit them first: $changed" >&2
  exit 1
}
git ls-tree -r HEAD -- "${inputs[@]}" | sha256sum | cut -c1-16 | sed 's/^/src-/'
