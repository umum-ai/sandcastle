# Builds and their artifacts

How Sandcastle builds a staging's images and asset bundles: what belongs to
one incarnation, the keys builds are indexed by, and asset bundles in the
registry. What happens to them later: [bundles](bundles.md),
[removal](removal.md), [the registry's stored bytes](reclaim.md).

## One incarnation's artifacts

Nothing is shared between stagings. A staging's incarnation is its name from a
create to the destroy that ends it, named by the name and the seq of that
create (the journal keeps seqs through a destroy, so a name created again is a
new incarnation). Everything a build makes or the staging applies belongs to
one incarnation and is reused only by it: its `builds/` entries, the image
tags issued for its builds, its asset artifacts (in a registry repository of
its own) and its `bundles/`. Another staging, or the same name created again,
never hits them, even with identical inputs, and its removal never reaches
what another incarnation made: an image ID two incarnations built alike goes
only with its last tag, and a blob two artifacts share stays in the other's
repository.

## Build keys

Builds are keyed (PRD §9.3): an image's key hashes its build inputs (the
context's contents, Dockerfile, target, templated args, output kind, builder
version), never the commit SHA, within its incarnation. Only a `builds/` entry
of the same incarnation that an execution wrote after a successful build is a
hit (an update reuses what an earlier seq of it built: `from` names that seq);
a miss is claimed create-if-absent and built once, others of the incarnation
needing the key wait for it; a failed or abandoned claim does not block the
key, a live one is never taken over. The stack runs each image by its digest,
never by a reusable tag: on the local adapter `images{svc}` is the digest;
on Google Cloud, the complete reference `<images_repository>/build@<digest>`
in Artifact Registry, composed only for the IaC run (the bundle and the
`builds/` entry keep the digest). A build's log is its whole output, kept
and linked under the `public_url`, or the builder's own absolute link
(Cloud Build's `logUrl`), linked as it is in the result block and the
events ([gcp](gcp.md#builds-state-and-remnants)).

## Asset bundles

A service whose build has `output: assets` (and a `target`) is built into an
asset bundle (PRD §9.3): the stage's files exported with `--output type=local`
and pushed as an OCI artifact to the instance's `Registry` (PRD §8; on the
local adapter a registry container of the stand, spoken to with `oci-client`
over plain HTTP at `cloud.local.registry`, by every execution whoever launched
it), in a repository of its incarnation under the instance's
(`sandcastle/<instance>-i/…`), addressed by its digest. It goes through the
same index, claims, waiters, attempt tag and recovery as an image (the push is
tagged with the attempt, and a claim taken from a dead execution finds its
artifact by that tag in the registry, as a failed push does at once: its
answer may be lost after the registry committed it, and with the registry not
answering the claim stays for its next taker); the output kind is part of the
key. The events show the asset as a miss or a hit (`asset`), its push
(`asset_pushed`) and each pull (`asset_pulled`), each naming the full
reference `<registry>/<repository>@<digest>`; the result block shows it under
`builds` as an image, with that `reference`. Before an apply, a destroy or the
replay of a dead apply, each asset is pulled by digest into a local directory,
which the stack gets as `assets{svc}`; the bundle records the digest, never
the path, so destroy and replay pull again and fetch nothing from GitHub. A
failed push or pull fails its step naming the digest and the registry.
