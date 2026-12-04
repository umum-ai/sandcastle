# Roadmap

## Goal

Build sandcastle as described in [PRD.md](PRD.md): a self-hosted Rust service and
GitHub App that creates, updates and destroys throwaway stagings composed of
chosen refs of several repositories (build, OpenTofu apply, migrate, probe),
reachable as MCP, REST, CLI and GitHub comments, surviving crashes mid-deploy,
with a cloud-agnostic core (Google Cloud and a local adapter), trust and
approvals for infrastructure code, and Digger-style long-lived roots.

The whole product lives in one repository (`root`).

## Done

1. **Skeleton** (passed, QA run 1, 12/12). Workspace, local adapter (filesystem
   store, child-process executor, `buildx`), fake GitHub with fixture repos,
   `stack-up`/`stack-down` keyed by `EPIC_ID`, MCP `create_staging`,
   `destroy_staging`, `get_staging`, `wait_staging` behind a bearer token; a
   one-service staging is resolved, built, applied with OpenTofu, probed and
   destroyed; two local stacks run side by side.
   Learned:
   - The journal is still a simplified `desired` + result block; refs resolve
     inside converge, not at admission; there are no receipts or lease.
   - A destroy concurrent with an unfinished create can fail (no latest-wins
     yet) — closed by milestone 2.
   - A dead or never-started converge leaves a staging in `converging` —
     closed by milestone 4 (recovery).
   - Service URLs use `host.docker.internal`; it must resolve where they are used.
   - Not yet checked by QA: MCP calls without the required `Accept` header,
     creating a staging again after it was destroyed.

2. **Durable commands** (passed, QA run 1, 14/14). Receipts and request ids
   (idempotent create/destroy, malformed ids refused without writes, a
   rejection replays the same refusal), refs pinned at admission, journal
   `desired`/`observed`, one execution per staging (lease), the latest command
   wins with `superseded` recorded for `wait`, parallel stagings,
   `list_stagings`; milestone 1 journals are read and rewritten.
   Learned:
   - Still unrecovered: a dead converge (lease held forever, no expiry) and an
     admission interrupted between receipt and journal (receipt stays
     `received`) — the whole of milestone 4.
   - Open for later, found by QA, not blocking: a request id reused with other
     arguments silently returns its first handle (decide with REST
     `Idempotency-Key`, milestone 16); default refs are absent from a receipt's
     `requested`; `wait` on a seq not yet issued returns the current block;
     refusals come back as JSON-RPC errors, not tool results (closed by
     milestone 10);
     destroy leaves empty state and work directories (store and state must be
     empty, milestone 5).
   - Not yet checked by QA: a branch moved in the window before build.

3. **Recovery** (not done: epic cancelled in review round 2, not merged).
   Its work is on the unmerged branch `epic/0d872037` (lease liveness by
   `/proc/*/environ`, reconciler pass and tick, `sandcastle reconcile`, stuck
   receipts decided once by CAS, three starts per seq, kill points in debug
   builds, e2e kill tests). Review reproduced two lock failures: a second
   OpenTofu acquired the state lock while an orphaned apply (its converge
   parent killed) still ran, and a fallback took a lock the killed attempt
   never recorded. Its agent choices are not adopted.
   Learned:
   - Releasing a dead apply's state lock grew the epic out of size: sandcastle
     taking the lock itself, `fcntl` locks, a new store layout. It is split
     off. The local backend's `fcntl` lock dies with its process, so a kill of
     the whole process group needs no release; an orphaned apply is the case
     that does.
   - Leaves open: everything of milestone 3; milestone 4 redid it without
     the lock release (closed). The lock release is milestone 12.

4. **Recovery without lock release** (passed, QA run 1, 17/17). Lease
   liveness, the reconciler (tick, at `serve` start, `sandcastle reconcile`),
   stuck receipts resumed and decided once, three starts per seq then
   `failed`, kill points at every boundary that exists (whole process group
   killed), `starts` in `get`/`wait`; milestone 1–2 data still read. No crate
   touches OpenTofu's state lock; the journal's `applies` stays `null`.
   Learned:
   - Known narrow races, accepted for now: a start may go uncounted when both
     launcher and child die before recording it; a launcher paused past its
     15 s reservation may spawn a stale child (it still loses the lease check
     before any staging work). Exact start counts are not relied on there.
   - A mid-apply kill that leaves a container created but not in state may end
     `failed` (container name in use); QA did not meet it. It belongs to
     milestone 12 (a dead apply) and to `needs_attention` (milestone 11).
   - The README's way to move a fixture branch fails on the checked-out
     branch (`git update-ref refs/heads/main <sha>` works); the stand's
     address changes on restart; `scripts/reconcile.sh` needs the stand's
     `EPIC_ID`.

