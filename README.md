# sandcastle

Throwaway staging environments for projects that live in several GitHub
repositories. An agent calling the `create_staging` MCP tool, a CLI call, or a
comment like `sandcastle create api=#76` on an issue or pull request builds the chosen branches of each repository, applies your OpenTofu
stack, runs migrations and health probes, and answers in one status comment
edited in place (or straight back to the agent, failures included).
`sandcastle destroy`, a TTL or closing the issue washes it away.

Sandcastle is a Rust service and GitHub App you run yourself: this repository publishes the
image, and each project installs its own instance in its own cloud account (Google Cloud first; the cloud is an adapter). Nothing runs on GitHub Actions minutes.

Status: failures as answers (roadmap milestone 10): part 1 (refusals as MCP
tool results, `limits.stagings`, `wait_staging` that never waits on nothing,
no local paths in failure messages) and part 2 (a failed expiry destroy
retried at a growing interval, `needs_attention` for a destroy missing an
asset artifact). The product requirements are in
[docs/PRD.md](docs/PRD.md), the order of work in [docs/roadmap.md](docs/roadmap.md).

## Local instance

Tools are pinned in `mise.toml`; Docker must be running.

```sh
EPIC_ID=mine ./scripts/stack-up.sh    # builds if needed, starts in the background
```

