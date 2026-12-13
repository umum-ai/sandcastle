# Install the Sandcastle CLI

Use the CLI to work with an existing instance or to set up a new one. For an
existing instance, ask the operator for its URL and release version. The same
binary runs the server on Linux.

## Use a package manager

Run one of these commands. Homebrew, npm and mise install the binary of
a release for macOS on Apple silicon or for Linux on x86-64 or Arm (64-bit).
Cargo builds the same version from source and needs Rust 1.92 or later.

```sh
brew install umum-ai/tap/sandcastle
```

```sh
npm install --global @umum-ai/sandcastle
```

```sh
cargo install --locked sandcastle-cli
```

```sh
mise use --global github:umum-ai/sandcastle
```

Check the result with `sandcastle --version`. Update with the same tool,
for example `brew upgrade sandcastle`.

Each command installs the newest release. To match your team's instance,
name its version. Homebrew offers only the newest one.

```sh
npm install --global @umum-ai/sandcastle@0.1.2
cargo install --locked sandcastle-cli@0.1.2
mise use --global github:umum-ai/sandcastle@0.1.2
```

npm and Cargo carry the releases after 0.1.1. For an earlier release, for
another platform's file or to run an instance, download the release as
described below.

## Download one release

Choose a version on the [releases page](https://github.com/umum-ai/sandcastle/releases).
Download `SHA256SUMS` and the binary for your computer into an empty directory.
Keep the filenames unchanged.

| Platform | Binary |
|---|---|
| Linux on Intel or AMD (64-bit) | `sandcastle-x86_64-unknown-linux-musl` |
| Linux on Arm (64-bit) | `sandcastle-aarch64-unknown-linux-musl` |
| macOS on Apple silicon | `sandcastle-aarch64-apple-darwin` |

If you plan to run the service, also download `sandcastle-docs.tar.gz` from
the same release. It includes the handbook, agent skills, example repositories
and Google Cloud bootstrap module.

## Check each download

On Linux, run this check in the download directory.

```sh
sha256sum --ignore-missing -c SHA256SUMS
```

On macOS, run this loop in the download directory to check each file.

```sh
for file in sandcastle-*; do
  grep -F "  $file" SHA256SUMS | shasum -a 256 -c -
done
```

Expect one `OK` for **each** file you downloaded besides `SHA256SUMS`. A
missing line or a failed check means you should stop. Check the release and
filenames, download fresh copies and verify them before continuing.

## Put the binary on your PATH

Set `BINARY` to the filename in the table. This example uses Linux on x86-64.

```sh
BINARY=sandcastle-x86_64-unknown-linux-musl
mkdir -p "$HOME/.local/bin"
install -m 755 "$BINARY" "$HOME/.local/bin/sandcastle"
export PATH="$HOME/.local/bin:$PATH"
sandcastle --version
```

The version should match the release tag without its leading `v`. If it
differs, check `command -v sandcastle` for a previous installation. Include
the same `PATH` setting in each shell where you use the CLI.

If you already have an instance, continue with the [quick start](quick-start.md).

## Prepare to run an instance

Unpack the archive in a private workspace. Keep the directory for future
updates. The installation guides run commands from its root.

```sh
tar -xzf sandcastle-docs.tar.gz
```

Enter the extracted `sandcastle-<version>` directory and follow the guide
for [one Docker host](../how-to/install-local.md) or [Google Cloud](../how-to/install-gcp.md).
