# Overview

Sandcastle creates, reports and destroys throwaway stagings composed of chosen
refs of several repositories: it resolves refs to commits, builds images,
applies the adopter's OpenTofu stack, probes it and reports a result block
(PRD §6.6). The full product is [../PRD.md](../PRD.md); this page is the shape
every part relies on.

## One repository, one workspace

All of it is one Cargo workspace (PRD §7.1): `sandcastle-core` (model, converge,
the provider traits of §8), `sandcastle-github` (everything GitHub),
`sandcastle-iac` (running tofu), `sandcastle-local` (the local adapter),
`sandcastle-server` (REST and MCP on axum, rmcp mounted at `/mcp`),
`sandcastle-gcp` (later) and the binary `sandcastle`.

## Invariants

- `sandcastle serve` keeps no staging state in memory: a command writes its
  receipt first, resolves every ref to a commit SHA (admission), then writes
  the pinned desired state to the journal in the Store and starts a
  `sandcastle converge` execution through the Executor; `get` and `wait` read
  the Store. Killing `serve` loses nothing.
- One execution per staging: an execution holds the staging's lease, re-reads
  the journal between steps and restarts from the top on a newer command; the
  latest command wins (PRD §7.3). Executions of different stagings run in
  parallel.
- A lease names its execution, and the Executor says whether that execution is
  still alive. A lease whose holder is dead is free, for admission and for the
  reconciler alike; a live holder is never taken over or doubled. A start is
  reserved in the journal (by a conditional write) before its process is
  spawned, so two starters never both win.
- The reconciler (PRD §7.5) is what makes a crash recover with nobody acting:
  one pass resumes receipts stuck in `received` and starts an execution for
  every journal that still needs work and has no live lease holder, from the
  refs pinned at admission (never re-resolved), at most three starts per seq
  (`observed.starts`), then `failed` saying it crashed repeatedly; a new
  command starts its seq's count again. It runs on a tick inside `serve`
  (5 minutes by default, seconds on the local stand), at `serve` start, and on
  demand as `sandcastle reconcile`. Concurrent passes never start two
  executions for one staging.
- A receipt is decided once: whoever resumes it (the request itself, its retry
  or the reconciler) follows the one decision recorded for it, so a replay
  never admits what was refused or refuses what was admitted.
- Sandcastle never touches OpenTofu's state lock (until milestone 12): a whole
  process group killed takes its `tofu` with it, and the local backend's lock
  dies with that process.
- Builds (PRD §9.3, from milestone 5): an image is keyed by the content it is
  built from (the context's git tree, Dockerfile, target, build arguments,
  output kind, builder version), never by the commit. `builds/<key>` names either a claim
  (the claimant's execution and attempt, written create-if-absent) or a hit
  (the image, written only after the build succeeded), or a failure (a failed
  build replaces its claim with it by a conditional write; the key is never
  deleted, so its generation never repeats, and a failure is claimed again
  like a miss). A claim is taken over,
  by a conditional write, only when the Executor says its execution is dead;
  whoever needs a claimed key waits for it and never builds it twice. The
  local adapter's image digest is the Docker image id (`sha256:…`), the
  builder version the output of `buildx version`.
- Assets (PRD §9.3, from milestone 8): a service whose config says
  `build.output: assets` (default `image`) is built by exporting its Dockerfile
  stage as local files and pushing them as one OCI artifact into the `Registry`;
  its hit records the artifact's digest, written only after the push ended, and
  a hit is the only proof an artifact exists (a registry tag is never trusted).
  Before apply converge pulls each asset artifact by digest into a directory of
  the staging's work directory and passes that path as `assets{svc}`; the
  bundle records the asset digests (not the paths), and destroy pulls them
  again by digest into its fresh directory. A digest missing from the registry
  is built again by an up and ends a destroy `needs_attention` (below). Readers keep accepting index entries and bundles
  written before milestone 8 (no output kind, no asset digests). The local
  `Registry` is an OCI registry container of the stand; artifacts are not
  deleted after destroy (the sweeper comes later).
- Bundles (PRD §9.4, from milestone 5): before apply, converge records in the
  Store exactly what destroy and re-apply need (stack and service module files
  as applied, tfvars, IaC binary and version); the journal's `bundles` names
  the last good and the pending one. A command never drops those names;
  pending becomes last good when its apply succeeds, and a failed pending
  stays a destroy source until a later apply succeeds. A service module is
  taken from the service's repository at its pinned SHA (config
  `services.<svc>.module`) and laid out at `svc/<svc>` beside the stack, as
  PRD §9.1 references it. Destroy unpacks the pending bundle, else the last
  good one, into a fresh directory and runs it against the staging's state; it never reads
  the current branches or a working directory, except for a journal written
  before bundles existed. It runs the IaC binary and version the bundle names
  (obtained as below when it is not the instance's own), never another one.
- IaC versions (PRD §9.2, milestone 7): an apply runs the `iac` of the
  configuration as read for the up command being applied (only `tofu`), a
  destroy the version its bundle recorded, never the one configured now; a
  destroy does not depend on the configured `iac` being valid. The instance is
  given one `tofu` binary (`SANDCASTLE_TOFU`); no `iac`, or that binary's own
  version, runs it with no download. Any other version is downloaded from the
  instance's release source (the official OpenTofu releases unless the instance
  names another, e.g. a mirror or a test's local server; one value per instance,
  kept by the instance so every process of it uses the same), its archive
  verified against that release's published SHA-256 checksums before anything
  of it is unpacked or run, and cached, published only once verified, with the
  SHA-256 of the extracted binary beside it. Nothing unverified runs: a cached
  binary is verified against that record before each use (also before asking
  it its version), and a failed download, a checksum mismatch or a corrupted
  cache fails the step with an error that names the version and the cause;
  no other version is run instead.