It prints `SANDCASTLE_REST_URL`, `SANDCASTLE_MCP_URL` (streamable HTTP MCP),
`SANDCASTLE_TOKEN` (the bearer token `/mcp` requires), `SANDCASTLE_GITHUB_URL`
(the fake GitHub serving `fixtures/github`), `SANDCASTLE_REGISTRY_URL` (the
stand's registry, below), `SANDCASTLE_DATA_DIR` and
`SANDCASTLE_INSTANCE`. MCP tools: `create_staging` (`name`,
`overrides: ["hello=<branch or SHA>", "world=<branch or SHA>"]`, `request_id`), `get_staging`,
`wait_staging` (`name`, `seq`, `timeout` in seconds), `destroy_staging`,
`list_stagings`, `get_staging_logs` (`name`, `seq`: a run's events, below). `get_staging` and `wait_staging` also answer `starts`: the
executions started for the current seq. Their result block, and each entry of
`list_stagings`, carries `expires_at` (below) and `iac` (`{binary, version}`
of the OpenTofu the run that produced it applied or destroyed with; `null`
where no IaC ran, absent in blocks of earlier milestones).
`EPIC_ID=mine ./scripts/stack-down.sh` removes the instance, its stagings and
its data directory. Without `EPIC_ID` the key is `local`; an `EPIC_ID` outside
`[a-z0-9][a-z0-9-]*` (40 characters at most) is stripped to those characters
and gets `_` and a hash of the whole ID appended, so distinct IDs never share a
key.

A stand started before milestone 5 keeps its old one-service configuration
(`stack-up` never rewrites `config.yaml`): recreate it with `stack-down.sh`
then `stack-up.sh` (same `EPIC_ID`).

### The stand's registry

`stack-up` also runs the stand's own OCI registry: the container
`sandcastle-registry-<key>` (`registry:2` pinned by digest, deletion
enabled, a free port, label `sandcastle-instance=<key>` and no
`sandcastle=<name>`, so no staging sees it), its storage the volume of the
same name. It prints `SANDCASTLE_REGISTRY_URL` (`http://<host:port>`); the
same `host:port` is in `$DATA/registry.addr`, where `serve`, `converge` and
`reconcile` read it. Another `stack-up` with the same `EPIC_ID` keeps the
registry and what it holds (a stopped one is started again); another
`EPIC_ID` has its own; `stack-down` removes only its own, with its storage.
A container or volume of that name not labelled `sandcastle-instance=<key>`
is someone else's: `stack-up` stops rather than adopt it, and
`registry.sh` refuses to read or change it.

```sh
EPIC_ID=mine ./scripts/registry.sh list                   # <repository>@sha256:<hex>, untagged ones too
EPIC_ID=mine ./scripts/registry.sh delete sha256:<hex>    # from every repository holding it
```

Every asset artifact sandcastle pushes is in the repository
`sandcastle/assets`, untagged, named only by its digest: `list` prints
`sandcastle/assets@sha256:<hex>`. Artifacts stay after a destroy (no sweeper
yet); `stack-down` removes them with the registry.

A successful build's recorded digest is authoritative, and only its digest
is looked up: nothing is ever taken from a tag or another artifact. When
the artifact a hit names is missing from the registry (deleted as above),
the next up that needs it (an update, or a create of any name reusing the
hit) claims the key again and builds and pushes it (the same files, the
same digest; `builds` shows it `built` by that seq) and goes on to `ready`.
A destroy whose bundle records a missing artifact cannot build it: it ends
`needs_attention` (a terminal status, like `failed` for `wait_staging`,
`list_stagings` and the staging limit), its `error.message` naming the
service, the digest and what to do: `create it again with page=<sha>` (the
commit its bundle records, so a branch moved since changes nothing), which
pushes the same artifact, `then destroy it`. Doing that leaves nothing
behind; the next command of any caller leaves `needs_attention`, and no
reconciler pass queues anything for such a staging (not even its expiry
destroy). A failed build and a claim of a dead execution are built again
as before.

### Assets: `build.output: assets`

A service whose config says `build: {dockerfile, target, output: assets}`
(the default `output` is `image`) is not made into an image: `buildx`
exports the files of the Dockerfile stage `target` (`--output
type=local`), and sandcastle pushes them as one OCI artifact (one gzipped
tar layer, the files sorted with fixed times and owners, so the same files
give the same digest) into the stand's registry. Its build index entry is
keyed like an image's but with the output kind `assets` (an image key is
unchanged), and its hit records the artifact's digest, written only after
the registry accepted the push; `builds` in the result shows it like an
image (`{digest, status: built|reused, log}`). Before apply, converge
pulls each artifact by its digest into `$DATA/work/<name>/assets/<svc>` and
passes that path to the stack as `assets{svc}`. The bundle's `bundle.json`
records the digests (`assets: {<svc>: "sha256:…"}`), never that path; a
destroy pulls them again by digest into its fresh directory
(`$DATA/work/<name>/destroy/assets/<svc>`), also after the staging's work
directory is gone.

The stack's `assets` input is a map from each asset service to a local
directory holding its files (`variable "assets" { type = map(string) }`). A
stack without asset services need not declare it: sandcastle passes
`assets` only when the config has an asset service. The Docker daemon may
run in a VM that cannot see this machine's paths, so the fixture module
copies the files into its container (`upload` blocks) rather than
bind-mounting them.

### An image-only stand

`SANDCASTLE_ASSETS=none EPIC_ID=mine ./scripts/stack-up.sh` starts a stand
without asset services: its `config.yaml` lists only `hello` and `world`, and
the fake GitHub serves the stack of milestone 7 (branch `milestone-7` of
`sandcastle-fixtures/infra`: no `assets` input) as that repository's `main`.
So a milestone-7 binary runs on it unchanged:
`SANDCASTLE_ASSETS=none SANDCASTLE_BIN="$(./scripts/build-milestone-7.sh)"
EPIC_ID=mine ./scripts/stack-up.sh` (commit 67e0fe5, built once into
`~/.cache/sandcastle/milestone-7-67e0fe5`, `SANDCASTLE_M7_DIR`). Like
`SANDCASTLE_IAC_VERSION`, it applies to a new stand and is kept (in
`$DATA/assets`).

### Milestone 8 -> this build

`SANDCASTLE_FIXTURES=milestone-8 EPIC_ID=mine ./scripts/stack-up.sh` starts
a stand whose fake GitHub serves, for each fixture repository whose `main`
milestone 9 changed (`infra`, `hello`, `page`), its branch `milestone-8` as
its `main` (the stack and the service modules alike: no migration job, no
`contains`). Like `SANDCASTLE_ASSETS` it applies to a new stand and is kept
(in `$DATA/fixtures-main`); not with `SANDCASTLE_ASSETS=none`.
`./scripts/build-milestone-8.sh` builds the sandcastle of milestone 8
(commit ee3a577) once into `~/.cache/sandcastle/milestone-8-ee3a577`
(`SANDCASTLE_M8_DIR`) and prints its binary. The recipe:

1. `SANDCASTLE_FIXTURES=milestone-8 SANDCASTLE_BIN="$(./scripts/build-milestone-8.sh)" EPIC_ID=mine ./scripts/stack-up.sh`;
2. create stagings with it (`create_staging`, `wait_staging`);
3. `EPIC_ID=mine ./scripts/restart-serve.sh` (no `SANDCASTLE_BIN`) restarts
   only `serve`, with this build, on the same data.

This build reads them (`get_staging_logs` of their seq answers an empty
list: the milestone-8 build wrote no events), updates them with the
milestone-8 stack (`phases.migrate` stays `null`: it declares no job) and
destroys them from their untouched milestone-8 bundles.

### Milestone 9 -> this build

`./scripts/build-milestone-9.sh` builds the sandcastle of milestone 9
(commit bf954f1) once into `~/.cache/sandcastle/milestone-9-bf954f1`
(`SANDCASTLE_M9_DIR`) and prints its binary. The stand is the default one
(no `SANDCASTLE_FIXTURES`); `SANDCASTLE_STAGINGS` (below) writes nothing
that build does not know. The recipe:

1. `M9="$(./scripts/build-milestone-9.sh)" && SANDCASTLE_BIN="$M9" EPIC_ID=mine ./scripts/stack-up.sh`
   (the `&&` starts nothing when the build fails: an empty `SANDCASTLE_BIN`
   would start this checkout's build);
2. create stagings with it (`create_staging`, `wait_staging`): ready ones, a
   failed one, one created three times quickly (seqs 1 and 2 superseded);
3. `EPIC_ID=mine ./scripts/restart-serve.sh` (no `SANDCASTLE_BIN`) restarts
   only `serve`, with this build, on the same data.

This build reads, waits on, updates and destroys them: `wait_staging` on
the superseded seqs 1 and 2 answers at once with `superseded_by` 2 and 3
(the journal's record), and the milestone-9 build failure (whose message
named its log's path) is answered without the path, its link still serving
the whole log.

### Milestone 10 -> this build

`./scripts/build-milestone-10.sh` builds the sandcastle of milestone 10
(commit 0263c9a) once into `~/.cache/sandcastle/milestone-10-0263c9a`
(`SANDCASTLE_M10_DIR`) and prints its binary. The recipe:

1. `M10="$(./scripts/build-milestone-10.sh)" && SANDCASTLE_BIN="$M10" EPIC_ID=mine ./scripts/stack-up.sh`;
2. create stagings with it (`create_staging`, `wait_staging`), e.g. one left
   `failed` by its expiry destroy (the `undestroyable` recipe under Expiry on
   the stand);
3. `EPIC_ID=mine ./scripts/restart-serve.sh` (no `SANDCASTLE_BIN`) restarts
   only `serve`, with this build, on the same data and the kept
   `SANDCASTLE_EXPIRY_RETRY`.

### The staging limit on the stand

`SANDCASTLE_STAGINGS` is the `limits.stagings` that `stack-up` writes into a
new `config.yaml`: a whole number (default `6`; `0` admits no new name) or
`none`, which writes no `stagings` key, so the stand has no limit.
`SANDCASTLE_STAGINGS=2 EPIC_ID=mine ./scripts/stack-up.sh` writes `limits:
{stagings: 2, ttl: 72h}`; `SANDCASTLE_STAGINGS=none` writes `limits: {ttl:
72h}`. On a running stand, `SANDCASTLE_STAGINGS=0 EPIC_ID=mine
./scripts/restart-serve.sh` (or `2`, or `none`) rewrites it in
`$DATA/config.yaml`, keeps the TTL, and restarts only `serve` onto it; it
applies to the next admission.

What the limit does: a create of a new name (no staging of that name, or a
`destroyed` one) is refused at admission when the stagings that count
already reach it; its receipt is `rejected` with the refusal
`<name> is a new staging and limits.stagings is 2: the stagings that count
toward it are alpha, beta` (`… is 0: none is admitted` at `0`), and nothing
else is written. Every staging not `destroyed` counts (`failed` ones too),
except while a destroy of it is admitted and not yet ended; a destroy that
ends `failed` takes the place again. An update (a create of a live name,
also one whose destroy is running, which it supersedes) and every destroy
are never refused by it. Two creates of new names racing for the last
place: exactly one is admitted.

- **2, one of them failed.** `SANDCASTLE_STAGINGS=2`; create `alpha`, and
  `beta` with `hello=broken-build` (it ends `failed`); a create of `gamma`
  is refused naming `alpha, beta`; updates of either run; `destroy_staging`
  of `beta` frees its place at once, and `gamma` is admitted.
- **A destroy held in progress.** `mkdir -p "$DATA/faults" && echo 'hold
  1' > "$DATA/faults/destroy"` before `destroy_staging`: the destroy waits
  inside its `tofu destroy` (`$DATA/faults/hits` names it) while its place
  is free; a create of the same name is an update and supersedes it, a new
  name may take the place. `rm "$DATA/faults/destroy.held"` lets it go on.
- **A destroy that fails** (the `undestroyable` stack, under Expiry on the
  stand below) keeps its staging, `failed`, counted again.
- **`0`** refuses every new name; updates and destroys work. **`none`** has
  no limit.

### The fixtures

Three services, each in its own fixture repository and deployed by its own
OpenTofu module, `deploy/` in that repository (config `module: deploy`): sandcastle
takes the module at the service's pinned SHA and lays it out at
`svc/<service>` beside the stack, which uses it as `../svc/<service>`. Each
image service's container answers `GET /health` with the commit SHA the
staging pinned for its service; every probe of the stack checks that the
answer contains it (`contains = var.refs.<svc>`), so `ready` means each
service runs the commit it was built for.

- `hello` (`sandcastle-fixtures/hello`), default `main` (it starts 3 s late,
  so a create is still converging a second after). Its URL (in `urls`,
  `http://…/`) answers the commit SHA on its first line, then `migrations:`
  and one line per migration applied, `<id> <time applied>` (UTC, to the
  second). Its history lives in the volume
  `sandcastle-<instance>.<name>-hello-history` (labelled like every resource
  of the staging), shared by the service and its two migration jobs, the
  containers `sandcastle-<instance>.<name>-hello-migrate-1` and `-2`
  (created by the stack, never started by apply; the stack's
  `sandcastle.migrate` lists them in order). Job N prints `migrate job N:
  start`, applies each migration of its own the history lacks
  (`001-create-greetings`, then `002-seed-greetings`, which takes 6 s) and
  records it with its time: a second run applies nothing. Branches with
  trees of their own: `feature`, `blue`; `broken-build` fails to build
  (after 40 lines of output); `migrate-fails` has a first migration that
  prints 40 lines and fails (so the second job never runs); `empty` is
  `main` plus an empty commit: the same tree under another SHA;
  `milestone-8` is the `main` of milestone 8 (no history, no job).
- `world` (`sandcastle-fixtures/world`), default `main`. Branches with trees
  of their own: `feature`, `red`, `green`, `yellow`; `apply-fails` fails on
  apply; `no-ref` answers its probe 200 with a text lacking its commit, so
  its staging fails `probe` after the probe deadline (2 minutes).
- `page` (`sandcastle-fixtures/page`), built as assets (`target: assets,
  output: assets`): a static page whose URL (in `urls`, `http://…/`) shows
  the ref it was built from ("Built from the ref main") and its stylesheet
  `page.css`. Branches with pages of their own: `feature`, `deleted` (kept
  for deleting its artifact, so `main` stays usable); `broken-build` fails
  to build; `milestone-8` is the `main` of milestone 8. One artifact may
  serve several commits (the build index is keyed by tree), so the module
  adds the commit from `refs`: it serves it at `/health`, which its probe
  checks.
- The stack (`sandcastle-fixtures/infra`, path `stack`), default `main`
  (`hello`, `world` and `page`; it declares `assets`, `hello`'s jobs as
  `migrate` and a `contains` in every probe); `milestone-8` holds the stack
  of milestone 8 (`migrate = []`, no `contains`).
  `undestroyable` holds a stack no staging can be destroyed (or created)
  from: it needs a variable sandcastle never passes. `one-service` holds the
  stack of milestone 4 (`hello` alone, no modules). `milestone-7` holds the
  stack of milestone 7 (no `assets` input), the `main` of an image-only stand.

### Builds and bundles on the stand

Below, `DATA` is the printed `SANDCASTLE_DATA_DIR`.

- **Built or reused.** `get_staging` and `wait_staging` show in the result's
  `builds`, per service, what this seq used: `{digest, status, log}`, where
  `digest` is the image (the Docker image id `sha256:…`; for an assets
  service the artifact's digest in the registry), `status` is `built`
  (this seq built it; a later start of the same seq still says so) or
  `reused` (taken from the build index), and `log` is the path of its build
  log when built (else `null`). The top-level `digest` stays `null`.
- **The build index**: `$DATA/store/builds/<key>`, one per build key (a hash
  of the context's git tree, the Dockerfile, target, build arguments, output
  kind and `buildx version`; no commit, no service name). It holds
  `{"claim": {execution, attempt, name, seq}}` while a build runs, then
  `{"hit": {image, log, attempt, name, seq}}`; a failed build leaves
  `{"failed": {attempt, log}}`, which the next create claims and builds again.
  Build images are tagged `sandcastle-build:<instance>.<attempt>`.
- **Build logs**: `$DATA/logs/build-<key>-<attempt>.log`, one per build
  attempt, holding the `buildx` output: `ls "$DATA"/logs/build-<key>-*` lists
  the builds of one key.
- **Waiting on a claim.** An execution that needs a key another live
  execution claimed waits for it and says so once in its converge log:
  `grep 'waiting for build' "$DATA"/logs/converge-<name>-*.log` shows
  `converge <name>: waiting for build <key>, claimed by execution <id>
  (attempt <attempt>)`. A claim whose execution is dead is taken over and
  built again.
- **Bundles**: `$DATA/store/bundles/<name>/<digest>`: the keys under a
  staging's name are its bundles. A bundle is a gzipped tar (`tar -tzf`):
  `bundle.json` (the tfvars, the IaC binary and version and, with asset
  services, their artifact digests as `assets`), `stack/` (the
  stack's files as applied) and `svc/<service>/` (the modules). The journal
  `$DATA/store/journal/<name>` names them in `bundles: {last_good, pending}`.
  Destroy removes them by renaming the directory to
  `$DATA/store/bundles/<name>.deleting` and removing that; one left by a cut
  destroy is removed when the destroy resumes.
  Destroy runs the pending bundle, else the last good one, unpacked into a
  fresh directory, with the IaC version it names; it reads no branch and no
  working directory.
- **The rest of a staging**: OpenTofu state in `$DATA/state/<name>/`, its
  working directory (checkouts, the stack it was applied from) in
  `$DATA/work/<name>/`, receipts in `$DATA/store/receipts/<request-id>`,
  converge logs in `$DATA/logs/converge-<name>-<seq>-<execution>.log`. After
  `destroyed` there is no labelled container, no state, no working directory
  and no bundle of the staging; its journal, its receipts and the build index
  stay.

### Expiry on the stand

Every staging expires one TTL (`limits.ttl` of `config.yaml`: `72h`, `90s`,
`2m`; units `s`, `m`, `h`, `d`) after its last admitted create:
`get_staging`, `wait_staging` and `list_stagings` show it as `expires_at`
(ISO 8601 UTC, milliseconds), `null` once destroyed. A create that updates a
staging moves it later; a destroy leaves it. Below, `DATA` is the printed
`SANDCASTLE_DATA_DIR`.

- **A short TTL.** `SANDCASTLE_TTL=90s SANDCASTLE_RECONCILE_EVERY=3
  SANDCASTLE_EXPIRY_RETRY=5 EPIC_ID=mine ./scripts/stack-up.sh` starts a stand whose `config.yaml` says `limits:
  {stagings: 6, ttl: 90s}` (default `72h`; `stagings` from
  `SANDCASTLE_STAGINGS`, above). `stack-up` writes `config.yaml`
  only when there is none.
- **Expired, destroyed with no call.** A pass (`serve`'s tick, or
  `./scripts/reconcile.sh`) queues the destroy of every staging that is not
  destroyed and whose `expires_at` has passed, also one whose create still
  converges (the create is superseded, as by any newer command): a command
  like any other (a receipt, a new seq, the normal destroy path;
  `wait_staging` on that seq sees it), once per expiry. Its receipt
  `$DATA/store/receipts/expire+<name>+<ms>` (`<ms>`: the expiry in
  milliseconds since the epoch; `+` is outside the request id syntax, so no
  caller's request id takes its place) names `sandcastle` as `actor`, `reconciler`
  as `surface` and the expiry it was queued for as `expiry` (a pass writes it
  back if a milestone-5 execution, settling the receipt with its own schema
  after an upgrade, dropped it). The pass that
  queued it prints `expired <name> at <expires_at>: queued destroy, receipt
  <id>`; a later pass, a concurrent one or another `serve` queues nothing
  more for that attempt.
- **A failed expiry destroy is retried.** While that destroy (the
  reconciler's own) is still the staging's desired command and ended
  `failed`, the first pass at or after min(base·2^k, 6 h) from the end of
  attempt k (its `finished` event; the `issued_at` of its receipt for a
  result written before milestone 9) queues attempt k+1: its own receipt
  `expire+<name>+<ms>+<k+1>`, seq, events and logs, until one ends
  `destroyed` (which purges them all, as every destroy does). The base is
  `SANDCASTLE_EXPIRY_RETRY` (below). A retry enters the journal only while
  the attempt it retries is still the desired command and the expiry
  unchanged, else it is `rejected` (`the failed expiry destroy <id> of
  <name> is no longer its desired command: …`): a create or a destroy of a
  user ends the retries. One that ended `needs_attention` is not retried,
  and an expiry receipt written before the staging reached
  `needs_attention` is rejected (`<name> needs attention (seq <n>): …`). A
  staging left `failed` by the expiry destroy of milestones 9–10
  (`expire+<name>+<ms>`, attempt 0) is retried by this build.
- **The retry base.** `SANDCASTLE_EXPIRY_RETRY` (whole seconds, from 1) is
  the base of the interval at which a pass queues a failed expiry destroy
  again (`serve`'s and `sandcastle reconcile`'s own default: 300). `stack-up`
  hands it to the `serve` it starts (a new stand: 5) and keeps it in
  `$DATA/expiry-retry`; unset, a later start keeps it, a `serve` already
  running keeps its own, and `SANDCASTLE_EXPIRY_RETRY=3600 EPIC_ID=mine
  ./scripts/restart-serve.sh` switches it. `./scripts/reconcile.sh` runs its
  pass with the kept base, so a manual pass and `serve`'s tick agree.
  `stack-up` prints it as `SANDCASTLE_EXPIRY_RETRY`. A long base keeps a
  test or QA whose expiry destroy fails for another reason free of retries.
  It is an environment variable: a binary of milestones 5–10
  (`SANDCASTLE_BIN`) starts as before and ignores it.
- **Never by a stale expiry.** The destroy enters the journal only while the
  journal still holds the expiry it was queued for. One whose pass stopped
  before the journal and that is resumed after a create moved the expiry is
  `rejected` with the refusal `the expiry <old> of <name> changed:
  expires_at is now <new>`; one that entered the journal before the create
  is settled `superseded` on its seq. A create while an expiry destroy runs
  wins, as any newer command does.
- **A new TTL** applies to the next create, never to a staging already live:
  `SANDCASTLE_TTL=2m EPIC_ID=mine ./scripts/restart-serve.sh` rewrites
  `limits.ttl` in `$DATA/config.yaml` and restarts only `serve` on the same
  data and instance key (stagings, the fake GitHub and running converges
  stay; the new `serve` answers at a new address, printed again).
  `stack-down` is what removes the data.
- **An expiry destroy that fails, reproducibly.** The `undestroyable` stack
  needs `TF_VAR_undestroyable` on apply and on destroy; every converge reads
  `config.yaml` (its `env`) when it starts, and destroy runs the recorded
  bundle whatever became of the branch. Add the variable with
  `sed -i 's/^env:$/env:\n  TF_VAR_undestroyable: "yes"/' "$DATA/config.yaml"`,
  move the stack's `main` to `undestroyable` (see moving a fixture branch,
  below), create the staging and wait for `ready`; then remove it with
  `sed -i '/TF_VAR_undestroyable/d' "$DATA/config.yaml"` before the staging
  expires: its expiry destroy ends `failed` and is retried at the growing
  interval, each attempt failing, until the variable is back: the next
  attempt ends `destroyed`. A create meanwhile (the stack's `main` moved
  back, the variable still gone) ends the retries and lives on with a new
  expiry.
- **Milestone 6 to this build.** `./scripts/build-milestone-6.sh` builds
  the sandcastle of milestone 6 (commit c35601d) the same way, into
  `~/.cache/sandcastle/milestone-6-c35601d` (`SANDCASTLE_M6_DIR`); both
  scripts run `scripts/build-commit.sh <commit> <dir>`. A staging it
  created (its bundle records `tofu 1.13.11`) is destroyed by this build
  with `tofu 1.13.11`, whatever `iac` says then.
- **Milestone 5 to this build.** `./scripts/build-milestone-5.sh` builds the
  sandcastle of milestone 5 (commit 81196e0) outside this checkout, once,
  into `~/.cache/sandcastle/milestone-5-81196e0` (`SANDCASTLE_M5_DIR`), and
  prints its binary. `SANDCASTLE_BIN="$(./scripts/build-milestone-5.sh)"
  SANDCASTLE_TTL=3m EPIC_ID=mine ./scripts/stack-up.sh` starts a stand on it
  (`SANDCASTLE_BIN`, an absolute path, is the binary `stack-up`,
  `restart-serve.sh` and `reconcile.sh` run); create a staging (twice, say),
  then `EPIC_ID=mine ./scripts/restart-serve.sh` (no `SANDCASTLE_BIN`) swaps
  its `serve` for this build on the same data. A journal written before
  milestone 6 gets its expiry once, when this build first reads it: the
  `issued_at` of the receipt of its last admitted create plus `limits.ttl`,
  else (a milestone-1 journal, or no receipt names a create) the time of that
  first read plus the TTL. It is then expired and destroyed like any other,
  nothing of it left behind.

### IaC versions on the stand

The stand's `config.yaml` says `iac: {binary: "tofu", version: "1.13.11"}`
(the stand's own `tofu`) unless `SANDCASTLE_IAC_VERSION` chose another
version (`none`: no `iac` key) for a new config. Releases come from the
stand's release source. Below, `DATA` is the printed `SANDCASTLE_DATA_DIR`.

- **Which binary runs.** An apply runs the `iac` of `config.yaml` as it
  reads it when that apply starts (a change on a running stand applies to
  the next create, also one a running converge carries on to); a destroy
  runs the binary and version recorded in the staging's bundle, whatever
  the config says now (and whether it is valid); a staging of milestone 4
  (no bundle) is destroyed with the default binary. No `iac` (or no
  `version`), or the default binary's own version, runs the default binary
  (`SANDCASTLE_TOFU`, the stand's mise `tofu` 1.13.11 unless `stack-up` is
  given another absolute path in it) and asks the release
  source nothing. `iac.binary` is only `tofu`, `iac.version` a release
  version (`X.Y.Z`, optionally `-prerelease` of `[0-9A-Za-z.]`): anything
  else fails the create applying it with an error naming the key, and
  `serve` refuses to start with it (so `stack-up` and `restart-serve.sh`
  fail naming it); destroys, reconciler passes and `scripts/reconcile.sh`
  go on.
- **The IaC cache**: `$DATA/iac-cache/<version>/` holds `tofu` and
  `tofu.sha256` (the SHA-256 of that binary). A version not there is
  downloaded from the release source: `tofu_<V>_SHA256SUMS` and the archive
  of this platform (`tofu_<V>_linux_arm64.tar.gz` here), the archive checked
  against its sums entry before anything of it is unpacked, then only its
  `tofu` unpacked into a private `$DATA/iac-cache/.tmp-<V>-<pid>-<n>` and
  published by one rename (two converges downloading one version at once
  both end with the published one; a download killed midway leaves only
  its private directory, swept by the next download). A cached binary is
  checked against its record before every `tofu` it spawns (also `version`),
  so bytes changed after an `init` fail the next subcommand. A download that fails
  (`could not be reached`, an HTTP error, no sums entry, `checksum
  mismatch`) or a `corrupted` cached binary fails the apply or destroy with
  an error naming `tofu <V>` and the cause; nothing runs, nothing is
  published and no other version is used. Removing `$DATA/iac-cache`
  empties the cache. A download has 15 s to connect and 10 minutes in all
  (checked between reads; a stalled read is cut within a minute).
- **What a run used.** The result's `iac` (set once a `tofu` of that
  command is spawned, also when it then fails: a create or destroy that
  failed before, e.g. for want of its version, says `null`), the bundle's `bundle.json` (`iac`, binary
  always `tofu` whatever the executable's file name; a milestone-6 bundle
  naming the default binary's file name is read as `tofu`), and the
  converge log: `converge <name>: apply with tofu <V>:
  the default binary <path>`, `…: cached <path>, verified` or `…:
  downloaded <url>, archive SHA-256 <hex> verified against its SHA256SUMS
  entry; cached <path>` (the same with `destroy`), and `iac: running <path>
  <subcommand>` for every `tofu` it spawns.

- **Changing `iac` on a running stand.** `SANDCASTLE_IAC_VERSION=1.12.13
  EPIC_ID=mine ./scripts/set-iac.sh` rewrites the `iac` line of
  `$DATA/config.yaml` (`SANDCASTLE_IAC_BINARY`, default `tofu`;
  `SANDCASTLE_IAC_VERSION=none` removes the key) without a restart. It
  checks no version or binary, so a bad value can be written on purpose; it
  refuses only a quote, backslash or control character (a newline too) and
  leaves the config as it was when it cannot read or write it.
  `restart-serve.sh` takes the same variables. The next create applies with
  it; live stagings keep the version they were applied with until they are
  created again or destroyed.
- **The release source** is chosen when `serve` starts by
  `SANDCASTLE_RELEASE_SOURCE`: `public` (default, the OpenTofu releases on
  GitHub), `fake` (the stand's fake release server), `unreachable`
  (`http://127.0.0.1:1`, refused) or one line of an http(s) URL with a host.
  It is kept in `$DATA/release-source` and handed to `serve`, the converges
  it starts and `scripts/reconcile.sh` as `SANDCASTLE_IAC_RELEASES`
  (sandcastle's `--iac-releases`). `serve` keeps its value in
  `$DATA/iac-releases`, which every process of the instance reads when it
  uses the source, so a converge that outlives a restart of `serve` follows a
  switch. `stack-up` prints it as `SANDCASTLE_RELEASE_SOURCE`. When it finds
  the fake release server dead it starts it again (on a new port) and, if
  the source is `fake`, restarts `serve` onto it.
  `SANDCASTLE_RELEASE_SOURCE=unreachable EPIC_ID=mine
  ./scripts/restart-serve.sh` switches it; restarting without the variable
  keeps it. Stagings, data and the fake release server with its counts stay.
- **The fake release server** (`sandcastle fake-releases`, printed as
  `SANDCASTLE_RELEASES_URL`, keyed like the rest of the stand, stopped by
  `stack-down`) serves `/v<V>/<file>` as the public releases lay them out:
  the synthetic `9.9.8-synthetic` (archive matching its sums) and
  `9.9.9-mismatch` (archive not matching), written into `$DATA/releases/`,
  and the real assets under `SANDCASTLE_TOFU_RELEASES_DIR` (default
  `~/.cache/sandcastle/tofu-releases`), which
  `./scripts/fetch-tofu-release.sh 1.12.13` fills once from the public
  release, checked and published atomically (a directory lacking either
  file is fetched again, and one it cannot replace is an error); concurrent
  runs wait on a lock (`.fetch.lock` in that directory) and fetch it once.
  `SANDCASTLE_FETCH_FROM` fetches from another source (a mirror). `GET /counts` answers the
  requests it received per version, whatever it answered, e.g. `{"1.12.13": 2}`.

### Migrations, events and logs on the stand

- **Migrations.** After every successful apply of a create (an update too,
  also when nothing changed), converge runs the jobs the stack's
  `sandcastle.migrate` lists, in order, each waited for, then probes. A job
  that fails ends the run `failed` with `error.step` `migrate`; the jobs
  after it do not run. `phases.migrate` is their time, `null` when the stack
  declares none. Locally a job is the container of that name carrying both
  labels of the staging (`sandcastle=<name>`, `sandcastle-instance=<key>`);
  a name with no such container fails the run at `migrate`. It runs in the
  Docker daemon, so it outlives a killed converge: the next execution first
  waits for every job of the list it finds running (also before its apply,
  which would replace the container), then runs the list again from the
  first. A destroy runs no job; the job containers and the history volume go
  with the staging (teardown verification looks for labelled volumes too).
- **Events.** Each seq of a staging keeps its events in the Store,
  `events/<name>/<seq>`, appended as the run goes: `start` (each start of
  the seq, with its execution), `step-started` and `step-finished` (with
  `seconds` and `outcome`), `build` (each service `built` or `reused`, its
  digest), `iac` (binary and version), `job-running` and `job-waited` (a job
  found running and waited for), `job-started` and `job-finished` (`exit`,
  `outcome`), `probe` (URL, `outcome`, last status), `failed` (the failure:
  `step`, `message`, `excerpt`, `links`), `finished` (the terminal status)
  or `superseded` (`by`). Each has `at` (ISO 8601 UTC). The bound: at most
  200 events per seq (past it the oldest event that is neither `failed` nor
  `finished` is dropped and counted in `dropped`) and 8192 bytes per
  excerpt (its end; a failure's `excerpt` is bounded the same way).
  `get_staging_logs` (`name`, `seq`, default the current one) answers
  `{name, seq, events, dropped, error}` (`error` for a failed run). It
  refuses a name with no staging, a seq never issued (0 or above the
  current one), a `destroyed` staging and a seq of a life a destroy ended; a
  seq whose run wrote nothing (one of milestone 8) answers an empty list.
- **Full logs and links.** The whole output of a tool that failed (a
  build, `tofu`, a migration job, a probe's attempts and last answer) is
  kept in the Store, `logs/<name>/<seq>-<log>`, and the failure's `links`
  (in `get_staging`, `wait_staging` and `get_staging_logs`) point at it:
  `http://<the address you called>/v1/logs/<name>/<seq>/<log>`. It answers
  plain text only with the bearer token in the header, as `/mcp` does (401
  without; a token in the URL is never accepted), 404 for anything else:
  `curl -H "Authorization: Bearer $SANDCASTLE_TOKEN" <link>`; in a browser,
  through an extension or a proxy that sets that header.
- **Failures as answers.** Every refusal of a tool (an unknown staging, a
  malformed name, request id or override, an unknown ref, a seq never
  issued or of a life a destroy ended, the staging limit) and every failure
  to serve a call is a tool result with `isError: true` and the message;
  arguments that do not decode (a `seq` given as a string) too. A refused
  create or destroy with a request id answers the same refusal to every
  retry of that id. A missing token is still HTTP 401 and a body that is
  not JSON a JSON-RPC parse error. Failure messages name no local path:
  the links lead to the logs (a message an earlier build recorded with its
  build log's path is answered without it).
- **`wait_staging` on a seq.** A seq never issued (0, or above the current
  one) is refused at once, and so is a seq of a life a destroy ended (also
  the destroy's own seq once the name was created again). The current seq
  is waited on until it is terminal (`destroyed` included) or the timeout.
  An older seq answers at once with its own outcome: `superseded_by` the
  seq the journal records as its replacement (its `result.status`
  `converging`: it never ended), else the terminal status and `error` its
  `finished`/`failed` events record; its `result` carries that seq, that
  status and that error only (no composition, urls or builds: the journal
  keeps the current seq's block only). A seq whose outcome neither records
  (one of milestone 8) is refused, saying so.
- **Destroy.** Events and logs stay until a destroy ends `destroyed`; a
  destroy superseded by a newer command removes none. The write of
  `destroyed` records the last seq of that life in the journal
  (`destroyed_seq`): from then on its seqs are refused and their links
  answer 404, whatever is still stored, also after a new create of the
  name. Their records are then removed seq by seq; a removal cut short is
  finished by the next execution or reconciler pass of that name.

### Recovery on the stand

Nothing has to act after a crash: a reconciler pass resumes commands stuck
between their receipt and the journal, and starts an execution for every
staging whose converge died, from the refs pinned at admission (never
resolved again). A seq whose third start died ends `failed` ("crashed
repeatedly"); a new command on it counts from 1 again. Below, `DATA` is the
printed `SANDCASTLE_DATA_DIR`.

- **The tick.** `serve` runs a pass at its start and then every
  `SANDCASTLE_RECONCILE_EVERY` seconds (`stack-up` default: 3; `serve`'s own
  default: 300). `SANDCASTLE_RECONCILE_EVERY=3600 EPIC_ID=mine
  ./scripts/stack-up.sh` starts a long-tick stand. A new value applies only
  when `serve` starts again: a `serve` already running keeps its tick.
- **One pass on demand.** `EPIC_ID=mine ./scripts/reconcile.sh` runs
  `sandcastle reconcile` against the stand's data, with the `tofu` and
  `buildx` paths a converge needs, so what it starts reaches `ready`. It
  prints `started <name> seq <seq> start <n>` for each execution it started
  (and `resumed receipt …` lines, and `expired <name> at <expires_at>: queued
  destroy, receipt <id>` for each expired staging it queued), or `started
  nothing`.
- **A killed `serve`** (`kill -KILL "$(cat "$DATA/serve.pid")"`) comes back by
  running `stack-up` again with the same `EPIC_ID`: it starts `serve` on the
  same data, and the pass at its start resumes what was stuck. Running
  executions are separate processes and go on.
- **A converge's process group.** Each converge leads its own process group
  (its pid is the group's id); its `tofu` and `buildx` run inside it.
  `pgrep -f "converge --data-dir $DATA .*--name demo"` finds the one of
  staging `demo`; `kill -KILL -- -<pid>` kills the whole group.
- **Moving a fixture branch.** The fake GitHub serves the git repositories
  under the data directory (recreated from `fixtures/github` when it
  starts). With `G="git --git-dir=$DATA/github/sandcastle-fixtures/infra/.git"`
  and `OLD="$($G rev-parse main)"` noted first,
  `$G update-ref refs/heads/main "$($G rev-parse undestroyable)"` moves the
  stack's `main` to the undestroyable stack, and
  `$G update-ref refs/heads/main "$OLD"` moves it back. `git branch -f`
  refuses the checked-out `main`; `update-ref refs/heads/<branch> <sha>`
  works for any branch.
  `$G branch <new> main` adds a branch, `$G branch -D <name>` removes one
  (the same with `hello` or `world` in the path).
- **Kill points** (debug builds only, as the binary `stack-up` builds).
  `mkdir -p "$DATA/faults" && echo 'kill 1' > "$DATA/faults/<point>"` makes
  the next process reaching `<point>` die (`kill N`: the next N); a converge
  dies with its whole process group, `serve` and `sandcastle reconcile` die
  alone. `echo 'hold 1' > "$DATA/faults/<point>"` makes it wait there
  instead, until `rm "$DATA/faults/<point>.held"` releases it (or its group
  is killed). Each hit appends `<point> <pid> [<child pid>]` to
  `$DATA/faults/hits`. Points: `after-receipt` (a create or destroy right
  after its receipt is written), `receipt-journal` (admission decided, the
  journal not yet written), `journal-receipt` (the journal written, the
  receipt not yet settled), `reserve-spawn` (a start reserved in the journal,
  its process not yet spawned), `claim-build` (a build key claimed in the
  build index, its build not yet submitted: a converge killed there leaves a
  claim of a dead execution, which the next start needing the key takes
  over), `build` (while `buildx` builds), `apply`
  (while `tofu apply` runs), `migrate` (a migration job started and
  running, not yet waited for: hit once per job, so with `hold 2` the
  second hit is the second job; a converge killed there leaves the job
  running, and the next start waits for it), `probe` (before the probes),
  `purge` (a destroy's `destroyed` written, the removal of its events and
  logs not started: the next execution or pass finishes it), `finished` (a
  converge's terminal result written, its `finished` event not yet),
  `crashed` (a reconciler pass's failure after three dead starts written,
  its events not yet: in both cases the next pass, or the next execution of
  the staging, appends them), `destroy` (while
  the `tofu` destroy of a staging runs; a converge held there goes on with
  the destroy when released), `download` (an OpenTofu release download in
  flight: its archive requested, not yet read; a converge killed there
  publishes nothing, and the reconciler's next start downloads again),
  `exported` (an asset build's files exported, their push not started),
  `pushed` (the registry accepted the asset artifact, its hit not yet
  written: the start that takes the claim over builds and pushes the same
  files again, the same artifact), `pull` (an asset artifact half unpacked,
  before apply or in a destroy: the next start pulls it whole into a fresh
  directory). After each the reconciler's next start recovers with one
  artifact per build key. A release build
  ignores all of this: `./scripts/check-release-kill-points.sh` builds one and
  shows it contains no kill-point code.

License: [Apache-2.0](LICENSE).
