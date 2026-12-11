# Releasing

How a version is rehearsed and released, for who maintains Sandcastle. All of
it runs on GitHub Actions (`.github/workflows/release.yml`), free for a public
repository. The version has one place, `[workspace.package] version` of
`Cargo.toml`.

## What a release is

A tag `v<version>` publishes the GitHub Release of that name:

| Asset | What it is |
|---|---|
| `sandcastle-aarch64-apple-darwin` | the binary for macOS, built on an Apple runner |
| `sandcastle-x86_64-unknown-linux-musl`, `sandcastle-aarch64-unknown-linux-musl` | the static binaries for Linux, each built on a runner of its architecture, the ones in the image |
| `sandcastle-docs.tar.gz` | The handbook sources and build script, README, license, both MCP skills, Google Cloud bootstrap module and example repositories under `sandcastle-<version>/` |
| `SHA256SUMS` | the checksums of the others, for `sha256sum -c`, with `--ignore-missing` where only some were downloaded |

[The archive manifest](../book-files.txt) lists each public file by its
repository path. Add new chapters there and in the
[table of contents](SUMMARY.md). Include any supporting files the reader
needs, such as provider lock files. The packer rejects missing files,
untracked paths and symlinks. Links never add files to a release.
The guide tests check local links in the extracted archive.

The release notes are the list GitHub generates of the pull requests merged since the
release before, internal ones too.

The tag also publishes the image `ghcr.io/umum-ai/sandcastle:<version>`, also
`:<commit>`, for `linux/amd64` and `linux/arm64`, each built on a runner of its
architecture: the binary, the default `tofu`, the skills and the [secret
links](gcp.md#the-secrets). It holds nothing of the stand. Each platform is
one manifest, without attestations, so the one `bootstrap/gcp` wants is copied
by its digest: `crane digest --platform linux/amd64
ghcr.io/umum-ai/sandcastle:<version>`.

The image has one recipe, `bootstrap/gcp/Dockerfile`, by its stages: `binary`,
which the release publishes; `image`, the released image; `stand`, that image
with the stand's parts, which only [a stand](../demo/gcp.md) asks for
(`.github/workflows/image.yml`, under the tag `src-<hash of its inputs>` and
no other).

## A rehearsal

Push the commit to a throwaway branch, and remove it afterwards:

```sh
git push origin HEAD:refs/heads/rehearsal/<name>
gh run list --workflow release.yml --branch rehearsal/<name>   # green: the release of this commit builds
git push origin --delete rehearsal/<name>
```

It makes the same builds and checks as a release, and the stand's `amd64`
image on top of the released one, packs the archive and writes the checksums.
It publishes nothing: no release, no image under any name. Its binaries,
images and archive are the run's artifacts. Once the workflow is on the
default branch, `gh workflow run release.yml --ref <branch>` rehearses too.

## A release

1. The gate and a rehearsal are green on the commit to release.
2. Tag it and push the tag:

   ```sh
   git tag v<version> && git push origin v<version>
   ```

   A tag that is not the `v<version>` of the code fails the run's first job,
   `check`, which names both; nothing is built or published. Delete such a tag.
3. Read the run. Its last job, `publish`, publishes, in this order: a draft
   release, its assets, each platform's image by digest alone, the image's
   names (`<version>`, then the commit) on the index of the two, and at the
   very end the draft becomes the release. A run takes about 10 minutes, and
   longer while its `macos` job is `queued`: GitHub has few macOS runners, and
   the first release waited 5 minutes for one. That is no failure. After 15
   minutes without a runner GitHub cancels the job and the run fails, as the
   first rehearsal of `v0.1.1` did: run its failed jobs again, as below, in a
   rehearsal too.
4. Look at the release once as its users do, with no login: its page and its
   five files, their checksums, what a binary answers to `--version`, what the
   archive unpacks to, and the image pulled under both names for both platforms.
   A fault found here is repaired in the next version.

A run that failed may have published the release all the same: GitHub can make
the draft the release and lose its answer, and a step after the publication can
fail. Ask which it is:

```sh
gh release view v<version> --json isDraft,publishedAt
```

`"isDraft": false` is the published release. A draft, which only maintainers
see, or `release not found` is none yet; the image may be there. When the
fault was GitHub's, run the failed jobs again in both cases
(`gh run rerun <run> --failed`):

- A draft is completed. An asset it holds with the same bytes stays, one cut
  short or with other bytes is replaced, and both names go on the images of the
  run that completes it. Run again from the start, the workflow builds anew, and
  its builds replace the first one's.
- A published release never changes: a run on its tag only checks that each
  asset is there and that the image's two names are on one image, and succeeds.
  It fails, and changes nothing either, where one of them is not, as after a
  publication by hand, or where GitHub or the registry does not answer: run it
  again then.

When the fault is in the code or the workflow, a release that is not published
is taken back: delete the tag and the draft, repair the fault and begin again at
step 1 with the same version. A published one stays as it is, and the fault is
repaired in the next version. This is a maintainer obligation even where
the repository settings allow replacing assets. For example, the archived
`v0.1.0` guide gives incorrect checksum instructions. Use the corrected
instructions from `v0.1.1` for that check.

What decides this is `xtask/src/release.rs`, which the gate tests on doubles
of GitHub and the registry; `xtask/src/release/tools.rs` calls `gh` and
`crane` for it, and `xtask/src/archive.rs` packs the archive.

## After a release

In the first change that follows it:

1. Raise `[workspace.package] version` of `Cargo.toml` to the next version
   (`cargo check` writes it into `Cargo.lock`). From here the tag of the
   released version publishes nothing more. Update the handbook links in both
   `skills/adopt-sandcastle/SKILL.md` and `skills/use-sandcastle/SKILL.md`.
   Each URL must point to the new `v<version>` tag so MCP clients can read
   the matching handbook when the release goes live.
2. Leave `recorded/<released version>/` as it is, for good. It is what that
   version writes into the Store and its bundles, and the next release is tested
   to read it, no later one: an instance is upgraded one release at a time
   ([what the gate holds](upgrades.md#what-the-gate-holds),
   [rules](system/rules.md#release-compatibility)). A recording of
   another version than the code's is a released one, never written again.
3. `mise run record` makes `recorded/<next version>/`, which follows the code
   until that version is released in its turn.
