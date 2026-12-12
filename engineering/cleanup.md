# Artifact cleanup under concurrent writes

[Destroy](staging.md#the-apply-boundary) removes deployed resources.
The [sweeper](../crates/sandcastle-core/src/sweep.rs) removes builds and
bundles. [Reclamation](#reclaiming-registry-storage) frees registry storage.
These operations can finish in different passes. A failed destroy still
needs the artifacts for its next attempt.

## Decide what can go

List incarnations in the Store **before** reading the journals. Reversing
the order could make a newly created incarnation look destroyed. Scope
every lookup by name and initial create sequence so a reused name cannot
inherit artifacts or revive holds.

- **Live, including failed.** Keep every bundle the journal references
  and every image and asset those bundles name. Also keep artifacts held
  by a sequence until a later sequence reaches `ready`. Start the grace
  period on the first observation without references. A hold resets it.
  Sweep only after more than twice `limits.ttl`.
- **Destroyed.** Start removing everything the incarnation built on the
  next pass, including unindexed attempts. Discover it from `sweep/`,
  `builds/` and `bundles/`. The journal has already dropped its references.
  The shared layer cache, trust records, events and logs stay.

Local passes remove directly. On [Google Cloud](gcp.md), a pass records
when references disappear and [launches a remover](../crates/sandcastle-core/src/ops/remover.rs)
with deployer permissions when work is due. Its launch record reduces
duplicate jobs. Correctness still depends on overlapping passes being safe.

## When reuse and removal overlap

Before publishing an artifact to the journal, take a
[hold](../crates/sandcastle-core/src/sweep/holds.rs) on its sweep record.
A remover marks the generation it checked, recording exactly which tags
and Store generations it may delete. A hold that lands first invalidates
the mark attempt. A reader that finds its generation marked, gone or
replaced treats the lookup as a miss. Rebuilding writes a new generation
and removes reissued tags from the mark. Even after a crash, a pass can
resume only the removal identified by that mark's generation.

For [images](../crates/sandcastle-core/src/sweep/image.rs), untag only
issued tags still listed on the instance's image and still in the mark.
Docker removes by name, so moving a tag between listing and untagging can
still lose it. Never force deletion. A shared image ID survives under
another tag. Keep the mark through deletion by ID so a crash after the
last untag leaves enough information to finish.

## Why assets need another step

Deleting a registry manifest by digest removes **all** its tags. A new
build can push identical bytes and get the same digest. Sweep bundles
first. A stored bundle protects its assets even after the journal drops
it. If any bundle cannot be read, mark no new assets in that incarnation.

```mermaid
stateDiagram-v2
    [*] --> Marked: Due and no stored bundle refers to it
    Marked --> Held: A fresh hold cancels removal
    Marked --> Deleting: Remove observed index entries and confirm no holds
    Deleting --> Deleting: Delete fails or times out
    Deleting --> Removed: Manifest gone and no late delete possible
    Removed --> Held: Waiting builder takes a new hold
    Held --> [*]: Check presence by digest
```

[`Deleting`](../crates/sandcastle-core/src/sweep/sweeper.rs) blocks new
holds. Record the remover and each request's dispatch time. After 20
seconds without an answer the delete may still land. Keep the record
until more than one `limits.expiry_interval` has passed since that
request. A takeover also requires confirmed death and more than one
interval since the last dispatch or ownership change. This assumes the
registry completes a request within one interval.

Every asset holder checks presence **after** acquiring its hold. If absent,
push the local export again or rebuild when no export remains. Replay must
fail on a missing pinned digest. An unreadable digest proves nothing.
[Race tests](../crates/sandcastle-server/tests/it/asset_sweep/deleting.rs)
cover delayed deletes and a waiting holder.

## Account for writes that outlive their caller

Keep a claim while its execution or build runs. Before deleting a claim,
[record what its attempt made](../crates/sandcastle-core/src/sweep/removal.rs)
so concurrent passes remove the same thing. Two local operations can
finish after their execution dies.

- **Docker load.** A late image tag can outlive its claim. To find
  [orphan tags](../crates/sandcastle-core/src/sweep/orphans.rs), list the
  instance's images, then build entries, then image records. This order
  catches the handoff from a build claim to an issued tag.
- **Manifest upload.** Record blob and manifest digests before upload.
  An accepted upload can finish even after the blobs are unlinked. If a
  dead attempt's tag is absent, unlink the blobs, queue their digests for
  reclamation and save the collection counter. Keep checking the tag.
  A higher counter with no hold proves the registry stopped and restarted.
  Check once more, delete the tag by name and remove recorded manifests
  by digest before dropping the blob record. A stop can leave just a tag
  index or an untagged revision. [Late upload tests](../crates/sandcastle-server/tests/it/removal/late.rs)
  exercise both cases. Without a collection the claim can persist.

## Reclaiming registry storage

Live sweeps leave blobs linked because several assets can share them.
At teardown, unlink them only in the incarnation's repository. Queue
blob and manifest digests before deleting the final record. Artifact
Registry frees storage on version deletion. The local registry needs
[offline collection](../crates/sandcastle-local/src/registry.rs) when
`cloud.local.registry_container` is configured.

1. [Snapshot the queue](../crates/sandcastle-core/src/reclaim.rs) by
   incarnation and digest. Keep unreadable links pending. If no stored
   data is unlinked across **all** repositories, skip the stop.
2. Claim the registry in the Store and increment the counter. Take the
   same Docker gate as [stand startup](../scripts/stack-lib/registry.sh).
3. Stop the registry. [Recheck links](../crates/sandcastle-local/src/collector.sh)
   and free only eligible data in the batch. Record what was freed before
   restarting, since a new push can restore those bytes.
4. Restart and probe the registry before releasing the gate. Clear the
   hold and retire only this batch's resolved entries. A later pass
   [resumes an interrupted collection](../crates/sandcastle-server/tests/it/reclaim/hold.rs),
   waiting for any surviving collector to finish.

Execution requests wait while the registry is held. If a call fails and
the hold appeared or the counter advanced, repeat the whole call, even a
push. A collection interruption and the wait consume none of the read's
[retry budget](staging.md#retrying-external-reads).

## Registry ownership

Resolve a claimed image through the recorded executor. Resolve a held
image or interrupted removal by the repository in its immutable ID.
Cache listings only within that repository. Preserve marks when a
connection is unavailable. The local orphan scan covers late Buildx
loads only. Docker copies of registry images are removed by their pinned
reference. Cloud Build and Actions label each image with the attempt so
independently owned versions cannot coalesce. GHCR version deletion
requires the sole tag to be the attempt's. A failed workflow can leave
such a version, which must be removed without indexing it.