- Expiry (PRD §6.6, §7.5, milestone 6, part 1): every admitted create sets the
  journal's `expires_at` to its admission time plus `limits.ttl` read then (a
  later TTL change moves no live staging); the result block carries it
  (ISO 8601 UTC), `null` once destroyed. A journal written before milestone 6
  that is not destroyed gets its expiry once and keeps it: from the
  `issued_at` of the receipt of its last admitted create when the journal
  names one (milestones 2–5), else (a milestone-1 journal, or one whose
  receipts name no create) from the time this build first reads it. The
  reconciler queues one destroy per expiry as a durable command (receipt, new
  seq, the normal destroy path) whose receipt names sandcastle itself, not a
  user, as its actor, and carries the expiry it was queued for. It enters the
  journal only by the conditional write that also finds that same expiry
  still there, whoever resumes it (the pass that wrote it, a later pass,
  another `serve`); a receipt that never entered the journal and whose expiry
  is gone (a create came first) is rejected, its refusal naming the expiry
  that changed — the one exception to "a resumed stuck receipt is admitted as
  a command arriving now". One that already entered the journal keeps its seq
  and is settled as milestone 4 settles any receipt (superseded by a newer
  create). So a create admitted first is never destroyed by a stale expiry,
  and a create arriving after it wins as any newer command does, with a new
  expiry. A staging whose expiry passes while its create still converges is
  destroyed like any other (the create is superseded).
  Concurrent passes or `serve` processes never queue two destroys for one
  expiry attempt. From milestone 10, part 2, a failed expiry destroy (the reconciler's
  own, still the journal's desired command, the expiry still the journal's)
  is queued again by a later pass at a growing interval (its base in seconds
  from `SANDCASTLE_EXPIRY_RETRY`, read by `serve` and `sandcastle reconcile`
  alike, default 300: the first retry that long after the failed attempt
  ended (its `finished` event, or the `issued_at` of its receipt when its
  result has no events, as written before milestone 9), doubling with each
  failure, at most 6 hours; the stand passes a few seconds), each attempt
  its own receipt (written create-if-absent, its id outside the request id
  syntax, so two passes never queue one attempt twice), seq, events and logs,
  until one ends `destroyed`. A retry enters the journal only by the
  conditional write that finds the failed attempt it retries still the
  desired command and its expiry unchanged; otherwise it is rejected. So a
  command of a user (a create or a destroy) replaces it as any newer command
  does and ends the retries; an expiry destroy that ended
  `needs_attention` is not retried. Receipts of milestone 9
  (`expire+<name>+<ms>`) are still read, as the first attempt of their
  expiry: a staging left `failed` by an expiry destroy under an earlier
  build is retried by this one like any failed attempt. Each attempt's
  events and logs stay readable while the staging is not destroyed; the
  attempt that ends `destroyed` purges them as every destroy does.
