#!/usr/bin/env bash
# Build from the same inputs in a checkout and an unpacked release. mdBook
# copies non-Markdown files from its source tree, including any private logs.
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p target
work=$(mktemp -d "$PWD/target/handbook.XXXXXXXX")
trap 'rm -rf "$work"' EXIT

while IFS= read -r file; do
    case "$file" in
        book.toml|book.css|docs/*) destination="$work/source/$file" ;;
        bootstrap/*|demo/*) destination="$work/site/$file" ;;
        *) continue ;;
    esac
    mkdir -p "$(dirname "$destination")"
    cp "$file" "$destination"
done < book-files.txt

mdbook build "$work/source" --dest-dir "$work/site/docs"
test -s "$work/site/docs/index.html"
rm -rf target/book
mv "$work/site" target/book
echo "Open target/book/docs/index.html"
