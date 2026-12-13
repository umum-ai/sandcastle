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
# product's binary alone (cargo build --release -p sandcastle-cli), which reads no
# file of them. A directory of that name inside src is code, so an input.
# Nor is what the manifest of a crate or of xtask says for them alone: its
# development dependencies and its targets of examples, tests and benches.
#
# GitHub's runner runs it right after the checkout: it takes git, bash,
# sha256sum and the POSIX tools, and no toolchain.
set -euo pipefail
export LC_ALL=C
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

# The header of a table of a manifest for its tests and examples alone:
# [dev-dependencies], [target.<a name or a cfg>.dev-dependencies], [[example]],
# [[test]], [[bench]] and the tables under each. A form it does not know (a
# quoted "dev-dependencies", a dotted key) is an input: at worst the tag
# changes.
s=$'[ \t\r]*'
key="([A-Za-z0-9_-]+|'[^']*'|\"([^\"\\\\]|\\\\.)*\")"
for_tests="^$s\\[\\[?$s((target$s\\.$s$key$s\\.$s)?dev[-_]dependencies|example|test|bench)$s(\\.$s$key$s)*\\]\\]?$s(#.*)?\$"

# The manifest $1 (a git object) without those tables. The comments and the
# blank lines above a line go with it. Only in a string of several lines can
# a line that is no header look like one of these: a manifest that has such a
# string is an input whole.
product() {
  local text line above='' keep=1
  text="$(git cat-file blob "$1")" || return
  if [[ "$text" == *'"""'* || "$text" == *"'''"* ]]; then
    printf '%s\n' "$text"
    return
  fi
  while IFS= read -r line; do
    if [[ "$line" =~ ^$s(#.*)?$ ]]; then
      above+="$line"$'\n'
      continue
    elif [[ "$line" =~ $for_tests ]]; then
      keep=
    elif [[ "$line" =~ ^$s\[ ]]; then
      keep=1
    fi
    [[ -z "$keep" ]] || printf '%s%s\n' "$above" "$line"
    above=
  done <<<"$text"
  [[ -z "$keep" ]] || printf '%s' "$above"
}

# Nothing of them is uncommitted, so the index holds HEAD's entries
# (git ls-tree takes no exclusion).
git ls-files -z --stage -- "${inputs[@]}" | while IFS= read -r -d '' entry; do
  # <mode> <object> <stage><tab><path>
  if [[ "$entry" =~ ^(100[0-7]+)\ ([0-9a-f]+)\ (.*$'\t'(crates/[^/]+|xtask)/Cargo\.toml)$ ]]; then
    entry="${BASH_REMATCH[1]} ${BASH_REMATCH[3]}"
    product "${BASH_REMATCH[2]}" # what counts of it, in place of its object
  fi
  printf '%s\0' "$entry"
done | sha256sum | cut -c1-16 | sed 's/^/src-/'
