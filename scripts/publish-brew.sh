#!/usr/bin/env bash
# Writes the Homebrew formula of the release in <dist> and pushes it to the tap
# umum-ai/homebrew-tap (engineering/release.md#channels). The formula downloads the
# release's binaries, so the GitHub release is published first.
# usage: publish-brew.sh <dist> [--dry-run]    HOMEBREW_TAP_TOKEN can write the tap's contents.
#        SANDCASTLE_VERSION replaces the workspace's version.
set -euo pipefail
dist=$(cd "$1" && pwd)
dry=${2:-}
cd "$(dirname "$0")/.."

version=${SANDCASTLE_VERSION:-$(cargo pkgid -p sandcastle-cli)}
version=${version##*[@#]}
if [[ $version == *-* && $dry != --dry-run ]]; then
    echo "the tap takes no prerelease: $version"
    exit 0
fi
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

binary() { # <asset>: its address and checksum, as the formula states them
    local sum
    sum=$(awk -v asset="$1" '$2 == asset { print $1 }' "$dist/SHA256SUMS")
    [[ ${#sum} == 64 ]] || { echo "SHA256SUMS has no $1" >&2; exit 1; }
    echo "url \"https://github.com/umum-ai/sandcastle/releases/download/v$version/$1\""
    echo "      sha256 \"$sum\""
}

cat >"$work/sandcastle.rb" <<RUBY
class Sandcastle < Formula
  desc "Throwaway staging environments for changes across several GitHub repositories"
  homepage "https://umum-ai.github.io/sandcastle/"
  version "$version"
  license "Apache-2.0"

  on_macos do
    depends_on arch: :arm64
    on_arm do
      $(binary sandcastle-aarch64-apple-darwin)
    end
  end

  on_linux do
    on_arm do
      $(binary sandcastle-aarch64-unknown-linux-musl)
    end
    on_intel do
      $(binary sandcastle-x86_64-unknown-linux-musl)
    end
  end

  def install
    bin.install Dir["sandcastle-*"].first => "sandcastle"
  end

  test do
    assert_equal "sandcastle #{version}", shell_output("#{bin}/sandcastle --version").strip
  end
end
RUBY

if [[ $dry == --dry-run ]]; then
    cat "$work/sandcastle.rb"
    exit 0
fi

# the token reaches git through its environment, never an argument or the clone's config
export GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=http.https://github.com/.extraheader
GIT_CONFIG_VALUE_0="Authorization: Basic $(printf 'x-access-token:%s' "$HOMEBREW_TAP_TOKEN" | base64 | tr -d '\n')"
export GIT_CONFIG_VALUE_0
git clone --quiet --depth 1 https://github.com/umum-ai/homebrew-tap.git "$work/tap"
mkdir -p "$work/tap/Formula"
cp "$work/sandcastle.rb" "$work/tap/Formula/sandcastle.rb"
cd "$work/tap"
git add Formula/sandcastle.rb
if git diff --cached --quiet; then
    echo "the tap already has sandcastle $version"
    exit 0
fi
git -c user.name=sandcastle-release -c user.email=noreply@github.com commit --quiet -m "chore(release): sandcastle $version"
git push --quiet
echo "pushed sandcastle $version to umum-ai/homebrew-tap"
