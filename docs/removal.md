# Removal: the sweeper and removal with the staging

How Sandcastle removes what a staging's builds and applies made: the sweeper,
for what a live incarnation no longer references, and the removal of
everything of an incarnation once it is destroyed. The registry's stored bytes
are [reclaimed](reclaim.md) after both. What the stack's apply made (its
services, containers, and migration jobs, Cloud Run jobs on `gcp`) is the
IaC destroy's to remove, its verification's to find if left: no pass sweeps
them.

## The sweeper

The sweeper is the last part of every reconciler pass (`serve`'s loop and
`sandcastle reconcile` alike). It removes what a live incarnation made and no
longer references (an update moved past it) once it has been unreferenced for
more than twice `limits.ttl`; a destroyed incarnation's artifacts it removes
at once ([removal with the staging](#removal-with-the-staging)). Every sweep
record, hold, mark and removal is of one incarnation; only a holder of that
incarnation meets it. It removes: an image (by ID) with the tags Sandcastle
issued for it, the `builds/<key>` entries naming that ID, a `bundles/` entry,
an asset artifact (its manifest by digest, deleted from its incarnation's
registry repository; its blobs stay linked there until the incarnation is
removed) with the `builds/<key>` entries naming that digest.

## References and holds

Only a staging that is not destroyed references anything: the bundles its
journal lists (pending, last good, earlier ones whose state still holds
resources), the images and assets those bundles name, and every artifact it
holds. Every path that gives an artifact to a journal (a hit on an entry, a
waiter on a claim, the index after a build of its own, a bundle written or
found already stored) first takes a hold on the artifact's sweep record in the
Store, naming its staging and seq (and, after a build, the tag it issued), and
only then writes the journal; a hold counts until a later seq of its
incarnation has ended `ready` (what that seq needs it holds itself, and the
bundles its journal lists stay referenced) or until its incarnation is
destroyed (the journal keeps the seq of the create that began its incarnation
and the newest seq of it that ended `ready`; a name created again is a new
incarnation, so it never revives older holds). A destroyed staging references
nothing; a failed one that is not destroyed still does (its TTL destroys it).
The sweep record is per incarnation and, in it, per image ID, per bundle
digest and per asset digest (keys encoded to what every Store accepts) and
keeps the holds, the last holder and the time the artifact was first seen
unreferenced, so a restart of `serve` keeps it and `serve` and `sandcastle
reconcile` agree on it; a hold clears that time.

## Removing an image

Only an image labelled with this instance that carries tags its record names
as issued is a candidate, and only those tags are removed. A removal first
marks the record removing, conditional on the generation it checked references
against; the mark records what it saw (those tags, the entries and the bundle
at the generations it read), and it and every pass that takes it up remove
only that: the tags by tag (never by ID or with force), each only while docker
shows it on that ID and the mark still lists it, then the image itself by
ID, never forced (`Images::delete`: the local store deleted it with its last
tag; Artifact Registry keeps a version until it is deleted, and keeps one
another tag still carries), and the keys at the recorded
generations (every Store deletes conditional on a generation, and a key's
generations go on past a delete, so a generation read before never matches
again). A hold taken first makes the removal lose and the artifact stays. A
reuse is bound to the entry or bundle at the generation it read: with no
record left, with that very generation in a mark, or with the entry or bundle
no longer at that generation when its hold lands (a removal ended, and the
record is one made anew since), it takes the artifact as absent and builds or
writes it anew (a hit writes nothing and claims its key over the entry, so the
removal's delete loses). What is made anew is held as made: its tag is taken
off the mark's, its writes get generations the mark does not name, so it
outlives that removal; the removal then ends by dropping the mark and keeping
the record with the new holds, instead of deleting it. An image that still
carries another tag stays and is no longer a candidate; one the tool refuses
to untag or delete stays marked, and a later pass takes the removal up: a
crash after the last untag (the fault point `after-untag`) leaves the
record marked, and the next pass finds no tag left and deletes the image. A mark is named
by the record generation it was written at, and a pass untags and ends only
the removal it marked or took up, never a later one of the same record.

## Removing an asset

An asset is removed differently, because a registry deletes a manifest by
digest, unconditionally and with all its tags, and a rebuild of the same
contents pushes the same digest. Only a digest with an asset sweep record is a
candidate, and only in its incarnation's repository; nothing in the registry
is listed or deleted otherwise. Assets are swept after bundles in a pass, and
an asset that a `bundles/` entry still in the Store names is not marked (a
pass that cannot read every stored bundle marks no asset). Its removal runs in
this order, each step resumable: the mark (the digest, the entries naming it
at the generations read, the last holder); the delete of those entries at
those generations; then, while no hold landed since the mark (the mark clears
the holds, so the record still holds none; the write is conditional on the
generation that showed it), the record is set *deleting*, naming its remover
(the `serve` or `sandcastle reconcile` process, so a later pass can tell it is
dead, as the reconciler tells a dead execution) and when — the point of no
return; the registry delete by digest, each request of it first recording on
the record when it was sent (an answer that the manifest is absent counts as
done; one that fails leaves the record *deleting* for a later pass, and so
does one that gives no answer within 20s on the clock, which the record keeps
as unanswered: it may still land, so no delete finishes the removal until one
interval past it); the delete of the record, conditional on its generation, by
which the pass that wins writes the removal's one line (a crash between that
delete and the line loses the line, not the safety). A hold that lands before *deleting*
makes the removal lose: the mark is dropped and the artifact stays (an entry
already deleted only makes the next build of its key a miss). A hit on an
entry generation the mark names takes the asset as absent, as for images: it
claims its key over the entry and builds. A *deleting* record is finished only
by its remover, or by a later pass that takes it up with a write conditional
on its generation naming itself as remover, and only once the remover is
confirmed dead (a probe that cannot tell counts as alive) and the record has
been *deleting* for more than one `limits.expiry_interval` since the remover
set it or sent its last request (so a request the dead remover already sent
has long been answered: this assumes the registry ends a request within one
interval); never by a holder. No hold lands on a *deleting* record: a holder
that meets one waits, polling on the clock as a waiter on a live claim does,
until the record is gone. A build pushes before it takes its hold, so a build
that waited out a removal holds a record made anew. Every hold of an asset is
followed by a check that the digest is in the registry (the `Registry`'s
presence check by digest, in its incarnation's repository), before the holder
writes its `builds/<key>` entry or its journal: a build that finds it absent
pushes its export again (and checks again), a hit, a waiter or a recovered
attempt (none has an export) takes it as a miss and builds, and a replay
(which holds the record its pending bundle pins, bound to no entry) fails its
step naming the digest. A check the registry does not answer within 20s on the
clock fails the step naming the full reference; it is never taken as absent.
With the hold landed, no removal can reach *deleting* on that record, so what
the check saw stays. The line names the full reference
`<registry>/<repository>@<digest>` and the last holder (`swept asset
<reference>; last held by <staging> seq <seq>`); the entries deleted with it
get no line of their own, unlike an image's.

## Overlapping passes and the lines

Overlapping passes remove each thing once: each takes up a marked removal, a
delete another pass won is done, and a line comes only from the delete that
won (the image's line from the pass that ended the mark). Each removal is one
line, naming what and the last holder (staging and seq): `sandcastle
reconcile` prints it (and counts it as something done), `serve` logs it, and
nothing else of its passes. Not swept: the build cache, containers (destroy
removes them), images Sandcastle has no record of issuing, other instances'
images, registry content Sandcastle did not push (including blobs no artifact
of it uses), events and logs.

## Removal with the staging

When a seq ends `destroyed` (a destroy command or TTL expiry), everything of
that incarnation's build is removed: the image tags issued for its builds
(indexed or not: a claim's attempt tag too, kept on its entry until the
attempt's outcome and removal are settled, since a push or build can land
before its hold: an attempt the `Builder` reports running keeps its entry
until a later pass sees it end and removes its tag, and so does a claim whose
execution lives, since a local build runs until its execution ends and the
local builder cannot tell a running attempt from an absent one; a dead local
execution's claim whose attempt made nothing yet does not end what its tool
handed on before it died (the image to the daemon's `docker load`, an
asset's manifest put to the registry), which can land at any time: an asset
claim's is asked for its tag by every pass, a tag found removed as the
claim's; while it finds none it stays, with the incarnation's blob record,
until the registry was stopped after its execution was seen dead: the
registry checks a manifest's blobs before it writes the manifest and its
tag, so a put it accepted lands whatever is unlinked after, and only a
stopped registry holds no request. The pass that first finds such a claim
unlinks the incarnation's blobs, owes their digests to the reclamation
(their bytes, once no repository links them, make a collection due) and
writes the reclamation's counter on the blob record; a later pass that reads
a higher counter and no hold ([reclaim](reclaim.md#the-run-and-its-hold))
unlinks the blobs again and asks the tag once more: a tag found then is
removed as the claim's, an absent one is final, and is deleted by name
before the claim goes (the registry writes a tag's index link before its
current link, which alone resolves it; a stop between the two leaves the
index link, which a delete by digest does not find and which links the
manifest, so its bytes would never be collected); the claim goes before
the blob record; before that record goes, every manifest it names is deleted
by digest (an absent one answers 404), since the registry writes a
manifest's revision and its repository link before its tag, and a stop
between the two leaves the manifest linked untagged, where the claim found
nothing: owed with the blobs, its bytes make the next collection due. A registry stopped by hand raises no counter, bytes another
repository links make no collection due, and with no
`cloud.local.registry_container` nothing is reclaimed: such a claim and its
blob record stay, one tag lookup a pass, until its put lands or a collection
of the instance ends; an image claim's goes at
once, and on the local adapter every removing pass, after the incarnations,
lists the instance's images and removes each tag of the builder
(`Builder::tag`) that no `builds/` entry's attempt and no image record of any
incarnation names (the images listed first, then the entries, then the
records: a build claims its key before it loads its image, and its image
record names the tag before its entry is `Built`), one line naming the tag
and no incarnation (a tag names none); a failed
attempt's tag too, as a claim's, since a local build can fail after it
loaded and tagged its image, its ID not written once a destroy removed the
run's directory), its asset artifacts (manifest, tags and blobs in its
repository), its `builds/` entries in every state, its sweep records and its
`bundles/`, without the sweeper's wait. It runs in the reconciler passes (the
first one after the destroy at the latest), with the same marks, conditional
deletes and take-over of a dead remover as the sweeper, so a crash at any
point is finished by a later pass (once the take-over is due) and overlapping
passes remove each thing once. What remains to remove is found in the Store by
the incarnation, never in its journal (a destroy clears the journal's
bundles): a record is deleted only after what it names is gone. A pass lists
the incarnations in the Store before it reads the journals, so one created
meanwhile is never taken for destroyed. A claim's entry is first rewritten to
name what its attempt made (its tag with its image's ID, or its asset's
digest), so every pass that takes it up removes the same thing: the tag, then
the image by that ID (as above, `after-untag` between them), then the
entry. Each thing has one owner, decided by
that rewrite: a tag an image record issued is that record's to remove and
name, as is one already gone; any other tag the claim names, and the pass that
wins the claim's delete names it in the claim's line. An asset's digest goes
to its sweep record, the one removal of a manifest: a record already there
removes it, else one is made *deleting* by the pass and unchecked; whichever
pass removes it asks the registry first (again after a failed ask) and drops
it without a line when the manifest is already gone, so the asset is named
once even when a claim pushed the same digest an indexed build did. A build
whose output cannot be recorded keeps its claim, so its tag is settled by a
takeover or by the removal. A seq that does not end `destroyed` (a destroy
that names remnants, a failed staging) removes nothing; its bundles are needed
again. Events and logs stay. Each removal is one line naming what was removed
and the incarnation (name and seq), on the same channel as the sweeper's
(an orphan tag's line names the tag alone).

## Passes that only judge, and the remover

Where the reconciler's identity may not remove (gcp: only the deployer's
deletes images), a pass is given a remover and removes nothing, bundles
included: it judges every record as a removing pass does (recording when it
was first found unreferenced) and says whether a removal is owed: anything
left of a destroyed incarnation, or a record of a live one that is due or
marked. Owed, it launches the remover, an execution that runs one removing
pass, unless one runs. The Store record `remover` names the launcher and
the launch key of the last one; the `Executor` finds its execution by the
key. Its execution alive, or none found while its launcher lives, launches
none; else the record is replaced, conditional on the generation read (a
pass that loses launches none), and the remover launched, the pass's line
`removal is owed: launched the remover as execution <id>`. A launch that
fails leaves the record to the next pass, its launcher being dead by then.
Two removers at once still remove each thing once (the marks and the
conditional deletes); the record only saves executions. Locally no pass has
a remover: every pass removes. On gcp the remover removes asset bundles as
it removes images ([gcp](gcp.md#asset-bundles)): a version of the
incarnation's package, deleted with its tags, frees its blobs (a blob
delete is done at once there), and a destroyed incarnation's digests are
owed as on the local adapter; the next pass retires that batch, nothing
being eligible on Artifact Registry ([reclaim](reclaim.md#reclaiming)).

On the stand: [demo/validate.md](../demo/validate.md#removal-with-the-staging),
[the sweeper](../demo/validate.md#the-sweeper).
