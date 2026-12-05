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
  unreferenced for more than twice `limits.ttl`: an image labelled with this
  instance that still carries a tag Sandcastle gave it, its `builds/<key>`
  entry (an entry goes with its image), a `bundles/<digest>`. Only the
  journal of a staging that is not destroyed references anything: the bundles
  it lists (pending, last good, earlier ones whose state still holds
  resources), the images those bundles name, and the images its builds record
  (those of a seq still converging included). A destroyed staging references
  nothing; a failed one that is not destroyed still does (its TTL destroys
  it). What the sweeper knows of an artifact (who referenced it last, the
  time it was first seen unreferenced) is kept in the Store, so a restart of
  `serve` keeps it and `serve` and `sandcastle reconcile` agree on it; a
  reuse or a pass that finds it referenced again clears that time, and the
  grace starts over at the next unreferenced observation. Removing an image
  removes only the Sandcastle tags the pass saw when it decided: an image
  that still carries another tag keeps it and stays, and is no longer a
  candidate; one the tool refuses to remove (a container uses it) stays until
  a later pass. Removal is safe against reuse: a reuse (a hit on an entry, a
  waiter on a claim, an apply whose bundle is already stored) and a removal
  compete on one record of the Store, so either the reuse wins and the
  artifact stays, or the removal wins and the reuse finds the artifact gone
  and builds or writes it again; overlapping passes remove each thing once
  and take what the other removed as removed. Each removal is one line of
  the pass, naming what and the staging and seq that last referenced it
  when a pass saw it referenced: `sandcastle reconcile` prints it, `serve`
  logs it. Not swept: the build cache, containers (destroy removes them),
  other instances' images, claims of failed or abandoned builds, events and
  logs.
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
  When the stand exists and only `serve` died, `stack-up` starts `serve`
  again on the same address with the same config and token, keeping the data
  and the running stagings.
- The `ci` script of `t3.json` runs fmt, clippy with warnings denied and the
  tests, within the budget of time; the GitHub workflow runs the same.
