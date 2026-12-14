# Release and upgrade checks

The [workspace version](../Cargo.toml) controls the tag, archive directory
and current Store recording. The [workflow](../.github/workflows/release.yml)
rejects a mismatched tag before building. Use a branch for rehearsal.
**Pushing a matching tag publishes the release.** Check authorization
before tagging. Under [decision 36](decisions.md#36-releases-and-their-channels)
the owner requests each release.

## Upgrade checks

Only tagged releases establish baselines. A prerelease records into its
release's directory, `recorded/<major.minor.patch>/`, and is never one. Support upgrades one release
at a time. Keep journal changes additive so an old execution can finish
during an upgrade and its successor can resume from the recorded bundle.

1. Register new key patterns and readers in [KINDS](../crates/sandcastle-core/src/kinds.rs).
   The in-memory Store and Google Cloud double reject unknown kinds.
   Extend the [recording scenario](../crates/sandcastle/tests/it/recorded/)
   to write every new field, including optional ones.
2. Run `mise run test:acceptance -- recorded::` from the repository root.
   The [tests](../crates/sandcastle/tests/it/recorded.rs) compare the current
   kinds, field names and types. They cannot detect a field omitted by
   every example. Both adapters must read the current and preceding
   recordings and destroy the live staging `kept` after expiry, with the
   binary specified in its bundle even when the instance ships a newer one.
3. For an intentional format change, run `mise run record` and commit
   `recorded/<version>/` with the change. **This replaces the current
   recording.** Never regenerate a released recording. Fix the reader
   if it fails on the previous release.

Keep the raw bytes. Local files include generations and tombstones.
Google Cloud uses bucket objects and `generations.json`. Both recordings
include state and registry data for teardown. Keep secret scanning active
even though formatting hooks skip [recorded/](../recorded/).

## Rehearse

Run the release workflow on the intended branch with
`gh workflow run release.yml --ref <branch>` or push the commit to a
temporary `rehearsal/<name>` branch. Check the run for that commit and
remove the temporary branch afterward. A rehearsal uploads workflow
artifacts without publishing. It also builds the amd64 stand stage of
the [image recipe](../bootstrap/gcp/Dockerfile) on top of the release image.

Check the archive when adding public material. List each file in
[book-files.txt](../book-files.txt) and each chapter in the
[table of contents](../docs/SUMMARY.md). Include supporting files such
as provider locks. The [packer](../xtask/src/archive.rs) rejects untracked
files, missing paths and symlinks. Links never select files. Run
`mise run docs:check` and `mise run test:acceptance -- guides::` to
check the book, examples and links, including the unpacked archive.

## Publish and recover

After the gate and rehearsal pass on the release commit, an authorized
maintainer tags it `v<version>` and pushes that tag. The
[publisher](../xtask/src/release.rs) uploads assets to a draft, pushes
each platform image by digest, names the combined index by version
(without `v`) and commit, then publishes the draft.

If the run fails, check `gh release view v<version> --json isDraft,publishedAt`
before retrying. The final request can succeed even if the reply is lost.

| Observed state | Safe next action |
| --- | --- |
| Draft or confirmed absent | For a transient failure, run `gh run rerun <run> --failed`. The publisher reuses matching assets and replaces incomplete or changed uploads. The image may already exist. |
| Unpublished and a code or workflow fix is needed | Remove the draft and tag after confirming their state. Fix the problem and rehearse again with the same version. |
| Published | Never replace assets or move the tag. A rerun only verifies the files and image names. Correct defects in the next version. |

Verify anonymously. Follow the [CLI installation](../docs/introduction/install.md)
to check the checksums and version, and unpack `sandcastle-docs.tar.gz`
under `sandcastle-<version>/`. Check both names of
`ghcr.io/umum-ai/sandcastle` on `linux/amd64` and `linux/arm64`.
Use `crane digest --platform linux/amd64 ghcr.io/umum-ai/sandcastle:<version>`
for the manifest the Google Cloud bootstrap needs.

## Channels

After the GitHub release, the publish job runs one script per package
manager. Each skips what its registry already holds, so rerun a failed
job whole. A rehearsal passes `--dry-run`. It packs and builds every
crate and npm package, prints the formula and uploads nothing.

| Script | Publishes | Authorized by |
| --- | --- | --- |
| [publish-crates.sh](../scripts/publish-crates.sh) | `sandcastle-cli` and the six crates it depends on, in dependency order | crates.io trusted publishing |
| [publish-npm.sh](../scripts/publish-npm.sh) | One npm package per platform binary and `@umum-ai/sandcastle`, which [runs](../scripts/npm/sandcastle.js) the installed one | npm trusted publishing |
| [publish-brew.sh](../scripts/publish-brew.sh) | `Formula/sandcastle.rb` in `umum-ai/homebrew-tap`, with the release's addresses and checksums | The repository secret `HOMEBREW_TAP_TOKEN`, a fine-grained token with Contents write on the tap alone |

A published crate or npm version is permanent. Correct a defect in the
next version. A version with a hyphen is a prerelease: its GitHub
release is marked so and never becomes the latest, it goes to the npm
tag `dev`, and it never reaches the tap. A crate must build alone from crates.io. Declare each
feature it uses instead of relying on another member to enable it.
The rehearsal catches a missing one.

### Set up the channels

Both registries trust a workflow only for a package that exists.
[publish-setup.sh](../scripts/publish-setup.sh) creates each package
once as `<version>-dev` and registers `release.yml` as its trusted
publisher. The owner supplies short-lived tokens and runs it with the
binaries of a rehearsal of the same commit.

1. Run a rehearsal and collect its binaries. Replace `<run>` with the
   run ID that `gh run list` shows.

   ```sh
   gh workflow run release.yml --ref <branch>
   gh run list --workflow release.yml --limit 1
   gh run download <run> --dir rehearsal
   mkdir dist && find rehearsal -type f -name 'sandcastle-*-*' -exec cp {} dist/ \;
   ```

2. Create the npm organization `umum-ai` and a granular access token
   with read and write access to its packages and the two-factor bypass.
   On crates.io create a token with the scopes `publish-new` and
   `trusted-publishing`. Let both expire within a day.
3. Run the setup. Either token alone sets up its own registry.

   ```sh
   NPM_TOKEN=<token> CARGO_REGISTRY_TOKEN=<token> scripts/publish-setup.sh dist
   ```

   crates.io accepts five new crates at once and then one every ten
   minutes. Run the setup again at the time its refusal names.
4. No npm token can change a trusted publisher. The script prints the
   command that registers `release.yml` for each of the four packages.
   Run it in a session of `npm login`. A new package takes some minutes
   to appear. Until then a second run of the setup fails with 409.
5. Check that every npm package and crate lists `release.yml` of
   `umum-ai/sandcastle` as a trusted publisher. The script names each
   crate page it could not configure. Then revoke both tokens.

Add a package or crate to its publishing script and to the setup, and
run the setup again before the release that first ships it.

## Roadmap and changelog

[Decision 35](decisions.md#35-roadmap-changelog-and-issues) separates
planned work from released work. The change that completes a
[roadmap](../docs/roadmap.md) item appends **done** to it and leaves it
in place. Before implementing an item, make its entry state the outcome
a user will see.

In the release commit, add the version's section at the top of the
[changelog](../docs/changelog.md). Move each **done** item there and
renumber the rest in the same order. Add the user-visible fixes and
changes that had no roadmap item. Find them in the issues closed and
pull requests merged since the previous tag. Write for a user choosing
whether to upgrade. Leave internal work out.

## Start the next version

In the first change after release, bump `workspace.package.version` and
the version of each member under `workspace.dependencies`. Cargo refuses
to build while they differ. Update the workspace lockfile and point both [shipped skills](../skills/)
at the new handbook tag. Run `mise run record` for the new version and
commit its directory. Verify that the released directory did not change.
