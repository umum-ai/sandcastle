# Release and upgrade checks

The [workspace version](../Cargo.toml) controls the tag, archive directory
and current Store recording. The [workflow](../.github/workflows/release.yml)
rejects a mismatched tag before building. Use a branch for rehearsal.
**Pushing a matching tag publishes the release.** Check authorization
before tagging. [Decision 26](decisions.md#26-initial-release) granted
tag permission only for the original program.

## Upgrade checks

Only tagged releases establish baselines. Support upgrades one release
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

In the first change after release, bump `workspace.package.version`,
update the workspace lockfile and point both [shipped skills](../skills/)
at the new handbook tag. Run `mise run record` for the new version and
commit its directory. Verify that the released directory did not change.
