# Sandcastle — Product Requirements

Status: draft 2, decision-complete · Owner: umum-ai · License: Apache-2.0

This document is the goal of the build. Every decision needed to build the
product is taken here; §17 lists the facts checked before the build and the
decisions they settled.

## 1. Problem

A product that lives in several repositories (an API, a web front end, a worker,
an infrastructure repository) cannot be tried out from one pull request. To test
"the API from PR #76 with the web app from main and the worker from PR #66" a
person or an AI coding agent needs a real environment: images built from those
exact commits, infrastructure applied, the database migrated, health checked,
and the whole thing torn down when nobody needs it any more.

- Hosted preview platforms (Bunnyshell, Release, Signadot, Shipyard, Northflank,
  Qovery) are paid, mostly Kubernetes-only, and keep you on their infrastructure.
- Open-source preview tools (PullPreview, Preevy, Coolify, Dokploy, Okteto,
  Argo CD's PR generator) handle one repository, a VM, or a Kubernetes cluster;
  none composes several repositories by ref.
- IaC pull-request tools (Atlantis, Digger) apply Terraform but do not build,
  compose, migrate, probe or expire anything.
- Gluing it together on GitHub Actions burns the private-repo minutes of the
  Free plan within days once agents use it.

## 2. Goals

1. Create, update and destroy an ephemeral staging composed of chosen refs of
   several repositories, through one API reachable as MCP, CLI and GitHub
   comments.
2. AI agents are first-class: an agent talks to sandcastle directly over MCP,
   gets the result and, when something fails, the failure itself (which step,
   the error, log excerpts, links) — with no GitHub round trip.
3. Survive crashes and upgrades of the tool in the middle of a deploy with no
   manual lock clearing.
4. Different stagings run in parallel; commands for one staging serialize and the
   latest wins.
5. Spend no GitHub Actions minutes of the adopting project; build only what
   changed.
6. Self-hosted: each project runs its own instance in its own cloud account.
7. Cloud-agnostic core: the cloud is an adapter. Google Cloud is the first
   adapter; others (e.g. AWS) can be added without touching the core.
8. Replace Digger-style plan/apply for long-lived infrastructure roots, so a
   project needs one tool.

## 3. Non-goals

- A PaaS, a web dashboard, a database service or a secrets manager.
- Runtimes inside the tool: what a staging consists of is the adopter's OpenTofu
  stack.
- Production deployment, or promoting staging artifacts to production.
- Cloud adapters other than Google Cloud and the local test adapter.
- Maintaining Terraform support beyond letting it be selected (§12).

## 4. Users

- **Agent** — creates a staging over MCP, waits for it, tests against its URLs,
  reads failures, destroys it or leaves it to the TTL.
- **Developer** — the same from a GitHub comment or the CLI.
- **Approver** (a human) — approves changes to privileged infrastructure code and
  to the configuration.
- **Operator** — installs an instance once, then changes behaviour only through
  the config file in git.

## 5. Product shape

- Public repository `umum-ai/sandcastle`, Apache-2.0, written in Rust.
- One binary `sandcastle`: `serve` (API + MCP + GitHub webhooks), `converge`
  (the deploy executor), `reconcile` (one reconciler pass), and the CLI
  subcommands.
- The repository's CI publishes release binaries (macOS arm64, Linux x86_64,
  Linux arm64) and a public multi-arch image `ghcr.io/umum-ai/sandcastle`.
- An instance = the image deployed into the adopter's cloud by the bootstrap
  module of the chosen adapter (`bootstrap/gcp`), plus the adopter's own GitHub
  App. A human applies the bootstrap once; sandcastle never manages its own
  infrastructure.

## 6. Interfaces

All three surfaces call the same core operations with the same authorization;
there is no behaviour available in one and missing in another, except approvals
(humans only, §11.1).

### 6.1 Core operations

| Operation | Input | Output |
|---|---|---|
| create | name (optional with a basis), composition overrides (`svc → ref`), optional basis (`owner/repo#N`), optional request id | staging handle (name, seq) |
| destroy | name, optional basis (`owner/repo#N`), optional request id | handle |
| get | name | state, result block, current step, last error |
| wait | name, seq, timeout ≤ 15 min | the state once terminal or at timeout |
| logs | name, seq | structured events and failure excerpts, links to full logs |
| list | — | live stagings |
| approve | approval id | (approvers only) |
| approve-config | config id | (approvers only) |
| unlock | name, lock id | the seq that goes on and the lock released (approvers only) |
| apply-root | plan-set id | (approvers only, §14) |
| unlock-root | the root's repository and name, optional request id | the root released (approvers only, §14) |

`ref` is `#<PR>`, a branch or a commit SHA. Not provided on purpose: cancel
(destroy or a new create), recreate (destroy + create), database reset.

**Composition resolution**, per service, fixed order: explicit override > open
PRs linked to the basis (newest per repository) > a branch named like the basis
PR's branch > the default branch. Without a basis only overrides and default
branches apply. Refs resolve to commit SHAs once, at admission. Fork PRs are
refused; ambiguity is an error.

**Request ids**: a request id is `[A-Za-z0-9][A-Za-z0-9._-]{0,127}`; any
other is refused with `invalid_request_id`. Without one the server makes one;
a handle answers the request id its command was recorded under (given or
made), a refusal answers as any refusal, without it. The same request id sent
again by its actor with the same command (operation, name, overrides, basis) answers
what the first one answered (the handle, or the refusal at admission),
whatever happened to the staging since: nothing new is admitted. The same
request id with another command is refused with `request_id_reused` and
changes nothing. Receipts are one namespace and record the actor; what another
actor gets for a used id with the same command is not settled yet.

**A superseded seq**: `wait` on a seq that a newer command superseded answers
at once, as a normal result (not an error): the result block (§6.6) holding
only name, that seq, the status `superseded` and `superseded_by`, the seq whose
admission superseded it (the next admitted seq of the name); its other fields
are empty or null. The status is never stored and never answered by `get` or
`list`.

**A staging that needs attention** (`needs_attention`, §10) is answered by
`get`, `wait` and `list` with its `attention` (§6.6); `wait` ends on it at
once, as on `awaiting_approval`. `unlock <name> <lock-id>` (REST, the CLI and
by comment, never MCP, approvers only) answers `{name, seq, lock: {id, holder}}`, the seq
that goes on. It is refused, changing nothing and launching nothing, with
`not_approver`; `not_found` (no such staging); `not_waiting_on_lock` (the
staging's latest seq is not in `needs_attention` for a lock); `wrong_lock` (the
id is not the one that seq names); `stale_lock` (the record now on the state
is gone, or has another id or generation, a replacement with the same id
included: the backend is read at each call). Any other new command on a
staging in `needs_attention` is refused `approver_required` unless its actor
is an approver (§10).

**Basis**: an issue or pull request `owner/repo#N`, named by a command's
comment (§6.5) or given to create or destroy over MCP, REST or the CLI, where
the command is then the same as by comment on it. A malformed one is refused
`invalid_basis`, one GitHub shows no issue or PR for `unknown_basis`, a fork's
PR `fork_pr`; nothing changes. Being in `allow` is enough to use one: no
permission on its repository is checked. A command with a basis writes one
comment on it (§6.5); a command without one writes none.

