#!/usr/bin/env bash
# Prints the tag of the stand's image (bootstrap/gcp/Dockerfile) of HEAD:
# src- and 16 hex of the SHA-256 of git's entries (mode, object, path) of
# the image's inputs, so that the same inputs give the same tag on any
# commit, and a mode or a link target changed alone gives another. GitHub
# Actions tags the image with it (.github/workflows/image.yml), gcp-up.sh
# pulls it by it. Refuses (exit 1) while an input has uncommitted changes:
# the image is built from the commit, not from the working tree.
#
# The inputs are the manifests, the lock file, each crate's and xtask's code,
# the skills, the demo's repositories, the recipe and its workflow. The tests
# and the examples of the crates and of xtask are none: the recipe builds the
# product's binary alone (cargo build --release -p sandcastle), which reads no
# file of them. A directory of that name inside src is code, so an input.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
# What the image is built from: the one list the refusal and the tag read.
inputs=(Cargo.toml Cargo.lock crates xtask skills demo/repos bootstrap/gcp/Dockerfile .github/workflows/image.yml)
for dir in 'crates/*/tests' 'crates/*/examples' xtask/tests xtask/examples; do
  inputs+=(":(exclude,glob)$dir/**")
done
# every untracked file by its name, whatever the host's git is set to show
changed="$(git status --porcelain --untracked-files=all --no-renames -- "${inputs[@]}" | cut -c4- | tr '\n' ' ')"
[[ -z "$changed" ]] || {
  echo "image-tag: the image's inputs have uncommitted changes, commit them first: $changed" >&2
  exit 1
}
# Nothing of them is uncommitted, so the index holds HEAD's entries
# (git ls-tree takes no exclusion).
git ls-files --stage -- "${inputs[@]}" | sha256sum | cut -c1-16 | sed 's/^/src-/'
