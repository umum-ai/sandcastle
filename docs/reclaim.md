# The registry's stored bytes

What an incarnation pushed to the registry, and how a reconciler pass frees
the stored bytes no repository links any more.

## What an incarnation pushed

A manifest delete leaves its blobs. An incarnation's registry repository is
Sandcastle's own: what is in it, Sandcastle pushed. Before the first upload of
a push, the digests of the blobs it will upload are added to a record of the
incarnation in the Store, which keeps every blob digest the incarnation ever
pushed (through live sweeps and interrupted pushes) until the incarnation is
removed. The sweeper of a live incarnation deletes only a manifest: its other
artifacts may share a blob (every asset has the same empty config). Removing
an incarnation deletes, after its manifests, every blob of that record by
digest in its repository (an answer that the blob is unknown counts as done),
so the registry answers not found for each there; a manifest put the
registry already validated still lands after that: while a dead push's
claim found nothing at its tag, the record stays with it, naming the
reclamation's counter read at the unlinking, its digests owed at once, and
both go once a run raised the counter and cleared its hold
([removal](removal.md#removal-with-the-staging));
another incarnation's
artifact with the same blob keeps it in its own repository. A push also
records, before its first upload, the digest of the manifest it will put (kept
apart from the blobs, which removal unlinks through the blob API). A build
that publishes its asset bundle itself (Cloud Build on Google Cloud,
[builds](builds.md#asset-bundles)) uploads nothing Sandcastle sees: the
digest it published is added to the record as a manifest once the build
succeeded. The record goes last; before it goes, its digests (blobs and
manifests) are added to the instance's *owed* reclamation in the Store.

## Reclaiming

Reclaiming the stored bytes is a step of every reconciler pass (`serve`'s and
`sandcastle reconcile`'s), after the sweep and the removals. The rule of the
whole step: a digest's stored data is freed only when no repository links it
(no `link` file names it in any repository's `_layers` or `_manifests`); a
manifest's own data is freed by the same rule, and no manifest, tag or link is
ever deleted by it. A digest whose links could not be read is *unresolved*: it
stays owed, the failure is named, and a later pass tries again; it is never
taken as needed or as free. The `Registry` port has two calls: one tells,
without interrupting the registry, which of the given digests are *eligible*
(data stored, no link) with their sizes; the other frees them and reports what
it freed. On Artifact Registry deleting a version frees its bytes, so there
nothing is eligible and the step frees nothing more: the remover deleted a
destroyed incarnation's asset versions and owed their digests, and the next
pass retires that batch without asking Artifact Registry anything.

## The run and its hold

A fresh run claims the owed digests present at its start as its batch;
finishing retires only that batch, so a digest owed again since (even the same
one) stays owed. With nothing eligible a fresh run retires the batch and ends
without touching the registry's container and without a start line. Otherwise
one run of an instance holds the registry: a Store record written
conditionally names its holder, its batch and a counter each run raises before
it stops the registry. A dead holder (the `Executor` tells) is taken over by
the first pass that sees it dead; an *unfinished* run (a holder's failure, a
takeover) is always resumed through its end (collection repeated, the registry
started and answering, what was freed reported, the batch retired), never
ended by the fresh run's early exit, and what the run freed (digests and
bytes) stays recoverable by the taker. A counter higher than one a removal recorded,
with no hold, tells it that a run stopped the registry since and started it
again.

## Collection on the local adapter

On the local adapter `registry:3.0.0` frees bytes only offline and its
`garbage-collect` collects every blob no manifest references, registry-wide,
so the adapter does not use it. The eligibility check reads the registry's
volume while the registry runs, with the collector's script in a mode that
deletes nothing (one owner of what counts as a link). Collection, in this
order: the instance's registry gate is taken (an atomic docker-held object
labelled with the instance, e.g. a container name; it is the exclusion and
lasts until the registry answers again), the registry container is stopped,
the collector (a container made from the registry container's own image and
volumes, its entrypoint replaced, its script passed as an argument) checks
each digest again and deletes the data of those still unlinked, the registry
is started and probed, the gate is released, then the hold is cleared.
Restarting also empties the registry's in-memory blob descriptor cache, so a
later push of the same content uploads it again. The exclusion outlives a
killed caller: a taker lets a running collector end before going on. Each line
is written when its event happens, on the pass's channel: the start (before
the registry is stopped), the blobs and bytes freed, the end; a failure is
named.

## Registry calls during a collection

An execution does not dispatch a registry call (push, find by tag, presence
check, pull) while a hold exists: it waits on the clock until the hold is
cleared. A call dispatched with no hold that fails while a hold exists, or
after the counter changed since its dispatch, waits likewise and is repeated
whole. Each call keeps the deadline it already has (the 20 s of one attempt of
the presence check, and the 3 minutes of its repeats); the wait counts in
none. A presence check cut so is no fault and its time is not used up, while
what was used before the wait stays used; a reclamation that began and ended
within a pause between two attempts is not seen, and that pause counts. Such a
failure never fails a step or a staging; a call failing with no reclamation
behind it fails its step ([asset bundles](builds.md#asset-bundles)), the
presence check once its repeats are used up ([the registry's
check](builds.md#the-registrys-check)). `stack-up`, on every path, decides to
start a stopped registry and starts it only while holding the same gate, so a
start never overlaps a collection; a registry stopped by hand is started all
the same, and a gate a killed `stack-up` left does not block reclamation for
ever.