**Names**: lowercase `[a-z][a-z0-9-]*`, 2–29 characters. Without a name, the
basis gives one (`<repo>-<number>`). A name with a basis is bound to that basis
until it is destroyed (an expiry's `down` included); another basis cannot
address it (`bound_elsewhere`). A command without a basis may still update or
destroy it, which keeps its basis; a command with a basis may update or destroy
a staging created without one, which stays unbound.

### 6.2 REST API

`/v1/stagings`, `/v1/stagings/{name}`, `/v1/stagings/{name}/wait`,
`/v1/stagings/{name}/logs`, `/v1/stagings/{name}/unlock/{lock}`,
`/v1/approvals/{id}`, `/v1/config`, `/v1/config/{id}` and the calls of the
long-lived roots (§14), JSON over HTTPS, plus `/v1/health` and the OAuth
endpoints (§11.2); every call: [rest](rest.md#calls). Requests carry
`Authorization: Bearer <sandcastle token>` and an optional `Idempotency-Key`.

### 6.3 MCP server

A remote MCP server on the same service: protocol version 2026-07-28 (with the
SDK's compatibility for 2025-11-25 clients), streamable HTTP at `/mcp`, built on
`rmcp` mounted into the axum router.

- **Tools**: `create_staging`, `destroy_staging`, `get_staging`,
  `wait_staging`, `get_staging_logs`, `list_stagings` — the core operations
  except the approver-only ones.
- **Skills**: the server implements the official skills extension
  `io.modelcontextprotocol/skills` (SEP-2640): it declares the extension in
  `server/discover`, answers `skills/list` and `skills/get`, and serves each
  skill file as a resource `skill://<skill>/<file>` in the Agent Skills format
  (`SKILL.md`). Served skills: `use-sandcastle` (request, wait, read results,
  react to each failure kind, clean up) and `adopt-sandcastle` (§15). Client
  support for the extension is still thin, so the same guidance is condensed
  into the server's `instructions`, and the skill directories ship under
  `skills/` in the repository. If `rmcp` lacks the extension's methods, the
  server implements them itself (two methods over resources).
- Failures come back in the tool result: the step, the error, the last lines of
  the failing tool (build, tofu, migration, probe), and links.
- Authorization: §11.2.

### 6.4 CLI

`sandcastle create|destroy|status|wait|logs|list|config|approve|approve-config|unlock`
and, for the long-lived roots (§14), `roots|apply|unlock-root|drift-plan`,
against an instance URL; `sandcastle login` obtains a token (browser flow, or
exchange of `gh auth token` with `--github-token`) and stores it per instance;
`SANDCASTLE_TOKEN` overrides. Plus `sandcastle validate --config <file>
--checkout <owner>/<repo>=<dir> …` (config, trust rules, stack contract —
offline: no instance, token, network or Store; every problem in one run, a
trust refusal in the words a create gets at `trust`)
and `sandcastle serve|converge|reconcile` for the service itself.

### 6.5 GitHub App

Comments of their own on an issue or PR, starting with `sandcastle`:
`sandcastle create [name] [svc=ref …]`, `destroy`, `status`, `list`, `approve
<id>`, `approve-config <id>`, `unlock <name> <lock-id>`, `apply <plan-set-id>`,
`unlock-root <owner/repo> <root>`.
The issue or PR is the basis. Each command gets one reply comment, edited in
place, ending with the result block; a `create` or `destroy` is admitted under
the comment's id as its request id, and its reply is edited as its seq moves on
(`awaiting_approval`, `needs_attention`) until it shows the seq's result (`ready`,
`failed`, `destroyed`, or `superseded` when a newer seq came before it ended),
never edited again after (docs/github.md). A create, update or destroy given
over MCP, REST or the CLI with a basis also writes one comment on the basis,
showing its seq and edited the same way until it shows the seq's end; a
command without a basis, or refused, writes none.
Built (milestones 32, 33, 35): `create`, `destroy`, `status` and `list`
on issues and pull requests, the issue or PR the basis, a staging bound to it
until destroyed (`bound_elsewhere` from any other issue or PR); a fork's PR
answers every command `fork_pr`; a basis composes each service not
overridden from the newest open PR of its repository linked to the basis, else
(a PR basis) its repository's branch named like the PR's head branch, else
its default branch (§6.1; milestone 44), resolved at admission, the stack on
its default branch; a ref `#<PR>` (`svc=#N`, an explicit override only) on
every surface, resolved at admission to the PR's last head commit whatever its
state, its head branch deleted too (milestone 45), a fork's PR refused
`fork_pr` and a number of no PR `unresolved_ref` (docs/github.md); each
untrusted component of `awaiting_approval` listing only the directories (its
own and its remote modules') whose content differs from what was last
approved of them, each linked to GitHub's compare view from the commit last
approved (`<approved>...<pending>`, recorded per directory under `trust/` by
each approval), or against its repository's default branch when never
approved, a still-pending one shown against the latest approval (milestone
50, docs/trust.md); a basis given over MCP, REST or the CLI with its comment
(milestone 43); `approve`, `approve-config` and `unlock` by comment, from an
approver outside `allow` too, each run once after its comment is claimed;
a staging whose basis closed (a merged PR included) destroyed once by the
next reconciler pass, no comment written (§7.5; milestone 44); a delivery
that failed (`serve` unreachable, or answering other than 2xx) redelivered
from the App's delivery log by the next reconciler pass, once per pass,
within three days, and admitted once (§7.5; milestone 45, docs/app.md);
the App authenticating as itself, its JWT signed with its key from the
secret area and installation tokens minted for each repository's installation, renewed before
they expire and minted anew on a 401 (milestone 45, docs/app.md); the
newest command winning by the journal's watermark, a stale create or
destroy answered `superseded` with no seq allocated (milestone 45,
docs/github.md); replies published by `serve` and `sandcastle reconcile`
alike, one publisher at a time by a claim in the reply's record (milestone
45, docs/app.md); `apply` and `unlock-root` by comment, from an approver, on
a pull request (§14; milestones 54 and 56, docs/github.md).

### 6.6 Result block

Versioned `sandcastle-result/v1`, schema compiled into the release, returned by
`get`/`wait` and rendered in comments:

```yaml
name: api-76
seq: 3
status: ready            # converging | ready | failed | awaiting_approval | needs_attention | destroyed | superseded (wait only)
superseded_by: null      # the seq that superseded this one; with superseded, the other fields are empty
basis: acme/platform#214 # or null
composition:
  api: {requested: "#76", sha: 3f9c…}
  web: {requested: main, sha: 81aa…}
digest: 95700604398d
urls: {web: https://…, api: https://…}
phases: {resolve: 2, build: 140, apply: 95, migrate: 12, probe: 20}
builds:                  # per service: the image run (or asset bundle) and the seq of this staging that built it
  api: {digest: sha256:…, built: true, from: {name: api-76, seq: 3}, link: https://…}
  web: {digest: sha256:…, built: false, from: {name: api-76, seq: 1}, link: https://…,
        reference: registry…/sandcastle/<instance>-i/api-76-1@sha256:…}   # an asset bundle: its full reference, in its incarnation's repository
                         # from never names another staging (nothing is shared between stagings)
error: null              # {step, message, excerpt, links} when failed
approval: null           # {id, components: [{repo, path, diff_url}]} when awaiting_approval
attention: null          # when needs_attention: {cause: lock, lock: {id, holder}}, or {cause: outside_state, resources: [{name, id, import}], message}
expires_at: 2026-12-07T10:00:00Z
```

`excerpt` is the end of the failing tool's output: at most 40 lines and 4 KiB
(for a probe: the URL checked, the status and body it last got). `links` name
the tool's full output. An events log (`events/<name>/<seq>`) is at most
256 KiB: past that, step events in the middle are dropped with a mark, and the
failure and the end of the run are always kept.

`needs_attention` is a seq whose outcome Sandcastle cannot settle by itself;
nothing was applied or destroyed for it. `attention.cause` says why (§10):
`lock` names the lock (`id`, `holder`) on the staging's IaC state that no
dead execution of this staging left; `outside_state` lists in `resources`
each container labelled with the staging and the instance that its IaC
state does not hold: its `name`, its full container `id`, and `import`, the
command that imports it into the staging's state (on `gcp`, besides,
`delete`, the command that removes it instead), and `message` says to
replace `<address>` in each command with the stack's resource address of
that container. The event `needs_attention` carries the same fields.
`list`'s entries are `{name, seq, status, approval, attention, expires_at,
composition, basis}`, `composition` as in the block (each service's `{requested,
sha}`) and `basis` the block's (or null), on every surface, the `list` command
by comment included.

## 7. Architecture

```
MCP / REST / CLI ─┐
GitHub webhooks ──┼─▶ sandcastle serve  (stateless; scale to zero)
Scheduler tick ───┘     │ authorize · resolve · record · start · report
                        ▼
                  Store (object store with compare-and-swap)
                        ▲
                        │ journal · bundles · build index · events
                  sandcastle converge  (one execution per staging)
                        ├─▶ Builder    (images, asset bundles)
                        ├─▶ IaC runner (tofu | terraform, remote state)
                        ├─▶ migration jobs inside the staging
                        └─▶ HTTP probes