- Migrations (PRD §7.3 step 6, milestone 9): the stack's output
  `sandcastle.migrate` names jobs, in order, that the stack itself creates
  inside the staging (labelled like every resource of it) and that apply does
  not run; a job's storage (its history) is a resource of the staging too,
  labelled and keyed by the instance in its name, and teardown verification
  looks for every kind of labelled resource the adapter creates (locally:
  containers and volumes), not only containers. The adapter acts only on a
  job that carries both labels of this staging and instance. After every successful apply of an up, also when nothing changed,
  converge runs each job in order and waits for it, then probes; a job that
  fails ends the run `failed` with `error.step = "migrate"` and the jobs after
  it do not run. A job is replay-safe by its own history, so running it again
  applies nothing twice. Converge reaches jobs through a provider trait of its
  own (`Jobs`, beside PRD §8's: start a named job of a staging, find it
  running, wait for its end, its exit and its log; GCP: Cloud Run job
  executions; local: the container the stack created). A job runs in the
  staging, not as a child of converge, so it outlives a killed execution: the
  next execution first waits for every job of the list it finds running,
  then runs the list again from the first (never two jobs of a staging at
  once). A job's log is that of the run converge started or waited for, not
  of earlier runs of the same job.
  `phases.migrate` is the time of the jobs, `null` when the stack declares
  none. Destroy runs no job.
- Probes (PRD §9.1, milestone 9): a probe with `contains` passes only when its
  status is one of `status` and the answer's body contains that string; the
  fixture stack passes `var.refs.<svc>`, so `ready` means every service
  answers with the commit it was built for. A probe without `contains` checks
  the status only, as before.