5. **Builds and bundles** (passed, QA run 1, 13/13). Second fixture service
   (`world`), build index with claims (only what changed is built, identical
   trees build once, a failed build is retried by the next claimant), kill at
   claim→build submit recovered, bundles recorded per seq, destroy from the
   recorded bundle; destroy leaves no state, work directory or bundle behind.
   Learned:
   - The bundle already records the IaC binary and version, but the runner
     always uses the one `tofu` it was given: destroy with the recorded
     version is milestone 7 (milestone 6 part 2; closed).
   - The result's top-level `digest` is still `null` (per-service digests are
     in `builds`); it is the composition digest of trust (milestone 14).
   - The shared Docker daemon fails an image list while another build loads or
     deletes an image; applies retry that one error.
   - Store directories also hold version and lock files: a listing shows more
     files than keys.

6. **Lifetime, part 1** (passed, QA run 1, 10/10). `expires_at` from
   `limits.ttl` (default `72h`), set and extended by creates; the reconciler
   queues one destroy per expiry (receipt `expire+<name>+<ms>`, actor
   `sandcastle`), crash-safe and never by a stale expiry; failed expiry
   destroys keep their expiry; milestone-5 journals get an expiry; a staging
   created by milestone 5's build destroyed by this build after its TTL.
   Learned:
   - Part 2 (IaC version selection, verified downloads and cache, destroy with
     the bundle's version) is unbuilt: destroy still refuses a bundle recorded
     with another OpenTofu version. It is milestone 7 (closed).
   - Found by QA, not blocking: `wait` on a seq never issued times out
     silently (with milestone 10's `wait` fixes). Not yet checked by QA:
     receipt recovery across a `serve` restart.

7. **IaC versions** (milestone 6, part 2; passed, QA run 1, 23/23). Apply
   with the configured `iac` version, destroy with the one the bundle
   recorded; other versions downloaded from the instance's release source,
   checked against the release's `SHA256SUMS`, cached in the instance's
   data and re-verified before every spawn; the result and the converge log
   name the binary and version used; milestone-6 bundles still destroyed.
   Learned:
   - A corrupted cache entry fails every run of that version until it is
     removed by hand; it should be replaced by a fresh verified download.
   - A failed expiry destroy is not retried: after the cause is gone it needs
     a manual `destroy_staging` (milestone 11, with `needs_attention`).
   - Failed stagings seemed not to count toward a staging limit; the PRD does
     not say whether they should (decided in milestone 10: they count).
   - Not yet checked by QA: the final status of a reconcile destroy through
     `get_staging` (QA saw its log and the containers gone, `serve` stopped).

8. **Assets** (passed, QA run 1, 22/22). `build.output: assets`: a
   Dockerfile stage exported with `--output type=local`, pushed as an OCI
   artifact to the stand's own registry (`Registry` trait), reused by its
   recorded digest, pulled into a local directory and passed as
   `assets{svc}` for apply and pulled again from the bundle for destroy;
   third fixture service `page` (a static page beside the image services);
   milestone-7 stands and bundles unchanged.
   Learned:
   - A staging whose recorded artifact was deleted from the registry can be
     neither applied nor destroyed and may leave resources running: it needs
     a way out (`needs_attention` with what to do, milestone 11; the
     sweeper must never cause it, milestone 13).
   - The README's status header still names milestone 7; a restarted
     registry may get another port, and URLs change on updates.
   - The QA browser runs headless Chromium (T3 preview is blocked by
     AppArmor on the host; `sudo t3 browser setup` would enable it).

9. **Migrations and run logs** (passed, QA run 1, 19/19). The stack's
   `migrate` jobs run in order after every apply (`Jobs` trait, Docker
   jobs locally), a job left running by a dead execution is waited for, kill
   mid-migration recovers; probes check `contains` (the ref); every run keeps
   its events (`events/<name>/<seq>`, bounded), `get_staging_logs` over MCP;
   failures of build, apply, migration and probe carry step, excerpt and
   links to full logs served behind the bearer token; destroy purges a
   life's events and logs; milestone-8 stands and data still work.
   Learned:
   - Found by QA, not blocking: a build failure's message names a local log
     path the caller cannot use; `wait_staging` on an older, superseded seq
     can answer the current seq's state (both closed by milestone 10).
   - Writers that die between a terminal result and its events need the
     next reader to settle them; any new terminal status (`needs_attention`)
     must go through the same path.

10. **Failures as answers, part 1** (passed, QA run 1, 22/22). Refusals
    and failures to serve a call are MCP tool results (`isError`, one text
    block); `limits.stagings` is enforced (every staging not destroyed
    counts, failed ones too) and safe under concurrent creates; `wait_staging`
    on a seq never issued, superseded or older answers at once; no local
    paths in failure messages; milestone-9 stands and data still work.
    Learned:
    - Part 2 (a failed expiry destroy retried, `needs_attention` for a
      missing asset artifact) was not built: it is milestone 11.
    - A refused request id replays its refusal even after a place frees; a
      new attempt needs a new id (a receipt is decided once).
    - Log links rendered earlier stop working when the stand restarts on
      another port; callers take links from a fresh answer.
    - Logs of a retried expiry destroy: each attempt keeps its own seq,
      events and logs while the staging is not destroyed; the attempt that
      ends `destroyed` purges the life's events and logs like every destroy
      (milestone 9, the system's invariant). Agent's choice, kept unless the
      owner corrects it.

## Ahead

11. Failures as answers, part 2 (milestone 10, part 2): a failed expiry
    destroy retried at a growing interval until it ends `destroyed`;
    `needs_attention` for a missing asset artifact (an up rebuilds it, a
    destroy ends `needs_attention` with what to do; left by the next command).
12. A dead apply's lock: `StateBackend` lock read and release by generation,
    released only when proven the dead attempt's; an orphaned apply; an
    unknown writer's lock and a resource left outside state end
    `needs_attention` with what to do (the import command).
13. Housekeeping: the sweeper of unreferenced artifacts (assets and images)
    older than twice the TTL, pinned by retained bundles and live journals;
    a corrupted IaC cache entry replaced by a fresh download; build
    arguments with `{name}` templating and `build_secrets`.
14. Trust and approvals: component digests (the result's `digest`),
    `awaiting_approval`, approve by comment/CLI only, `approve-config`,
    `validate`, `unlock`; `needs_attention` left only by an approver.
15. Authentication: OAuth 2.1 server (PKCE browser flow, token exchange), PRM
    and `WWW-Authenticate` on `/mcp`, `allow` re-checked on every call.
16. All surfaces: full REST, CLI with `login`, GitHub App comments edited in
    place, basis resolution and mirroring, expiry on a closed basis, watermark
    against redelivered old commands, bot/fork/edit refusal, webhook
    redelivery, TLS. Open: a request id reused with other arguments (decide
    with `Idempotency-Key`).
17. Skills over MCP (`use-sandcastle`, `adopt-sandcastle`) and `skills/`.
18. GCP adapter, `bootstrap/gcp`, example stack, GCP acceptance and contract
    tests. Open: the owner provides a GCP test project and credentials
    (`SANDCASTLE_GCP_TEST_PROJECT`) — ask when planning this milestone.
19. Long-lived infrastructure roots (§14).
20. Release: CI on GitHub (checks, release matrix, multi-arch image on ghcr,
    the default `tofu` in the image), a Terraform smoke test, documentation
    complete, first `v*` release. Open: publishing rights to
    `umum-ai/sandcastle` and `ghcr.io/umum-ai` — ask when planning it.

## Owner's decisions

All product decisions are in [PRD.md](PRD.md) (decision-complete, §17).

Agent choices from milestone 1, not yet confirmed by the owner (they stand
unless corrected): token in `<data>/token`; default instance key `local`
(also for `EPIC_ID=local`), non-canonical ids get a hash suffix; fixture owner
`sandcastle-fixtures`; container label `sandcastle-instance`; stack variables
`TF_VAR_instance`, `TF_VAR_host`; results carry `schema`, phase timings in
seconds; stateless JSON MCP responses; TLS deferred to real GitHub integration.

Agent choices from milestone 2, not yet confirmed by the owner: the local
token's actor is the first entry of `allow`; a server-generated request id is
a UUID v4 in 32 hex digits; create/destroy answer `{name, seq, request_id}`;
`list_stagings` answers `{stagings: [...]}` (MCP structured content is an
object); a receipt also records `op`, `name`, `handle`, `refusal` and
`superseded_by`; any failure to resolve a ref at admission (an unknown ref,
also GitHub unreachable) rejects the receipt for good; a repeat of a request
id still `received` waits up to 30 s; admission writes `observed` as the new
seq's `converging` block (so `get` shows the pins at once) and the journal
keeps `superseded: {seq: by}` for `wait`; the lease is `{execution: <random
id>}` and never expires before recovery (milestone 4); Store keys hold no `.`; the receipt
is written before the name and overrides are checked, and a failed check
rejects it like an unknown ref (its `requested` keeps a malformed override
`svc` with ref `""`); admission starts an execution only when the journal it
wrote holds no lease; a journal in milestone 1's shape `{desired, result}` is
read as `observed` = its result, the pins taken from the result's
composition, `receipt` null (only there), and is rewritten in the new shape
by the next command.

Agent choices from milestone 4, not yet confirmed by the owner: the start
made at admission counts as start 1 of its seq; a resumed stuck receipt that
never entered the journal is admitted as a command arriving now, one that
entered it keeps its seq; a milestone-2 lease is held while a converge
process of this instance for that staging is alive; the lease is
`{execution, reserved_ms, counted}`: reserved (with its time) by a
conditional write before the spawn; right before the spawn the launcher
renews it by a second conditional write, which fails (and nothing is
spawned) when its 15 s window ran out or another start replaced it. The
start is counted (`counted` = the seq it counted for, once per seq) by the
launcher right after the spawn, so an execution that dies before it takes the
lease still uses up a start, and by the execution itself when it takes the
lease (a carry-on to a newer seq, or a launcher that died after the spawn);
a reservation never spawned counts nothing and is free again after 15 s
untaken. Admission keeps the seq of the desired receipt it replaces in
`receipts`, so a milestone-2 journal (which names only `desired.receipt`)
loses no unsettled receipt's seq. The local executor marks an execution's processes with
`SANDCASTLE_EXECUTION=<id>` and `SANDCASTLE_EXECUTION_OF=<data dir>` and finds
them in `/proc` (Linux only); a milestone-2 lease is held by a live process
with the arguments `converge … --data-dir <data> … --name <name>`; the `run/`
pid files are gone, and `stack-down` finds converge groups by the marker and
by those arguments. A receipt keeps `overrides` as given and records its
decision to admit as `pinned` (by a conditional write while `received`)
before the journal is written; a refusal is recorded as `rejected` the same
way; the journal keeps `receipts: {seq: request id}` to settle a receipt that
entered it. A repeat of a request id still `received` no longer waits 30 s:
it resumes the receipt itself, as a pass does; a pass resumes every
`received` receipt, also one an original call is still working on. A
duplicated override is refused (milestone 2 let the last one win). `get` and
`wait` answer `starts` beside `step`. A seq that crashed repeatedly fails
with `error.step` the step its last start died in and the message "the
execution crashed repeatedly: 3 starts of seq N died before it finished".
`serve --reconcile-every` (seconds, default 300); `stack-up` passes
`SANDCASTLE_RECONCILE_EVERY` (default 3). `sandcastle reconcile` prints
`started <name> seq <seq> start <n>`, `resumed receipt <id>: …` and
`failed …` lines, or `started nothing`, and exits non-zero when the pass met
an error. Kill points are armed by `<data>/faults/<point>` (`kill N` or
`hold N`), released by removing `<point>.held`, logged in
`<data>/faults/hits`; a seventh point, `journal-receipt` (after the journal
write, before the receipt is settled), serves the test of a receipt replaced
before it was settled. The local store keeps a key as a symbolic link
`<key>` → `<key>.<generation>`, swapped by one rename. The release check
looks for the text only the armed kill-point code carries.

Agent choices from milestone 5, not yet confirmed by the owner: the second
fixture service is `world` (`sandcastle-fixtures/world`); each service's
module is `deploy/` in its repository and is part of the build context's
tree (a module change rebuilds the image). The build key is the SHA-256 of
`{tree, dockerfile, target, args: {}, output: "image", builder}` with
`builder` the whole `buildx version` line; `builds/<key>` is
`{"claim": {execution, attempt, name, seq}}`, `{"hit": {image, log,
attempt, name, seq}}` or `{"failed": {attempt, log}}`, and `built` vs `reused` is decided by the hit's
`name` and `seq`. An attempt is a random UUID; the image is tagged
`sandcastle-build:<instance>.<attempt>` and `stack-down` removes those tags.
A failed build replaces its claim with `failed` by a conditional write (a
deleted key would restart its generation, and a waiter's stale read of the
failed claim could then take over the next live one), so waiters and the
next create claim and build again; a waiter polls every 0.5 s for at most an hour and logs
`waiting for build <key>` once per claim attempt. Build logs are
`<data>/logs/build-<key>-<attempt>.log`. The result's `builds` is an object
`{service: {digest, status: built|reused, log}}` (PRD §6.6 sketches a list
of links). A bundle is a deterministic gzipped tar `bundles/<name>/<digest>`
(digest = SHA-256 of its bytes) of `bundle.json` (`{iac: {binary, version},
tfvars}`), `stack/` (the applied stack directory without `.terraform` and the
backend file) and `svc/`; the journal's `bundles` is `{last_good, pending}`
holding digests. The IaC identity is the binary's file name and the version
`tofu version -json` reports. Destroy unpacks into `<work>/<name>/destroy`;
a milestone-4 staging is destroyed from `<work>/<name>/infra/<path>` only
when its backend file is there; state emptiness is read from the local state
file's `resources`. `Store::delete` removes a whole namespace (`bundles/<name>`, every file
in it, also the value file a cut-short delete left behind its key): it first renames
`<dir>` to `<dir>.deleting` (no key, since keys hold no `.`), which takes every key out
of lookup at once, then removes that; a delete cut short after the rename is
finished by the next delete of the same namespace.
`tofu apply` is run up to three times, one second apart, when it fails with
the docker provider's `unable to list Docker images` for a `content digest`
that is not found (the containerd image
store fails a list while another build or stack-down loads or deletes an
image on the shared daemon); any other apply failure is final at once.

Agent choices from milestone 6, part 1, not yet confirmed by the owner:
`limits.ttl` is a positive whole number and one unit of `s`, `m`, `h` or `d`
(`90s`, `2m`, `72h`; at most `3650d`); anything else fails the config with
an error naming `limits.ttl`; a config without `limits` (or `ttl`) gets
`72h`; `limits.stagings` is parsed and read by nothing (milestone 10).
`expires_at` is written like `issued_at` (ISO 8601 UTC with milliseconds,
`Z`), so a legacy expiry is exactly `issued_at` + TTL. A create's admission
time is that of its journal write; a destroy keeps the journal's
`expires_at`; recording `destroyed` clears it (journal and result) in the
same write; the result block mirrors the journal's value and reads fill it
from the journal. The legacy rule as built: a journal with no `expires_at`
whose observed status is not `destroyed` gets it, by a conditional write, on
its first read by `get`, `wait`, `list_stagings` or a pass: the `issued_at`
of the receipt of the highest seq in `receipts` (and `desired.receipt`) whose
receipt is a create, plus the TTL, else now plus the TTL; a destroy admitted
on an already destroyed staging (no expiry) falls under the same rule. The
destroy of an expiry is a receipt with request id
`expire+<name>+<expiry in ms since the epoch>`, written create-if-absent, so
one expiry has one receipt whoever queues it (`+` is outside the request id
syntax `[a-z0-9_-]`, so a caller's request id never occupies it); it has actor `sandcastle`,
surface `reconciler`, op `down`, empty `requested` and `expiry` (the
`expires_at` it was queued for; null on every other receipt, absent before
milestone 6). An execution of milestone 5 still running after an upgrade
takes the newer seq and settles that receipt with its own schema, which
drops `expiry`; every pass writes back into a settled expiry receipt that
lacks it the expiry its id names. Its existence is what "queued once per expiry" means (no
journal marker), and a failed expiry destroy keeps its passed `expires_at`
in the result. The check against the journal's expiry is part of
admission's conditional journal write; a mismatch records the receipt
`rejected` (also after its decision was recorded as `pinned`) with the
refusal "the expiry <E> of <name> changed: expires_at is now <X or null>".
A pass first queues expired stagings, then resumes `received` receipts, then
starts executions; the pass that wrote the receipt prints `expired <name> at
<E>: queued destroy, receipt <id>`. The kill point `destroy` (while the
`tofu` destroy runs, like `apply`) is documented. The stand: `SANDCASTLE_TTL`
(default `72h`) is written into a new `config.yaml` by `stack-up`;
`scripts/restart-serve.sh` stops only `serve` (TERM, then KILL after 5 s),
rewrites `limits.ttl` from `SANDCASTLE_TTL` when set, and starts `serve`
again through `stack-up`; `SANDCASTLE_BIN` (an absolute path) makes
`stack-up`, `restart-serve.sh` and `reconcile.sh` run that binary instead of
building this checkout's; `scripts/build-milestone-5.sh` exports commit
81196e0 with `git archive` and builds it (debug, `--locked`, through `mise
x`) into `SANDCASTLE_M5_DIR` (default
`~/.cache/sandcastle/milestone-5-81196e0`), reused once built. A failing
expiry destroy is reproduced with the `undestroyable` stack and
`TF_VAR_undestroyable` in the config's `env` for the create only (each
converge reads `config.yaml` when it starts).

Agent choices from milestone 7, not yet confirmed by the owner: `tofu
1.12.13` applies and destroys the fixture stack with the shared plugin
cache (verified by the e2e tests), so it is the second version wherever the
criteria name one. `iac` is kept as written and checked only where it is
used (`Config::iac`): `binary` defaults to `tofu` and is only `tofu`;
`version` is a string `X.Y.Z` with an optional `-prerelease` of
`[0-9A-Za-z.]`; `iac` without `version` runs the default binary like no
`iac`; errors start with the key (`iac.binary: …`, `iac.version: …`, `iac:
not a mapping…`). The bundle's `iac.binary` is checked the same way, its
version only when it is downloaded (the default binary's own version needs
no check). The default binary's version is asked (`tofu version -json`) at
every apply and destroy to compare. The cache is `<data>/iac-cache/<V>/`
(`tofu`, `tofu.sha256` with the binary's SHA-256 in hex); only the `tofu`
entry of the `.tar.gz` archive is unpacked (no `.zip`); a download works in
`<data>/iac-cache/.tmp-<V>-<pid>-<n>` (removed on any failure, swept by a
later download once its pid is gone) and publishes it with one rename; the
loser of a concurrent publish uses the winner's after verifying it. A
verified binary must also report the version it was taken for. Downloads:
15 s to connect, 600 s in all, reqwest's redirect policy (10 hops), TLS by
rustls (reqwest's `rustls` feature: aws-lc-rs and the platform's
certificates). The kill point `download` sits after the archive's response
headers, before its body is read; the 600 s are a deadline checked
between reads, each request's timeout (which bounds a read) the time left
but at most 60 s. A cached binary is checked against its record right
before each `tofu` spawn, not only at resolution (a change between that
check and exec is not seen). The result block's `iac` is cleared at the
start of each command and set once its first `tofu` child was spawned,
also when that child then fails (a create or destroy that failed before,
e.g. for want of its version or on its state directory, leaves `null`). A bundle and a result name the binary `tofu`, never the
executable's file name; a bundle whose binary is the default binary's file
name (milestone 6 recorded the file name) is read as `tofu`.
`SANDCASTLE_TOFU`, when given, is the stand's default binary (`stack-up`,
`reconcile.sh`). `fetch-tofu-release.sh` serializes cold fetches with
`flock` on `.fetch.lock` in the shared directory and takes
`SANDCASTLE_FETCH_FROM` as its source (the tests' fake release server). Log lines: `converge <name>: <apply|destroy> with
tofu <V>: the default binary <path>` / `cached <path>, verified` /
`downloaded <url>, archive SHA-256 <hex> verified against its SHA256SUMS
entry; cached <path>`, and `iac: running <path> <subcommand>` for each
spawn. `scripts/build-commit.sh <commit> <dir>` builds an earlier commit;
`build-milestone-5.sh` and `build-milestone-6.sh` (commit c35601d,
`SANDCASTLE_M6_DIR`, default `~/.cache/sandcastle/milestone-6-c35601d`) run
it. The e2e test of an altered cache (criterion 15) alters the synthetic
`9.9.8-synthetic`, not `1.12.13`, so it runs offline on synthetic releases
only.

Agent choices from milestone 8, not yet confirmed by the owner:
`build.output` is `image` (the default) or `assets`; any other value fails
the config. The build key's `output` is `assets` for an asset service, so
image keys are exactly milestone 7's and its hits are reused; an asset hit
keeps the artifact's digest in the hit's `image` field (the key, not the
entry, tells the kinds apart). The `Registry` trait is `exists(digest)`,
`push(dir) -> digest`, `pull(digest, dest)`, `delete(digest)`; `Converge`
takes it as `&dyn Registry` (the stand seam's address closure became the
local `LocalRegistry`, which reads `<data>/registry.addr` at each use). The
local registry keeps every asset artifact in one repository,
`sandcastle/assets` (one build key may serve several services), pushed
untagged by its manifest's digest: one layer
`application/vnd.oci.image.layer.v1.tar+gzip`, a gzipped tar of the files
sorted with the tar crate's deterministic headers, an empty config
(`application/vnd.oci.empty.v1+json`, `{}`) and `artifactType`
`application/vnd.sandcastle.assets.v1`, so the same files always give the
same digest and a push repeated after a kill adds no artifact. Push and pull
go through `oci-client` 0.18 (rustls), on a runtime of their own in a thread
of their own, bounded to 300 s; `exists` and `delete` are a `HEAD` and a
`DELETE` of the manifest (reqwest). A failed push fails the build like a
failed `buildx` (a `failed` entry, built again by the next create). The
export goes to `work/<name>/export/<svc>`; apply pulls each artifact afresh
into `work/<name>/assets/<svc>` (a pull cut short is redone whole by the
next start), destroy into `work/<name>/destroy/assets/<svc>`. A hit is not
checked against the registry in the build step: the pull checks `exists`
first and a missing artifact fails the `apply` (or `destroy`) step with
"<svc>: the asset artifact <digest> is missing from the registry", before
any bundle is recorded or `tofu` runs. tfvars get `assets` only when the
config has an asset service (so a milestone-7 stack and its bundles are
unchanged); the stack's tfvars file is written without it before the bundle
is packed and with it after. `bundle.json`'s `assets` is omitted when empty.
Kill points: `exported`, `pushed` and `pull` (after the first file of an
artifact is unpacked). Log lines: `converge <name>: pushed the assets of
<svc>: <digest>` and `converge: <apply|destroy>: pulled the assets of <svc>,
<digest>, into <path>`. The third fixture service is `page`
(`sandcastle-fixtures/page`: `main`, `feature`, `deleted`, `broken-build`),
a `FROM scratch` stage `assets` with `index.html` and `page.css`, served by
busybox `httpd` from a `docker_image` (`keep_locally`) and a
`docker_container` whose files are `upload` blocks (`content_base64`, one
per file of `fileset(assets)`); its URL is `http://<host>:<port>/`. The
`undestroyable` stack is the new `main` plus its variable. The e2e tests of
earlier builds (milestones 4–7) run on image-only stands.

Agent choices from milestone 9, not yet confirmed by the owner: the
provider trait `Jobs` is `start(name, job)`, `running(name, job)`,
`wait(name, job) -> exit`, `log(name, job)` (the current or last run's
output only); `Converge` takes it as `&dyn Jobs`. Locally (`DockerJobs`) a
job is the container whose name is the listed job name and which carries
`sandcastle=<name>` and `sandcastle-instance=<key>`; `start` is `docker
start`, `wait` is `docker wait`, `log` is `docker logs --since <the run's
StartedAt>` (stdout, then stderr). The journal's `jobs` (default empty)
records the list of the stack last applied before its jobs run; the next
execution waits for each of them it finds running before its apply (the
apply would replace the container) and again before running the list.
`DockerInventory` also lists labelled volumes (`volume <name>`). The
migrated fixture service is `hello`: its module (every branch but
`broken-build`) creates the volume `…-hello-history` and the jobs
`…-hello-migrate-1` and `-2` (`start = false`, `must_run = false`), outputs
them as `migrate`, and its URL is `/` (a CGI, `index.cgi`: the SHA on the
first line, then `migrations:` and `<id> <time>` lines), `/health` still
the SHA; the stack's `migrate` is `module.hello.migrate` and its probes are
the modules' probes merged with `contains = var.refs.<svc>`; `page`'s
module takes `sha` and serves it at `/health`, its probe URL. New branches:
`hello/migrate-fails`, `world/no-ref`; `milestone-8` kept in `infra`,
`hello` and `page`; `hello/broken-build` prints 40 lines before it fails.
`SANDCASTLE_FIXTURES=milestone-8` (kept in `$DATA/fixtures-main`) serves
each `milestone-8` branch as `main`; `build-milestone-8.sh` builds commit
ee3a577. Events: `events/<name>/<seq>` is one key `{events, dropped}`,
appended by a conditional write; an event is `{at, event, …}` with the
kinds `start`, `step-started`, `step-finished`, `build`, `iac`,
`job-running`, `job-waited`, `job-started`, `job-finished`, `probe`,
`failed`, `finished`, `superseded`; at most 200 per seq (the oldest that is
neither `failed` nor `finished` dropped first) and 8192 bytes per excerpt
(the failure's own `excerpt` bounded the same, so the journal and the event
agree); a failure to append is logged, not fatal; the `finished` event is
written after the terminal record (a destroyed seq writes none: it is
removed). A writer that dies between the terminal journal write and its
events (a converge before `finished`, the reconciler before the failure it
recorded after three dead starts and `finished`) leaves them to whoever
reads the journal next: every pass, for each journal, and every execution
before it records anything, append the missing failure and `finished` of
the result the journal holds, by a conditional write that appends nothing
when the seq's last run (the events after its last `start`) has its
`finished`, so they are written once and before any newer seq's result
replaces that one; admitting a new command does it too, for the result
it replaces. A writer of this build records in the same journal write as
its terminal result that it did (`settles`, the seq): such a result gets
its events also in an empty log (a reconciler cut at `crashed` on a seq
whose starts, of the milestone-8 build, wrote no event), while a result an
earlier milestone recorded (no `settles` for its seq) keeps its empty log.
Two debug kill points serve its tests: `crashed` (the
reconciler's failure after three dead starts written, its events not yet)
and `finished` (a converge's terminal result written, its `finished` event
not yet). Full logs: `logs/<name>/<seq>-<log>` with `<log>`
`build-<svc>` (the service key with every byte other than an ASCII letter,
digit or `-` written `_<hex>`, so `hello_api` is `build-hello_5fapi`),
`apply`, `destroy`, `migrate-<n>`, `probe-<n>` (a later start of the seq
replaces it); a job's and a probe's excerpt is its last 20 lines; a probe's
log is one line per attempt, then the last answer. A link is kept as the
path `/v1/logs/<name>/<seq>/<log>` and rendered `http://<Host header>` +
path by `get_staging`, `wait_staging` and `get_staging_logs` (in `error`
and in the events). The probe message is "<url> never became healthy:
last status <S>, waiting for a status in [..] with a body containing
\"<sha>\"". The journal's `destroyed_seq` (absent before) is the last seq
of a life a destroy ended; a staging destroyed by an earlier build counts
its `destroyed` result's seq; a new command carries it over. A purge lists
`events/<name>` and `logs/<name>`, removes each seq up to it, logs first;
it runs at the start of each execution and for each journal in every
pass. `Store::delete` of a single key removes its link, then its side
files (`<key>.*`), also those a delete cut short left; `Store::list` of the
filesystem store lists a key while any file of it is left, its link or
only such side files (with no value), so a purge cut short after the link
went still finds the seq and the log to remove. A new kill point,
`purge` (after the `destroyed` write and the receipt settled, before the
removal), serves the test of a removal cut short. Refusals of
`get_staging_logs` stay JSON-RPC errors ("no staging named …", "… was never
issued seq …", "… is destroyed …", "seq … belongs to a life a destroy
ended …"). No fixture run makes 200 events: the end-to-end test of the
bound writes events into the Store (through the core's own `append`) while
a run is held at `build`, then lets it finish.

Agent choices from milestone 10, part 1, not yet confirmed by the owner:
every refusal and every failure to serve a tool call (a core error, a
failed blocking task, an answer that does not serialize) is
`CallToolResult::error` with one text block, the message (`{e:#}`), and
no structured content; arguments that do not decode stay rmcp's own
`isError` result ("failed to deserialize parameters: …"). `wait_staging`
reads the journal off the async workers, like the other tools. The limit:
every create, after its decision (the pinned refs) is recorded and before
its journal write, is bound to a place or to the limit's refusal by one
conditional write on the Store key `seats/stagings` (`{held: {request id:
name}, refused: {request id: refusal}}`). For a new name (no journal, or
one whose result is `destroyed`) under a limit that write also counts:
every journal that counts (not `destroyed`, and not a desired `down` still
converging) and every place another create holds, by name, the new name
excluded. A create of a live name, or with no limit, gets its place
unchecked. At the limit the refusal is written there and then on the
receipt, `rejected` with `<name> is a new staging and limits.stagings is
<N>: the stagings that count toward it are <a, b>` (names sorted; at 0:
`… is 0: none is admitted`); otherwise the journal is entered and the
place given back. The first entry of a request id binds every resumer of
its receipt (the call, its retry, a reconciler pass): a resumer that finds
a refusal there, or the receipt already `rejected`, refuses too, and one
that finds a place enters the journal, so a place freed between one
resumer's refusal and its record on the receipt is never taken by another
resumer of the same receipt. An entry stands while
its receipt is `received` (a place also only while outside its name's
journal); each conditional write drops the others, so a create killed
between its place and its journal keeps it until whoever resumes the
receipt carries it on, and a rejected receipt holds none.
A destroy admitted on an already `destroyed` name
shows `converging` until it ends, so a create in that short window is an
update. `limits.stagings` is read from the config `serve` (or `sandcastle
reconcile`) started with. `wait_staging` on a seq other than the current
one answers at once (or is refused): never issued (0 or above
`desired.seq`) and a seq of a life a destroy ended (up to `life_ended`)
are refused; a seq in `journal.superseded` answers `superseded_by` that
seq with a block of its own seq and status `converging`; else the last
run of its events (after its last `start`) gives its status (its
`finished` event) and error (the `failed` event before it); a seq with no
`finished` event is refused ("the outcome of seq N of <name> is not
recorded (it ran before milestone 9 kept run events)"). An older seq's
block holds its name, seq, status and error only (composition and urls
empty, builds, expires_at and iac null) and `starts` counts its `start`
events. The current seq answers as before, `superseded_by` always null.
Paths: the buildx message is `buildx build failed (<exit status>)`, the
apply's `prepare the stack directory: <cause>`; every failure converge
records, and every failure answered (the result's `error`, a
`get_staging_logs` error and its `failed` events), goes through
`without_paths`: a word starting with `/` with at least two components
(at the start or after a space, `(`, `[`, `,`, `=` or a quote, up to a
space, a quote, `)`, `]`, `,`, `;` or `:`, so URLs stay) is shown as
`<local path>`, and milestone 9's `; log <path>` is dropped whole; stored
records are not rewritten. The result's `builds.<svc>.log` (a successful
build's log path) is not a failure message and stays. The e2e test of
two creates racing for the last place sends them from two threads;
unit tests race four creates over twenty rounds on the in-memory Store.