```

### 7.1 Crates (Cargo workspace)

| Crate | Holds |
|---|---|
| `sandcastle-core` | domain model, records, converge loop, trust, resolution, the provider traits (§8) |
| `sandcastle-github` | GitHub App auth, webhooks, comments, repository contents |
| `sandcastle-iac` | running tofu/terraform, bundles, backend config, lock inspection |
| `sandcastle-gcp` | the Google Cloud adapter |
| `sandcastle-local` | the local adapter (development, `stack-up`, the end-to-end tests) |
| `sandcastle-server` | REST, MCP, webhooks, reconciler entry |
| `sandcastle` | the binary and CLI |

### 7.2 Durable records (in the Store; every write conditional on generation)

- `receipts/<request-id>` — one per command: actor, surface (mcp | api | cli |
  comment), basis, requested refs, `issued_at`, state (received | admitted |
  rejected | superseded | done), reply comment id when mirrored. Written first.
  The request id is the comment id for comments and the idempotency key (or a
  server-generated id) otherwise.
- `journal/<name>` — the whole in-flight state of one staging: `desired` (seq,
  op up|down, pinned SHAs, component digests, receipt), `observed` (seq, status,
  step, phase timings, outputs, error, starts for this seq), `lease` (the
  execution), `applies[]` (apply id, execution, bundle, outcome
  running|ok|failed), `bundles` (last good, pending), `watermark` (latest
  admitted `issued_at`), `expires_at`, release.
- `events/<name>/<seq>` — bounded structured event log of a run (steps,
  failures with excerpts, links); `logs` reads it.
- `logs/<name>/<seq>/<id>` — the full output of one tool run (build, IaC run,
  migration job, probe attempts), on `gcp` all but a build's, whose link is
  Cloud Build's own; a migration's there is read from Cloud Logging, its last
  line the execution's `logUri`: whole up to 16 MiB, past that its first and last
  8 MiB with a mark where the middle was cut. Never the output of a command
  that prints sensitive values (`tofu output -json`). `converge` records the
  link as a path; `serve` serves it read-only as `text/plain; charset=utf-8`
  there and prefixes its own base URL when it answers.
- `builds/<incarnation>/<key>` — build index, per staging incarnation: the
  claim of a miss (the claiming execution, its attempt id) until the build
  succeeds, then the artifact digest, the build link and the build that made
  it (name, seq). A failed or abandoned claim does not block the key.
- `bundles/<incarnation>/<digest>` — what re-apply and destroy need (§9.4),
  per staging incarnation (a name from its create to its destroy).
- `roots/…` — everything of the long-lived roots (§14), apart from every
  staging's: under `roots/run/` what their runs write (leases, outcomes, plan
  sets, saved plans, lock files, outputs), beside it what the service alone
  writes (approvals, admissions, holds, unlocks, drift).
- `trust/<component-digest>`, `config/current` — in a separate, app-only area.

### 7.3 Converge

A command only changes `desired`. An execution:

1. takes the lease (re-entrant for itself; exits if another live execution holds it);
2. checks trust (§11.1) — untrusted code stops the run at `awaiting_approval`;
3. builds what is missing (§9.3);
   then resolves the IaC binary the config names (step `iac`, §9.2);
4. writes the bundle, marks it pending, records the apply attempt as running;
5. takes the state's lock record (§10), applies, releases it; marks the
   attempt ok or failed;
6. runs the migration jobs the stack declares, always (migrations must be
   replay-safe: their own history table and lock);
7. probes until healthy or the deadline;
8. records the terminal status and releases the lease in one write, then
   reports to every surface that asked (mirror comment, waiting MCP/API calls).

Between steps it re-reads the journal. A newer command makes it finish the
current step (never interrupting an apply or a migration), mark the older
receipt superseded, and restart from step 1. Destroy skips trust and the current
composition: it uses the recorded bundle, holding the state's lock record as an
apply does, then verifies that the state is empty and no resources labelled
with the staging name remain.

### 7.4 Admission

Verify (webhook signature, or bearer token §11.2) → write the receipt → reply
(202 / MCP result / comment). Then, in the same request when possible, otherwise
from the reconciler: authorize → resolve → compute component digests → CAS the
journal (`desired.seq + 1`, watermark) → supersede the older pending receipt →
start an execution if no live one holds the lease. A receipt whose `issued_at` is
older than the journal's watermark is stale and superseded, so a redelivered old
command can never become the newest.

### 7.5 Reconciler (every 5 minutes, and on demand)

Read the control repository's config (§12: a change becomes the pending
config); redeliver failed GitHub webhook deliveries from the App's delivery log; resume
receipts stuck in `received`; start an execution for every journal with
`desired.seq ≠ observed.seq` and no live lease holder (three starts per seq,
then `failed`; a start counts from the moment the executor durably marks its
launch as begun, before the spawn, so a start whose launcher and execution
both died before either recorded the execution counts too, while a claim
whose launcher died before the mark is launched again as the same start); queue `down` for expired TTLs and closed bases (once); publish
unpublished replies; remove everything a destroyed staging built (at once);
sweep a live staging's unreferenced artifacts older than twice the TTL.
A staging in `needs_attention` is never resumed, restarted or expired, even
when its lock is gone (§10).

## 8. Cloud adapter

The core depends only on these traits; an adapter implements all of them.

| Trait | Responsibility | GCP | Local |
|---|---|---|---|
| `Store` | get / put-if-generation / create-if-absent / list / delete | Cloud Storage (generation preconditions) | filesystem with atomic rename + lock file |
| `Executor` | start a converge execution with args; liveness; terminal state | Cloud Run job executions | child processes |
| `Builder` | submit a build with an attempt tag; find by tag; status, output digest, log link | Cloud Build (BuildKit; no registry cache export in 46: reuse is the build index's) | standalone `buildx` against the local Docker daemon |
| `Registry` | in a repository per staging incarnation: push an artifact tagged with its attempt; find an attempt's digest by its tag; pull by digest into a directory; artifact exists by digest; delete an artifact (manifest and tags; its blobs in that repository when its incarnation is removed); free the stored bytes of given digests no repository still links (nothing more on Artifact Registry, which frees a deleted version's bytes itself) | Artifact Registry | the stand's OCI registry container (`registry:3.0.0`), plain HTTP without authentication, through `oci-client` |
| `Secrets` | read a named secret | Secret Manager | env file |
| `StateBackend` | backend config for a state prefix; read lock (id, generation); take the lock; release lock by generation | `gcs` backend | `local` backend, with Sandcastle's lock record beside its state (§10) |
| `Identity` | short-lived credentials for the IaC run and the builder | metadata server / ADC | none |
| `Jobs` | run a migration job the stack declared, by name, to its end; exit status, output, log link | an execution of the Cloud Run job of that short name in the instance's project and region (both labels checked, unfinished executions awaited first, the job read again right before the start and right after it: changed before it is refused, changed, gone or unread after it fails the migration once the execution ended, with no output), awaited to its `completionTime`; exit status the failing task's exit code, else failed with no code or cancelled; output its entries in Cloud Logging through the instance's log view, kept by Sandcastle as the full output with the execution's `logUri` at its end | the container the stack created under that name, stopped (`start = false`, `must_run = false`, both labels), started and awaited |

Scheduling (the 5-minute tick) and the service deployment belong to the
adapter's bootstrap module, not to a trait. A new adapter (e.g. AWS: S3 with
conditional writes, ECS/Fargate tasks or CodeBuild, ECR, Secrets Manager, `s3`
backend) is a new crate plus a new bootstrap module.

## 9. Deploy mechanics

### 9.1 Stack contract

The adopter's stack is an OpenTofu root module in their infrastructure
repository. It references service modules by literal relative path
`../svc/<name>` (the bundle layout). Inputs: `name`, `images{svc}` (digests),
`assets{svc}` (local paths), `refs{svc}` (commit SHAs). Output:

```hcl
output "sandcastle" {
  value = {
    urls    = { web = "https://…", api = "https://…" }
    migrate = ["api-76-migrate"]                       # jobs, in order
    probes  = [{ url = "https://…/health", status = [200],
                 contains = var.refs.api, timeout = "10s" }]
  }
}
```

Relations between services — URLs, environment wiring, per-staging databases,
DNS — live in the stack; each service declares its own probes there. Every
resource the stack creates carries the label `sandcastle=<name>` where the
provider supports labels (used by teardown verification).

### 9.2 IaC runner

`iac: {binary: tofu | terraform, version}`; default `tofu` at the version shipped
in the image (on the local adapter, the `tofu` the instance finds). `binary` is
`tofu` or `terraform` and `version` a release's (`MAJOR.MINOR.PATCH`, optionally
`-<pre-release>` of letters, digits and dots, no `v`): anything else is a problem
of the config, checked offline (whether the release exists is seen only when it
is used). The shipped `tofu` stands in only for `tofu`. Other versions, and
every Terraform release, are downloaded from the binary's release source (an
instance setting each: OpenTofu's GitHub releases and HashiCorp's releases by
default) for the host's platform; the archive is verified against the SHA-256
its release publishes, and the executable is kept in the instance's data and
reused while its bytes match.
The execution resolves its binary at the step `iac` (events `iac_downloaded`,
`iac_reused`); a mismatch, a missing release or a source that does not answer
fails there, and no IaC command of the requested binary runs. The bundle
records the binary's name, version and executable checksum; apply, replay,
destroy and expiry run exactly that executable, downloaded again when the
instance no longer holds it ([bundles](bundles.md#the-iac-binary)); teardown
and replay take the binary from the bundle, whatever the current config
names. The files approved, checked offline, bundled and run are those the
config's binary reads ([trust](trust.md#the-files-each-binary-reads)).
Terraform works through the same runner; it is supported, not maintained.
Each Terraform execution has a provider plugin cache of its own (Terraform's
is not safe for concurrent use); OpenTofu executions share one.

### 9.3 Builds

- Key = hash of the build context's tree (its git tree, or the fetched files:
  paths, contents, exec bit), the Dockerfile, the target, the
  build arguments (after `{name}` templating), the output kind and the builder
  version, within the staging's incarnation (its name from a create to its
  destroy): nothing is reused across stagings or by a name created again.
  Floating base-image tags are accepted drift.
- A hit is only a `builds/<key>` entry written by the executor; registry tags are
  never trusted. An update reuses what earlier seqs of its incarnation built.
- A miss is claimed with create-if-absent on `builds/<key>`; the claimant submits
  one build tagged with its attempt id; others needing the key wait for it. A
  lost submit response is recovered by the tag.
- The commit SHA reaches services at runtime (module input `refs`), never as a
  build argument, so identical contents build once per staging.
- Asset bundles: a Dockerfile stage exported with `--output type=local` and pushed
  as an OCI artifact (an empty config, one gzipped tar of the files, artifact
  type `application/vnd.sandcastle.assets.v1`) to the staging incarnation's
  repository (under the instance's), tagged with its attempt id; the index entry holds its digest, and a lost
  submit is recovered by the tag in the registry. A push that fails is asked
  of the registry by that tag at once (a registry commits the manifest and
  its tag before it answers): found, the push counts as done; absent, the key
  is marked failed; the registry not answering, the claim stays for the
  execution that takes it over. It is pulled by digest into
  a local directory before every apply, destroy and replay; a failed push or
  pull fails its step naming the digest and the registry. The events name the
  push and the pull by full reference (`<registry>/<repository>@<digest>`).
- Stagings are isolated: each builds its own images and asset bundles, and a
  destroyed staging takes them with it (images, asset artifacts with their
  blobs, build index entries, bundles; the registry's stored bytes from
  milestone 13; its events and logs
  stay). Only the builder's layer cache is shared: one trust domain,
  accepted. Staging artifacts are never promoted.

### 9.4 Bundles

A bundle is exactly the files of the approved components, the tfvars (image and
asset digests), and the IaC binary and version. Assets are referenced by digest
and pulled again when needed. A bundle never depends on a branch still existing;
destroy runs with the binary version the staging was created with. Retained
bundles and live journals pin their artifacts against the sweeper; a
destroyed staging's bundles go with it.

## 10. Failure and restart behaviour

Nothing lives in process memory. Everything below recovers automatically unless
stated otherwise.

| Situation | Behaviour |
|---|---|
| `serve` crashes or is redeployed | Executions are separate and unaffected. MCP/API callers retry with the same idempotency key; `wait` resumes from the journal. Failed GitHub deliveries are redelivered by the reconciler; receipts make it idempotent. |
| The executor dies (OOM, node loss, timeout, image update) | `desired.seq ≠ observed.seq` with a dead lease holder; the reconciler starts a new execution, which converges from the top. |
| …during a build | A remote builder (Cloud Build) continues the build; the new execution finds it by tag or its artifact in the index. A local build (`buildx`) ends with its execution; the new execution takes the image if the attempt finished, else builds again. |
| …during apply or destroy | The attempt is `running` with a terminal execution, and the journal names that execution as the staging's locker, so a lock held by it is its own: released automatically after checking its generation, and the same pending bundle is applied again (a destroy runs again). A lock held by anyone else ends in `needs_attention` (below). A resource the dead start created but its state does not hold yet is removed (by its id) before that replay; a labelled resource outside the state that no start of the seq created ends in `needs_attention` with the resource and the import command (*Resources outside the state*, below). The executor stops the IaC binary gracefully ten minutes before its own timeout so this stays rare. |
| …during migration | The migration job runs on; the new execution waits for it or reruns it. |
| …during probes or reporting | Repeated; replies re-rendered from the journal. |
| A failed apply | Does not wedge the staging: the next command applies its own bundle; the failed bundle remains a destroy source until a later apply succeeds. |
| A new release mid-deploy | The running execution finishes on its image; the next converges from the current state. The journal schema only grows; destroy uses the bundle's binary version. |
| Repeated crashes | Three starts for one seq → `failed` at `start`, reported. A new command retries. A start lost with its launcher (the launch marked as begun, no execution recorded and none alive) counts as a dead one and is logged (`lost_start`); a claim whose launch never began does not count. |
| Truly ambiguous outcome | `needs_attention` with what to inspect (`attention`, §6.6); cleared by `unlock` or by a new update or destroy from an approver. The reconciler never resumes, restarts or expires it. A lock of an unknown writer, and a labelled container outside the state that no start of the seq created, are such outcomes (below). |

**The state lock.** An execution holds the staging's IaC state lock around
each apply and each destroy step, and no longer. Before it takes the lock the
journal names the execution as its `locker`, in a destroy as in an apply,
cleared once it released the lock. A lock found is released, at the generation
read, when its holder is the dead execution the journal names as locker (or
the execution itself), or when it is the lock an approver's `unlock` released
for this seq (same id and generation); then the execution takes its own lock
and goes on: an apply replays its pending bundle when a dead execution of the
seq left one, a destroy runs again. A release that finds the generation
changed releases nothing, and the lock then found counts as another
writer's. Any other lock, an unknown writer's, ends the seq in
`needs_attention` naming its id and holder: nothing is applied or destroyed,
and the journal keeps the lock's id and generation. The seq's events log
`lock_released`, `needs_attention` and `unlocked`.

**Resources outside the state.** Before an apply runs (a create or an
update, a replay of a dead execution's pending bundle included), the
execution lists the containers of this instance labelled `sandcastle=<name>`
(as the check after a destroy lists them), each with its name and full
container id. A container is held when a managed Docker container resource
of the staging's IaC state, in any module, is that container, matched by
its id, not its name; a data source or any other resource carrying the same
id does not hold it. The ids are read from the state file Sandcastle keeps,
running no command (none that prints sensitive values) and neither `init`
nor `apply`. When one is not held, the seq ends in `needs_attention` with
`attention.cause` `outside_state` (§6.6), nothing applied, and the lock
taken for the apply released. Each container's `import` runs as printed on
the instance's host in a POSIX shell once `<address>` is replaced: it
stands alone, `sandcastle import` of the staging's recorded bundle (the
instance settings' path, the staging, the bundle's digest, the placeholder
`<address>` and the container id as the import id, every word quoted),
which materialises the bundle in a clean directory, reads each of its
`env_secrets` again and runs the bundle's kept IaC executable, `init` and
then `import` with the apply's environment, `-state` and `-var` inputs: no
secret's value is in the command.
Sandcastle does not infer the address. A replay of the current seq's
pending bundle first takes back what its dead start created: a container
outside the state that the instance created since the seq's first start
(its creation time not before it; on `gcp` also its `creator` the
settings' `deployer_account`; docker records no creator) is removed at the
id found, a removal that touches nothing once that id is gone or another
took its name, and the bundle is then applied, with no manual action. Any
other container outside the state (there before that start, or made by
another identity) still ends the seq `needs_attention`, left untouched; so
does everything outside it when a removal found its container replaced. No
check runs before a destroy: the
check after a destroy reports what remains. On `gcp` the same check holds
the Cloud Run services labelled with the staging and the instance by their
`uid`; a service outside the state gets an `import` that stands alone (it
reads the staging's recorded bundle, writes its `gcs` backend and runs
`init` and `import` from a clean directory) and a `delete` that removes the
service instead ([gcp](gcp.md)).

**The local adapter's lock** is a record of the staging kept beside its state
file, in the state directory (`<data>/state/`, `<data>` the instance
settings' `cloud.local.data`):

- `<name>.lock`, present only while someone holds the lock: one JSON object
  `{"id": "<16 hex>", "holder": "<holder>"}`. An execution writes a random id
  and its execution id as holder (`<pid>@<start time>`); another writer may
  put any text. A file that is not that object fails the apply or destroy as
  an error naming it.
- `<name>.guard`, an empty file whose exclusive `flock(2)` (as `flock(1)`
  takes it) serialises every take, release and read of the record, and a
  person's edit of it. It is held only for the compare and the write, never
  across a run, and stays after a destroy.
- The record's generation derives from the file's identity and times of
  change (device, inode, size, modification and change times): every write
  changes it, also one that repeats the id. The record is created only when
  absent and deleted only while it still has the generation asked for, so a
  replacement survives, one written by hand with a repeated id included.
- `<name>.tfstate` stays under tofu's own OS lock (`fcntl`) while tofu runs:
  a hand-run `tofu` holding it makes the apply fail as a tool error, status
  `failed`, not `needs_attention`.

**Clearing `needs_attention`.** For a lock, `unlock <name> <lock-id>` (§6.1) reads the
backend and, when the record is still the one the seq names, turns that seq
(an update or a destroy alike) back to `converging` in one conditional write
of the journal that records the release (id, generation, login) and launches
it as any converging seq; its run deletes the record only while it has that
generation, then goes on, and any other record ends it in `needs_attention`
again, naming that record. A crash in `unlock` either changed nothing or left
a `converging` seq the reconciler restarts as usual. The other way is a new
update or destroy from an approver, who is decided by the actor's identity
(`SANDCASTLE_APPROVERS`) on any surface where that account may run the
command (for a create or destroy, also in `allow`): it supersedes the seq
that needed attention and checks again: for a lock, it goes on when the
lock was removed by hand, and ends in `needs_attention` again when one is
still there; for containers outside the state, it goes on once every
labelled container is held (imported, or removed by hand), and ends in
`needs_attention` again naming those still outside. An approver's destroy
runs as any destroy, and its check after it names what remains. `unlock` of
a staging needing attention for containers is refused
`not_waiting_on_lock`. The same command from anyone else is refused
`approver_required` and changes nothing: decided from the journal before
any ref is resolved, it names the cause as recorded when the seq stopped (a
lock's id and holder, which may since be gone, and says that an approver's
update or destroy reads it again; or the containers' names and ids). A staging in
`needs_attention` is never expired, and keeps its slot of `limits.stagings`: a
create can be refused `staging_limit` because of it.

## 11. Security and trust

### 11.1 Who may run what

- `allow` (humans and agent accounts) may create, destroy and read stagings.
- **Service code** runs only in the build context (builder identity) and the
  staging's runtime context (runtime identity); any allowed request may supply it.
- **Infrastructure code** runs with deployer rights, so only content a human
  approved runs. A *component* is an IaC entry directory (the stack, or a
  service's module directory) with its local module closure, its remote modules
  (only from repositories listed in the config, pinned to a commit) and its
  provider lock. Its digest covers contents, role, paths and dependency edges. A
  component is trusted when `trust/<digest>` exists. No "matches the default
  branch" shortcut. One approval covers every staging using that content.
- `awaiting_approval` lists the untrusted components with diff links and an
  approval id (16 hex of the pending manifest digest). `approve <id>` succeeds
  only if the pending manifest is still the one shown; waiting stagings restart
  automatically.
- Approvals, `approve-config` and `unlock` are accepted only from approvers,
  only through the GitHub comment, REST or the CLI — never through MCP, so an
  agent holding a human's token cannot approve by tool call.
- Only approved files are materialized in a bundle.
- Config changes take effect only after `approve-config <id>`; approvers are set
  at install time in the service's environment, not in the config. Environment
  passed to the IaC run is limited to `TF_VAR_*` and a closed list of provider
  credentials.

### 11.2 Authentication

Identity is a GitHub account everywhere.

- Comments: the comment author, from a signature-verified webhook; must have
  write access to the basis repository; bot comments and edits are ignored; fork
  PRs refused.
- REST, MCP, CLI: **sandcastle's own access tokens**, audience-bound to the
  instance URL. The MCP spec forbids an MCP server from accepting tokens issued
  for someone else, so a raw GitHub token is never a bearer here. The service
  is its own OAuth 2.1 authorization server with GitHub as the upstream identity
  provider:
  - interactive (MCP clients, `sandcastle login`): authorization code + PKCE;
    `/authorize` redirects to the GitHub App's user authorization, the callback
    resolves the GitHub account, and the service issues its token. Protected
    Resource Metadata (RFC 9728) and a `WWW-Authenticate` challenge on `/mcp`;
    clients identify with Client ID Metadata Documents, with pre-registration
    as the fallback (dynamic registration is deprecated in the spec and not
    offered);
  - headless agents and CI: token exchange (RFC 8693) at `/oauth/token` — the
    caller presents a GitHub token of its account once and receives a
    sandcastle token; the GitHub token is used only to identify the account and
    is never stored;
  - tokens: signed JWTs (key in the adapter's secret store), one hour, with
    refresh tokens for the interactive flow; the account is re-checked against
    `allow` / approvers on every request.

On both adapters, a link to a tool's full output that the instance serves is a
capability URL: served without a bearer, it carries an unguessable random id
and shows that one output and nothing else. An instance may also have a link
password, optional and unset by default: with one, such a link opens only with
HTTP Basic carrying it ([auth](auth.md#the-link-password)).

### 11.3 Identities (GCP adapter)

| Identity | Can | Cannot |
|---|---|---|
| service | start executions, read the App key, write the app-only area and records | touch staging resources |
| deployer (executor) | everything the stack needs in the project, staging state and bundles, submit builds, act as builder and runtime, read listed secrets; mint the builder's access tokens (`generateAccessToken` on the builder alone) and add and destroy the versions of the instance's token secret, which carry them to a build | write the trust area (IAM condition), read the App key; write the roots' records or saved plans, reach the roots' states, run as the roots identity; no workload-identity bindings, so no workflow can impersonate it |
| builder | read uploaded sources, push artifacts and cache, read package registries; read its builds' secrets (the listed build secrets and the token secret's versions) | anything else |
| runtime | what the application needs; runs migrations | deploy |
| roots | run the plans, applies and drift plans of long-lived roots (§14): read and write the roots' states the adopter lists, their backend locks included, and its runs' own records; what the adopter grants it for the resources the roots manage | read the App key or another instance secret but the settings; write the trust area or the config's records; give or change a root approval or a root lock; reach the stagings' states |

The deployer is deliberately powerful; that is why it is a separate identity that
runs only approved code.

## 12. Configuration

One file in a control repository chosen at install time, in effect only once
approved, through `config/current`:

```yaml
version: 1
iac: {binary: tofu, version: 1.13.11}
allow: [alice, acme-agent]
limits: {stagings: 6, ttl: 72h}
repos: [acme/infra, acme/api, acme/web]   # everything sandcastle may fetch
env: {TF_VAR_cloudflare_account_id: "…"}
env_secrets: {CLOUDFLARE_API_TOKEN: cf-staging-token}
build_secrets: {pkg_token: builder-access-token}
read_state: [gs://acme-tf-state/foundation]
stack: {repo: acme/infra, path: stacks/staging}
services:
  api: {repo: acme/api, module: deploy/terraform,
        build: {dockerfile: Dockerfile, secrets: [pkg_token]}}
  web: {repo: acme/web, module: deploy/terraform,
        build: {dockerfile: Dockerfile, target: assets, output: assets,
                args: {PUBLIC_URL: "https://{name}.staging.acme.dev"}}}
roots: []                                  # §14
```

The instance's own settings are a second, local file written at install
(`--settings` of `serve`, `reconcile` and `converge`), never the control
repository's. On the local adapter they hold `version`, `cloud` (`adapter`
and `local`: the instance, its data directory, registry and registry
container), `public_url`, `github` (the API's `url`, the `web`, the App's
`client_id`), `clients`, `allow_http_client_ids`, `control` (the control
repository's `repo` and the config file's `path` in it), `iac_releases`
(the release source OpenTofu is downloaded from, by default
`https://github.com/opentofu/opentofu/releases/download`) and
`terraform_releases` (Terraform's, by default
`https://releases.hashicorp.com/terraform`); the config holds
`version`, `iac`, `allow`, `limits`, `repos`, `env`, `env_secrets`,
`build_secrets`, `read_state`, `stack`, `services` and `roots`.
On the `gcp` adapter `cloud` holds `adapter: gcp` and `gcp`: the project,
the region and the names of what `bootstrap/gcp` created (the Store's and
the state's buckets, the Artifact Registry repositories, the converge job,
the identities), written from the module's outputs, e.g.
`cloud: {adapter: gcp, gcp: {project: acme-staging, region: europe-west1, …}}`;
the config holds no cloud key. The
approvers stay in the service's environment (§11.1).

`env_secrets`, `build_secrets` and `read_state` are the config's (51): they
say what a staging gets, so an approval covers them. The settings say what
the instance can reach, never a value: on the local adapter `cloud.local`
names its env file of secrets (`NAME=value` lines, the instance's own, like
its secret area; a relative path is read beside the settings file); on `gcp`, `cloud.gcp` lists the adopter's Secret Manager
secrets that `bootstrap/gcp` granted, from the module's variables
(`cloud.gcp.env_secrets`, which the deployer reads, and
`cloud.gcp.build_secrets`, which the builder reads, with
`cloud.gcp.build_token_secret`, the secret whose versions carry the
builder's minted tokens; never one of the instance's own secrets). A config naming a secret outside that reach,
or one that does not exist there, has a problem naming it, judged again on
every pass and at its approval. A `read_state` source is one the settings
list (`cloud.local.read_state`: absolute paths of state files; on `gcp`
`cloud.gcp.read_state`: `gs://<bucket>/<prefix>`, the `gcs` backend's
`<prefix>/default.tfstate`, from `bootstrap/gcp`'s variable, which grants
the identities that judge and run read on exactly those objects and nothing
more). The IaC process gets no backend, argument or variable naming a
listed state: before the step `iac` of every run the adapter reads each
listed state and writes a state file of its outputs only into the run's own
directory; one variable lists those run-local paths in the config's order,
and the stack reads them with `terraform_remote_state` and backend `local`.
A create or update reads the current config's sources and records them in
its new bundle (names only); every run of a recorded bundle (destroy,
expiry, replay, import) reads that bundle's sources again within the
instance's reach at that time. On the local adapter each read first judges
the resolved source, its directory and an existing lock again (alias and
overlap) and refuses, naming the source, before anything is changed. A listed state that cannot be read at run time fails
the step `iac` naming it (`sandcastle import`: a named error before the
IaC runs). On `gcp` a run of the instance's identity (not `sandcastle import`, which
reads with the operator's credentials) also asks Google for its own
permissions on the listed bucket before `iac` and fails the step naming
the source when it holds any write on the bucket. A config has a problem naming
the source, judged on every pass and at its approval (`validate` checks
only the entry's form, offline), for a source the settings do not list, a
path aliasing into the stagings' own state, a listed state a staging's run
could write (an overlap: on the local adapter a path inside the data
directory, or a file or its directory whose mode lets the instance's
account write; on `gcp` a bucket the settings name as written by runs),
and a listed state that does not exist, read by a stack or not (52's
architect).

`roots` (§14) lists the long-lived infrastructure roots, each a mapping:
`name` (letters, digits, `-`, `_`; one root's only), `repo` (one of
`repos`), `path` (its directory, relative to the repository's root),
`include` (optional glob patterns of the paths that count as its code,
counted from the repository's root and so possibly outside the directory,
a shared module; `*` and `?` within a part, `**` any number of parts;
none: the directory alone) and `depends_on` (optional, the roots it
follows), e.g. `roots: [{name: network, repo: acme/infra, path:
roots/network, include: ['modules/shared/**']}, {name: app, repo:
acme/infra, path: roots/app, depends_on: [network]}]`. A malformed entry,
a root in a repository `repos` does not list, a `depends_on` naming no
root and a cycle of `depends_on` are problems of the config, reported by
`validate`, in the pending config and by `approve-config`, which refuses
it. The rest: [roots](roots.md).

Only an approved config is in effect: `config/current` holds its id (the
first 16 hex of SHA-256 over the file's bytes), the control repository's
commit it came from and its content as approved. Each reconciler pass (§7.5)
first reads the file at the head of the control repository's default branch:
bytes that differ from the current config's are the pending config, with its
problems; bytes equal to them withdraw a pending config. `GET /v1/config` and
`sandcastle config` show both; `approve-config <id>` by an approver makes the
pending config current, and every call, command, pass and seq admitted
from then on reads it, with no restart (an execution reads the config
current at its start and finishes on it: a seq keeps the sources its pins
were resolved against, and takes `env` and `iac` from the config current
when its execution starts). While nothing is approved, staging operations are
refused (`no_config`).

`repos` binds every repository Sandcastle reads: the stack's, each
service's (with or without a `module`) and each remote module's; a config
that leaves one of the first two out has a problem naming each, and a config
with problems is not approved.

`sandcastle validate` checks offline, given the config file and local
checkouts of the stack's repository and of each repository of a service with
a `module`: the config (what its approval checks: its schema, `repos`
included), the trust rules on the stack's closure and each service module's
(allowed sources, pins, no escapes; a remote module's source is checked, its
content is not fetched), and the stack contract (§9.1).

## 13. Build, release and engineering

- Rust stable, edition 2024, MSRV 1.92 (set by the Google Cloud crates).
  Dependencies (versions current on 2026-12-04; take the latest compatible at
  build time):

  | Need | Crate |
  |---|---|
  | async, HTTP server | `tokio`, `axum` 0.8 |
  | MCP | `rmcp` 3.x (`server`, `transport-streamable-http-server`) |
  | GitHub | its REST API through `reqwest`, the App's JWT with `jsonwebtoken`; webhook HMAC with `hmac` + `sha2` + constant-time compare |
  | Google Cloud | the APIs' REST (JSON) endpoints through `reqwest`, with a token from the metadata server or `GOOGLE_OAUTH_ACCESS_TOKEN` (46: the SDK crates' build cost and their unverified endpoint override against the gate's budget and in-process doubles); Secret Manager's secrets mounted by Cloud Run |
  | OCI artifacts | `oci-client` |
  | OAuth / JWT | `jsonwebtoken` |
  | CLI, config, logs | `clap`, `serde` + `serde_yaml`/`serde_json`, `tracing` |
  | HTTP client | `reqwest` (rustls) |
- Local development builds only for the developer's host target. Tools are
  pinned in `mise.toml` (Rust, OpenTofu, `buildx`); CI installs the same with
  the mise action. Docker is the only tool expected on the machine.
- CI on the public repository (GitHub-hosted runners, free for public repos):
  - every push/PR: `cargo fmt --check`, `cargo clippy -- -D warnings`,
    `cargo test` (the unit and the acceptance tests, below), stopped at the
    budget of time;
  - release matrix: `aarch64-apple-darwin`, `x86_64-unknown-linux-musl`,
    `aarch64-unknown-linux-musl` (native runners, no emulation);
  - image: `linux/amd64` + `linux/arm64`, binary + default `tofu`, published to
    `ghcr.io/umum-ai/sandcastle:<version>` and `:<sha>`;
  - a stand's image (decisions 20 and 23): `linux/amd64` alone, built only when
    a stand asks for it and ghcr holds no image of its inputs yet, never on a
    push of a work branch, published to
    `ghcr.io/umum-ai/sandcastle:src-<hash of its inputs>` alone, which the
    Google Cloud stand pulls: it holds the stand's repositories, and `:<sha>`
    is the release image's; the release image keeps its matrix;
  - a `v*` tag that matches the version in the code publishes a GitHub Release
    with the binaries, their checksums, and the documents, the skills and
    `bootstrap/gcp` of that version; any other tag publishes nothing;
  - a rehearsal runs the same builds for every target without a tag, and
    publishes no release and no version.
- `t3.json` script `ci` runs the same checks locally.
- Tests, by kind:
  - **Unit tests** in each crate.
  - **Acceptance tests** hold the behaviour of §16 and are where a behaviour
    is covered first. Each runs in the test's own process: the real core and
    the real ways in (the MCP, REST and webhook handlers, the CLI's commands)
    on an in-memory `Store`, with a clock the test moves and a test double for
    everything outside the product: the `Executor`, the `Builder`, the
    `Registry`, the `StateBackend`, the IaC runner and GitHub. No acceptance
    test starts a process of the product, a container, `buildx` or `tofu`, and
    none waits for real time: every TTL, interval, retry and timeout of the
    product reads the clock it is given.
  - A double is scripted from the documentation of the real tool and does
    nothing the real one does not. Docker, `buildx`, OpenTofu, GitHub and
    Google Cloud are relied on to work as documented: no test shows that they
    do. A release of one of them that works otherwise is an update of the
    product and of its double.
  - Fault injection: a test of recovery stops an execution at a named boundary
    (the fault-injection points, built into test builds only) and starts the
    next one itself.
  - **End-to-end tests** run the real binary on `sandcastle-local` with the
    real Docker, `buildx` and `tofu`, started by `stack-up`. They are for what
    only the assembled product shows, one per such path (§16 marks them), and
    are no part of `ci`: they are written and run only on the owner's
    request, the ones asked or all of them.
  - The GCP adapter's contract tests cost money: they run only on the owner's
    request, with `SANDCASTLE_GCP_TEST_PROJECT` set, never in `ci`.
- Time is a budget: one test takes at most 20 seconds and the whole `ci` at
  most 5 minutes on the local machine and 15 on GitHub, whose runner is
  weaker. They are the environment variables `TEST_BUDGET_SECONDS` and
  `CI_BUDGET_SECONDS`, read by the test runner and by `ci`. Their defaults are
  the local machine's (`[env]` of `mise.toml` is set only to depart from
  them); the workflow on GitHub sets its own budget of a run and leaves a
  test's. A test or a run that reaches its budget fails.
- Nothing is released before the first `v*` tag. Until then no data, journal
  format or binary of an earlier state of the build is a contract, and no code
  or test keeps compatibility with one: "the journal schema only grows" (§10)
  and scenario 6 (§16) speak of releases.
- `scripts/stack-up.sh` / `scripts/stack-down.sh` (named `stack-up` /
  `stack-down` in `t3.json`) start and stop a local instance — `serve` with the
  local adapter and the fake GitHub — in the background and return. Everything
  they create is keyed by `EPIC_ID` when set (ports, data directory), so two
  stacks run side by side. `stack-up` prints the REST and MCP URLs, a ready
  test token for an allowed account and one for an approver, and the fake
  GitHub's URL for posting comments. It also starts the instance's registry
  (a local OCI registry container, plain HTTP, its data on a volume labelled
  with the instance) and prints its address and a ready command that asks it
  for an artifact by the full reference the events name, and one that
  tells whether the registry still stores a blob's bytes; `stack-down`
  removes both.

## 14. Long-lived infrastructure roots (replaces Digger)

- Roots are selected by changed paths and include patterns, ordered by
  `depends_on`.
- Any plan of changed infrastructure code needs approval bound to the PR's head
  and base; a push invalidates it. One exception: an approved PR whose roots
  wait for another PR's lock keeps its approval when its base moves meanwhile;
  once that lock ends, the approval is carried to its current id if its head
  is the one approved and its selection holds no root the approval did not
  ([root locks](root-locks.md#the-approval-carried)).
- The service creates the merge commit itself, plans it, shows head, base and the
  plan-set id; `apply <plan-set-id>` applies exactly that plan, then advances the
  base branch to the merge commit with a fast-forward-only update (a separate
  installation token with contents write on root repositories, never given to
  the executor). If the base moved: `applied_unmerged`, re-plan required,
  unless someone merged the PR itself once every root was applied and the base
  holds the very tree they were applied from: it is recorded merged there.
  Dependent roots are planned after their upstream apply and approved separately.
- A manual merge of an unapplied change turns the commit red and is recorded in a
  pinned drift issue; a daily plan of every root reports drift there ([root
  drift](root-drift.md)). Root locks are never released
  automatically: only the holding PR's recorded merge or an approver's
  `unlock` of the root releases one. The lock a root's own backend keeps is
  another: Sandcastle releases it only in a `gcs` backend, at the generation
  read, and only when it is shown to be that of its own dead run (an
  interrupted apply's after the approver's `unlock`); anyone else's is never
  touched.

## 15. Documentation and skills

Shipped in the repository (`docs/`, `skills/`) and published with each release:

- **Install guide** (for humans): prerequisites, `bootstrap/gcp`, creating the
  GitHub App through the manifest flow, first config and its approval, a smoke
  staging.
- **Adoption skill** (`skills/adopt-sandcastle`, for agents): how to connect a
  project. It separates what the agent does (write the stack and its output
  contract, add asset stages to Dockerfiles, label resources, write the config,
  run `validate`, open the PRs) from what only a human can do (cloud account and
  billing, creating and installing the App, choosing approvers, applying the
  bootstrap, which takes the App's values and the approvers, approving the
  first config and the first IaC), and tells the agent
  to ask the human for exactly those, in that order.
- **Usage skill** (`skills/use-sandcastle`, also served over MCP): request,
  wait, read results, react to each failure kind, clean up.
- **Configuration reference**, **Writing a stack** (with an example stack for the
  GCP adapter), **Commands and result format**, **Operations** (§10, upgrades,
  the needs-attention playbook, costs), **Security model** (§11 with the accepted
  risks), **Writing a cloud adapter** (§8).

## 16. Acceptance criteria

Each is held by an acceptance test (§13) and runs in `ci`. One marked (E2E) is
one an end-to-end test on the stand with the real tools would show, outside
`ci`, written and run on the owner's request; one marked (GCP) runs only on
the owner's request.

1. (E2E) An agent creates a two-service staging over MCP, `wait`s, gets `ready`
   with URLs that answer; destroys it; the IaC state is empty and no labelled
   resource remains afterwards, and the run history stays readable.
2. The same through REST, the CLI and a GitHub comment, with the comment edited
   in place.
3. A failing build, apply, migration and probe each come back over MCP with the
   step, an excerpt and links.
4. Kill at each boundary — receipt→journal, journal→reply, claim→build submit,
   mid-apply, mid-migration — recovers without manual action; mid-apply kill
   releases the lock automatically.
5. Two agents creating different stagings concurrently both succeed; three
   commands for one staging end with the latest composition.
6. A staging created by release N is destroyed by release N+1 after its TTL.
7. A change only to a local module of the stack waits for approval; approval over
   MCP is refused; approval by comment restarts it.
8. Requests from a non-allowed account, a bot, an edited comment or a fork PR
   change nothing.
9. A redelivered old command never overrides a newer one.
10. `validate` rejects a remote module from an unlisted repository, an unpinned
    ref, and a local path escaping the repository.
11. `/mcp` answers an unauthenticated call with a `WWW-Authenticate` challenge
    pointing to the protected resource metadata; a raw GitHub token is rejected;
    a token from the exchange or the browser flow works and is re-checked
    against `allow` on each call.
12. An MCP client lists and reads both skills through the skills extension.
13. (GCP) The acceptance scenario 1 against a real project with the example
    stack, and the adapter contract tests.
14. The adopting project spends no GitHub Actions minutes.

## 17. Verified facts and the decisions they settle

Checked before the build (2026-12-04) against crate sources and official docs.

| Fact | Status | Consequence for the build |
|---|---|---|
| `rmcp` 3.12 implements SEP-2640 skills (`SkillCatalog`, `skills/list`, `skills/get`, feature `skills-fs` serving a directory of `SKILL.md` skills) | verified in source | serve `skills/` through `SkillCatalog`; no custom methods |
| `rmcp` server-side auth | not provided (client-side only) | axum middleware in front of `StreamableHttpService`: 401 + `WWW-Authenticate`, PRM endpoint, token validation; the identity reaches tools through the request `Parts` the service already passes into handler extensions |
| `google-cloud-run-v2`: `jobs.run` overrides `args`, `env`, `task_count`, `timeout`; executions expose `completion_time`, `conditions`, counts | verified in source and docs | executor started with overrides; liveness from the execution |
| Cloud Run: per-run execution labels | not settable (output-only) | the run id travels as an env override; duplicates need no detection — a second execution loses the lease CAS and exits |
| Cloud Run: running execution keeps its image after a job update | not documented | the job's image is always set **by digest** (bootstrap and upgrades), so the question does not arise |
| `google-cloud-build-v1`: `tags`, `service_account`, `results.images[].digest`, `log_url`, list `filter` | verified in source; tag filter documented in the console docs | claims use an attempt tag; the exact `filter` string (`tags="<tag>"`) is covered by the adapter's contract test |
| Cloud Build: build visible to list immediately after create | not documented | after a lost submit response, wait one polling interval before re-claiming (§9.3) |
| Cloud Build: `buildx` with `--cache-to type=registry` | no official sample; official Dataflow sample runs `buildx create --driver docker-container` in a build step | the GCP builder uses that pattern; if the cache export fails, build without cache export and rely on the build index |
| `google-cloud-iam-credentials-v1::generate_access_token` | verified in source; built on REST (`projects/-/serviceAccounts/{builder}:generateAccessToken`) | the deployer mints a read-only token of the builder right before each build that names `builder-access-token`, its lifetime at most the build's timeout (capped at an hour), and adds it as a version of the token secret, which the build's fetch step reads and the deployer destroys when the build ends ([gcp secrets](gcp-secrets.md)) |
| `google-cloud-storage`: `if_generation_match` on write, update, delete (0 = create-only) | verified in source | the `Store` trait maps 1:1 |
| `octocrab` installation tokens accept `repositories`/`repository_ids` but not `permissions` | verified in source | scoped installation tokens via a direct `POST /app/installations/{id}/access_tokens` (the API accepts `repositories`, `repository_ids`, `permissions`; one-hour lifetime) |
| `oci-client` push with a custom config media type and `artifact_type` | verified in source | asset bundles pushed as OCI artifacts with `oci-client` |
| GitHub App deliveries: list (`cursor`), get, redeliver (`POST /app/hook/deliveries/{id}/attempts`), App JWT; no automatic redelivery; three days of history | verified in docs | reconciler redelivery as designed; its 5-minute tick is far inside the window |
| GitHub App user authorization supports PKCE (`S256`); user tokens 8 h, refresh tokens 6 months when expiring tokens are enabled | verified in docs | upstream leg of the OAuth flow (§11.2) uses PKCE; the App is created with expiring user tokens |
| Git refs update with `force: false` rejects non-fast-forward; merge commits via `POST /git/commits` with two parents | verified in docs | roots apply flow (§14) as designed |
| OpenTofu GCS backend: lock created with does-not-exist precondition; lock id = object generation; unlock deletes with generation match | verified in OpenTofu source | automatic release of a dead execution's lock (§10) is a generation-matched delete |
| Development machine toolchain | `cargo` was not active and `tofu` / `buildx` were missing | pinned in `mise.toml`: Rust 1.100.0 (rustfmt, clippy), OpenTofu 1.13.11, standalone `buildx` 0.39.1 (works without the docker CLI plugin; verified exporting a `FROM scratch` stage with `--output type=local`) |

## 18. Roadmap (suggested; the build may reshape it)

1. Skeleton: workspace, CI, local adapter, fake GitHub, `stack-up`, the converge
   loop end to end with one service and a trivial stack, MCP `create`/`get`/`wait`.
2. Full core: receipts, journal semantics, supersession, reconciler, failure
   handling and fault injection, trust and approvals, builds and bundles.
3. All surfaces: REST, CLI, GitHub App comments and mirroring, skills.
4. GCP adapter and `bootstrap/gcp`, example stack, GCP acceptance.
5. Long-lived roots.
6. Documentation complete, first release.
