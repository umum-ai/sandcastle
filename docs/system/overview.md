# Overview

Sandcastle builds throwaway staging environments from chosen refs of several
GitHub repositories: it resolves each ref to a commit SHA, builds the images,
applies the adopter's OpenTofu stack, probes the URLs the stack declares and
reports the result block over MCP (later REST, CLI and GitHub comments). What
the product must be is `docs/PRD.md`; what is built and what comes next is
`docs/roadmap.md`.

- One repository, one Cargo workspace, one binary `sandcastle` (`serve`,
  `converge`, later the CLI). The crates are those of PRD §7.1; a crate is
  added when a milestone first needs it.
- The core (`sandcastle-core`) depends only on the provider traits of PRD §8
  and on an injected clock; an adapter (`sandcastle-local` now, `sandcastle-gcp`
  later) implements them.
- `serve` admits commands and records them in the Store; one `converge`
  execution per staging does the work (build, apply, probe) and records the
  terminal status. The latest admitted command wins: a staging has at most
  one execution at a time (the holder of its lease in the journal, taken by
  the execution and released in its terminal write), which reads the journal
  between steps and converges the newest seq; older ones end superseded.
  Different stagings converge in parallel, at most `limits.stagings` live.
- Builds are keyed (PRD §9.3): an image's key hashes its build inputs (the
  context's contents, Dockerfile, target, templated args, output kind, builder
  version), never the commit SHA. Only a `builds/<key>` entry an execution
  wrote after a successful build is a hit; a miss is claimed create-if-absent
  and built once, others needing the key wait for it; a failed or abandoned
  claim does not block the key, a live one is never taken over. The stack
  runs each image by its digest, never by a reusable tag.