- Run events and logs (PRD §7.2, §6.1 `logs`, milestone 9): each seq of a
  staging keeps a bounded structured event log, `events/<name>/<seq>` in the
  Store, appended by the execution as it goes (a later start of the same seq
  appends to it; the reconciler appends the failure it records itself, as
  after three dead starts), so a restart of `serve` or of the converge loses nothing
  written. The full output of a tool that failed (a build, `tofu`, a
  migration job, a probe's attempts) is kept whole in the Store under the
  staging and seq (only the events are bounded), never only in a data directory: `serve` reads both from the
  Store and has no data directory of its own in the cloud. A build log shared
  between stagings by its build key is copied there, so every log belongs to
  one staging. A failure's `links` point at those logs on `serve`, over HTTP
  under the same bearer token as `/mcp`; the record keeps them independent of
  `serve`'s address, an answer renders them absolute. They are kept until a
  destroy ends `destroyed` (a destroy superseded by a newer command removes
  none). The conditional write of `destroyed` also records in the journal
  the last seq of that life: from then on every seq up to it has no logs
  (refused, its links not found), whatever is still stored, also after a
  later create of the same name. Their records are removed after that write,
  seq by seq, never a seq issued later; a removal cut short is finished by
  the next execution or reconciler pass of that name. A seq the journal
  issued after it whose run wrote nothing yet (or a seq of an earlier
  milestone) has an empty log, not an unknown one.
- Failures as answers (milestone 10, part 1): a tool call that got past the
  protocol (a well-formed JSON-RPC request with a valid token) never ends in
  a JSON-RPC error or a silent wait: every refusal and every failure to serve
  it, arguments that do not decode included (rmcp's own tool error), is a
  tool result with `isError: true` and a message that says what was wrong.
  A refusal recorded on a receipt (create, destroy, once a valid request id
  was given or generated) is replayed the same way by a retry of that
  request id; a malformed request id and a refused read record nothing.
  Failure messages hold nothing the caller cannot use: no path of the
  instance's data or work directory (the links lead to the full logs; a
  tool's own output in an excerpt is kept as it is). A failure recorded by
  an earlier build with such a path is answered without it.
- `limits.stagings` (milestone 10, part 1): a create for a new name is
  refused at admission, its receipt `rejected` and nothing else written,
  when the stagings that count already reach the limit; the refusal names
  the limit and those stagings. Every staging not `destroyed` counts
  (`failed` and `needs_attention` too), except while a destroy of it is
  admitted and not yet ended: an admitted destroy frees its place, and a
  destroy that ends `failed` or `needs_attention` takes it again. A create
  of a name whose journal is not `destroyed` (an update, also of a staging
  whose destroy is in progress, which it supersedes) and every destroy are
  never refused by it; a new name is one with no journal or a `destroyed`
  one. No limit in the config is no limit, `0` admits no new name. The
  last place is safe under concurrent admissions, in one `serve` or
  several: of two creates of new names competing for it exactly one is
  admitted.
- `wait` (milestone 10, part 1) never waits when there is nothing to wait
  for: a seq never issued (0, or above the journal's desired seq) is
  refused at once; the current seq waits until it is terminal (its own
  state, `destroyed` included), superseded or the caller's timeout, as
  before; an earlier seq of a life a destroy ended (also the destroy's own
  seq once a later create started a new life) is refused; an older seq of
  the current life answers at once with its own outcome: `superseded` and
  the seq that replaced it as `journal.superseded` records it (admission's
  record, not a worker's event), else its terminal status and error from
  its `finished`/`failed` events; never the newer seq's state as its own.
  One whose outcome neither records (written before milestone 9) is
  refused, saying so.
- `needs_attention` (milestone 10, part 2): a terminal status for a run that cannot
  go on without a person and whose cause a new command can address. A
  staging in it counts for the limit, is listed, gets its `failed`/`finished`
  events like every terminal result (settled by the next reader when its
  writer died) and leaves it on the next command of any allowed caller
  (approvers only from milestone 14). The reconciler queues nothing for a
  staging in it: no retry, and no expiry destroy even when its expiry
  passes (the next command of a person decides; a create sets a new
  expiry); an expiry receipt not yet admitted (written before the staging
  reached it) is rejected by the conditional write that finds the staging
  `needs_attention`. A `wait` on its seq after a later command answers
  `needs_attention` with its error, as for `failed`. An asset artifact
  missing from the registry: an up rebuilds it (a hit whose artifact is
  gone is built again) and goes on; a run that needs it and cannot rebuild
  it (a destroy, from its bundle) ends `needs_attention`, its `error`
  naming the service, the digest and what to do: create the staging again
  with that service pinned to the commit its bundle records (`svc=<sha>`,
  named in the error, so a branch moved since changes nothing), which
  pushes the same artifact, then destroy it.
- The journal and receipts only grow: what an earlier milestone wrote is
  always read (PRD §10, a new release mid-deploy).
- A destroyed staging leaves only its journal (with the `destroyed` result),
  its receipts and the build index: no labelled resource, no state, no working
  directory, no bundle, event or log of it. State is removed only after it was verified
  empty; bundles are deleted only after that, and the write of `destroyed`
  clears the journal's bundle names. A destroy that finds a named bundle
  gone and the state empty or absent only verifies and finishes the cleanup.
- The core sees the cloud only through the traits of PRD §8; the local adapter
  implements them with a filesystem store, child processes and `buildx` on the
  local Docker daemon.
- GitHub is reached only through `sandcastle-github`, at a configurable base
  URL. Locally and in tests that URL is the fake GitHub server, which speaks the
  shape of the GitHub REST API for what it serves, so the real client replaces
  nothing above it.
- The stack contract (PRD §9.1) is the only thing sandcastle knows about a
  staging's infrastructure: inputs `name`, `images`, `refs` and, from
  milestone 8, `assets` (a local path per asset service; a stack without
  asset services need not declare it); output
  `sandcastle` with `urls`, `probes` and (honoured from milestone 9)
  `migrate`; every resource labelled
  `sandcastle=<name>`, plus the key of the owning instance: the stack declares
  its own variable for it and receives it through the config's `env`
  (`TF_VAR_…`); the common inputs and the tfvars converge writes stay
  `name`, `images`, `refs` (and `assets`).
  Destroy is verified by both labels.

## The local instance

`stack-up` / `stack-down` (in `t3.json`, PRD §13) start and stop, in the
background, `serve` with the local adapter, the fake GitHub serving fixture
repositories shipped in the repository and (from milestone 8) the stand's own
OCI registry container, with a configuration in the PRD §12
shape written at start. `stack-up` prints the REST base URL, the MCP URL, a
ready bearer token for an allowed account and the fake GitHub URL. The same
pieces are what the acceptance tests inside `cargo test` start. `stack-up`
gives `serve` its reconciler tick from `SANDCASTLE_RECONCILE_EVERY` (a few
seconds by default); `scripts/reconcile.sh` runs one `sandcastle reconcile`
pass against the stand's data. Kill points (debug builds only) are armed by
files under `<data>/faults/` (README).