- A service whose build has `output: assets` (and a `target`) is built into an
  asset bundle (PRD §9.3): the stage's files exported with `--output
  type=local` and pushed as an OCI artifact to the instance's `Registry`
  (PRD §8; on the local adapter a registry container of the stand, spoken to
  with `oci-client` over plain HTTP at `cloud.local.registry`, by every
  execution whoever launched it), in the instance's repository
  (`sandcastle/<instance>-i/assets`), addressed by its digest. It goes
  through the same index, claims, waiters, attempt tag and recovery as an
  image (the push is tagged with the attempt, and a claim taken from a dead
  execution finds its artifact by that tag in the registry, as a failed push
  does at once: its answer may be lost after the registry committed it, and
  with the registry not answering the claim stays for its next taker); the
  output kind
  is part of the key. The events show the asset as a miss or a hit
  (`asset`), its push (`asset_pushed`) and each pull (`asset_pulled`), each
  naming the full reference `<registry>/<repository>@<digest>`; the result
  block shows it under `builds` as an image, with that `reference`. Before an
  apply, a destroy or the replay of a dead apply, each asset is pulled by
  digest into a local directory, which the stack gets as `assets{svc}`; the
  bundle records the digest, never the path, so destroy and replay pull again
  and fetch nothing from GitHub. A failed push or pull fails its step naming
  the digest and the registry.
- Every apply first writes its bundle to the Store as `bundles/<digest>`
  (PRD §9.4): the stack's files exactly as applied, the inputs (name, refs,
  images by digest or ID, assets), the IaC environment of the apply and the
  IaC binary's name and version;
  identical content is one digest, stored once. The journal references its
  bundles by digest (the pending one, the last good one, earlier ones whose
  state still holds resources). Destroy, expiry and the replay of a dead
  apply run from the stored bundle with the IaC binary and version it names
  and fetch nothing from GitHub (a replay of the seq whose apply died applies
  that seq's pending bundle without building again); a binary or version not
  available locally fails, naming the version.
- The sweeper is the last part of every reconciler pass (`serve`'s loop and
  `sandcastle reconcile` alike). It removes an artifact once it has been
  unreferenced for more than twice `limits.ttl`: an image (by ID) with the
  tags Sandcastle issued for it, the `builds/<key>` entries naming that ID,
  a `bundles/<digest>`, an asset artifact (by digest, deleted from this
  instance's registry repository) with the `builds/<key>` entries naming
  that digest. Only a staging that is not
  destroyed references anything: the bundles its journal lists (pending, last good, earlier ones
  whose state still holds resources), the images and assets those bundles
  name, and every artifact it holds. Every path that gives an artifact to a journal (a
  hit on an entry, a waiter on a claim, the index after a build of its own, a
  bundle written or found already stored) first takes a hold on the
  artifact's sweep record in the Store, naming its staging and seq (and, after
  a build, the tag it issued), and only then writes the journal; a hold counts
  until its staging is destroyed (the journal keeps the seq of its last
  destroy through the creates after it, so a recreated name does not revive
  older holds). A destroyed staging references nothing; a
  failed one that is not destroyed still does (its TTL destroys it). The
  sweep record is per image ID, per bundle digest and per asset digest (keys encoded to what
  every Store accepts) and keeps the holds, the last holder and the time the
  artifact was first seen unreferenced, so a restart of `serve` keeps it and
  `serve` and `sandcastle reconcile` agree on it; a hold clears that time.
  Only an image labelled with this instance that carries tags its record
  names as issued is a candidate, and only those tags are removed. A removal
  first marks the record removing, conditional on the generation it checked
  references against; the mark records what it saw (those tags, the entries
  and the bundle at the generations it read), and it and every pass that
  takes it up remove only that: the tags by tag (never by ID or with force),
  each only while docker shows it on that ID and the mark still lists it,
  and the keys at the recorded generations (every
  Store deletes conditional on a generation, and a key's generations go on
  past a delete, so a generation read before never matches again). A hold
  taken first makes the removal lose and the artifact stays. A reuse is
  bound to the entry or bundle at the generation it read: with no record
  left, with that very generation in a mark, or with the entry or bundle
  no longer at that generation when its hold lands (a removal ended, and
  the record is one made anew since), it takes the artifact as
  absent and builds or writes it anew (a hit writes nothing and claims its
  key over the entry, so the removal's delete loses). What is made anew is
  held as made: its tag is taken off the mark's, its writes get generations
  the mark does not name, so it outlives that removal; the removal then
  ends by dropping the mark and keeping the record with the new holds,
  instead of deleting it. An image that still carries another tag stays and
  is no longer a candidate; one the tool refuses to untag stays marked, and
  a later pass takes the removal up. A mark is named by the record
  generation it was written at, and a pass untags and ends only the
  removal it marked or took up, never a later one of the same record.
  An asset is removed differently, because a registry deletes a manifest by
  digest, unconditionally and with all its tags, and a rebuild of the same
  contents pushes the same digest. Only a digest with an asset sweep record
  is a candidate, and only in this instance's repository; nothing in the
  registry is listed or deleted otherwise. Assets are swept after bundles
  in a pass, and an asset that a `bundles/<digest>` still in the Store
  names is not marked (a pass that cannot read every stored bundle marks no
  asset). Its removal runs in this order, each step resumable: the mark
  (the digest, the entries naming it at the generations read, the last
  holder); the delete of those entries at those generations; then,
  while no hold landed since the mark (the mark clears the holds, so the
  record still holds none; the write is conditional on the generation that
  showed it), the record is set *deleting*, naming its remover (the
  `serve` or `sandcastle reconcile` process, so a later pass can tell it is
  dead, as the reconciler tells a dead execution) and when — the point of no
  return; the registry delete by digest, each request of it first
  recording on the record when it was sent (an answer that the manifest is
  absent counts as done; one that fails leaves the record *deleting* for a
  later pass, and so does one that gives no answer within 20s on the
  clock, which the record keeps as unanswered: it may still land, so no
  delete finishes the removal until one interval past it); the delete of the record, conditional
  on its generation, by which the pass that wins writes the removal's one
  line (a crash between that delete and the line loses the line, not the
  safety). A
  hold that lands before *deleting* makes the removal lose: the mark is
  dropped and the artifact stays (an entry already deleted only makes the
  next build of its key a miss). A hit on an entry generation the mark
  names takes the asset as absent, as for images: it claims its key over
  the entry and builds. A *deleting* record is finished only by its
  remover, or by a later pass that takes it up with a write conditional on
  its generation naming itself as remover, and only once the remover is
  confirmed dead (a probe that cannot tell counts as alive) and the record
  has been *deleting* for more than one `limits.expiry_interval` since the
  remover set it or sent its last request (so a request the dead remover
  already sent has long been answered: this assumes the registry ends a
  request within one interval); never by
  a holder. No hold lands on a *deleting* record: a holder that meets one
  waits, polling on the clock as a waiter on a live claim does, until the
  record is gone. A build pushes before it takes its hold, so a build that
  waited out a removal holds a record made anew. Every hold of an asset is
  followed by a check that the digest is in the registry (the `Registry`'s
  presence check by digest, in this instance's repository), before the
  holder writes its `builds/<key>` entry or its journal: a build that finds
  it absent pushes its export again (and checks again), a hit, a waiter or a recovered attempt (none has an export) takes
  it as a miss and builds, and a replay (which holds the record its pending
  bundle pins, bound to no entry) fails its step naming the digest. A
  check the registry does not answer within 20s on the clock fails the
  step naming the full reference; it is never taken as absent. With
  the hold landed, no removal can reach *deleting* on that record, so what
  the check saw stays. The line names the full reference
  `<registry>/<repository>@<digest>` and the last holder (`swept asset
  <reference>; last held by <staging> seq <seq>`); the entries deleted with
  it get no line of their own, unlike an image's.
  Overlapping passes remove each thing
  once: each takes up a marked removal, a delete another pass won is done,
  and a line comes only from the delete that won (the image's line from the
  pass that ended the mark).
  Each removal is one line, naming what and the last holder (staging and
  seq): `sandcastle reconcile` prints it (and counts it as something done),
  `serve` logs it, and nothing else of its passes. Not swept: the
  build cache, containers (destroy removes them), images Sandcastle has no
  record of issuing (those of failed or abandoned builds), other instances'
  images, registry content Sandcastle has no asset record of, the
  registry's blob storage (its own garbage collection), events and logs.
- The reconciler is a pass of `serve`'s background loop (every
  `limits.expiry_interval`) and of `sandcastle reconcile` (one pass on
  demand, same config): it resumes receipts, queues expiry and starts a new
  execution for a staging whose desired seq is not reached and whose lease
  holder is dead (the `Executor` tells, also for an execution an earlier
  `serve` launched). A start is counted when it is launched; when the third
  start of one seq dies, the seq ends `failed`. Each start's
  `execution_started` event names who launched it (`serve`, `sandcastle
  reconcile`, the request that admitted its seq); `sandcastle reconcile`
  prints one line per thing its pass did, or that there was nothing to do.
- The local instance is started by `scripts/stack-up.sh` and stopped by
  `scripts/stack-down.sh` (the `stack-up` / `stack-down` scripts of `t3.json`):
  `serve` on the local adapter, a fake GitHub serving a demo project, all of it
  keyed by `EPIC_ID`. The `stack-up` entry of `t3.json` starts it with
  `limits.ttl` 2m, `limits.expiry_interval` 30s and `limits.stagings` 3
  (`SANDCASTLE_TTL`, `SANDCASTLE_EXPIRY_INTERVAL`, `SANDCASTLE_STAGINGS`); the
  script's own defaults are 72h, 5m and 6.
  `stack-up` also starts the stand's registry container for its `EPIC_ID`
  and prints its address; `stack-down` removes it. When the stand exists and
  only `serve` died, `stack-up` starts `serve` again on the same address with
  the same config and token, keeping the data, the registry's content, the
  running stagings and the earlier lines of `serve`'s log.
- The `ci` script of `t3.json` runs fmt, clippy with warnings denied and the
  tests, within the budget of time; the GitHub workflow runs the same.
