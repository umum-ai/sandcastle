# Sandcastle — Product Requirements

Status: draft 1 · Owner: umum-ai · License: Apache-2.0

## 1. Problem

A product that lives in several repositories (an API, a web front end, a worker,
an infrastructure repository) cannot be tried out from one pull request. To test
"the API from PR #76 with the web app from main and the worker from PR #66" a
person or an AI coding agent needs a real environment: images built from those
exact commits, infrastructure applied, the database migrated, health checked,
and the whole thing torn down when nobody needs it any more.

The existing options do not fit a small team:

- Hosted preview-environment platforms (Bunnyshell, Release, Signadot, Shipyard,
  Northflank, Qovery) are paid, mostly Kubernetes-only, and keep you on their
  infrastructure.
- Open-source preview tools (PullPreview, Preevy, Coolify, Dokploy, Okteto,
  Argo CD's PR generator) handle one repository, a VM, or a Kubernetes cluster.
  None composes several repositories by ref.
- IaC pull-request tools (Atlantis, Digger) apply Terraform but do not build,
  compose, migrate, probe or expire anything.
- Gluing it together on GitHub Actions burns the 2,000 private-repo minutes of
  the Free plan within days once agents use it, and waiting on other runs
  across repositories is fragile.

## 2. Goals

1. Create, update and destroy an ephemeral staging composed of chosen refs of
   several repositories, from one GitHub comment.
2. AI agents are first-class users: the same comment interface, a structured
   machine-readable result, safe concurrent use by several agents.
3. Survive crashes and upgrades of the tool itself in the middle of a deploy,
   with no manual lock clearing.
4. Different stagings run in parallel; commands for one staging serialize, and
   the latest command wins.
5. Spend no GitHub Actions minutes; build only what changed.
6. Run as a self-hosted instance per project; the project owns its cloud,
   state and credentials.
7. Replace Digger-style plan/apply for long-lived infrastructure roots (second
   milestone), so a project needs one tool, not two.

## 3. Non-goals

- A PaaS, a dashboard, a database-as-a-service or a secrets manager.
- Kubernetes or VM runtimes inside the tool. What a staging consists of is the
  adopter's OpenTofu stack; the tool passes it images and refs.
- Production deployment or promotion of staging images to production.
- An HTTP API besides GitHub comments (until someone needs it).
- Supporting Terraform beyond letting it be selected (see §9.3).

## 4. Users and core scenarios

- **Developer**: comments `sandcastle create api=#76` on an issue; gets a status
  comment with URLs within minutes; `sandcastle destroy` when done.
- **AI agent**: does the same through the GitHub API (or the CLI), parses the
  result block, runs its tests against the URLs, and leaves the TTL to clean up.
- **Approver** (a human): approves changes to privileged infrastructure code and
  to the tool's configuration with one comment.
- **Operator** (whoever installs the instance): follows the installation guide
  once; afterwards changes behaviour only through the config file in git.

## 5. Product shape

### 5.1 The public project

- Repository `umum-ai/sandcastle`, Apache-2.0.
- One Go binary, `sandcastle`, with three entry points: `serve` (the GitHub App),
  `converge` (the deploy executor) and the CLI.
- CI on the public repository builds, tests and publishes a public multi-arch
  image `ghcr.io/umum-ai/sandcastle:<version>` and signed release binaries.
- The repository ships the `bootstrap/gcp` OpenTofu module that creates an
  instance, plus an example stack.

### 5.2 An instance

Each adopting project runs its own instance in its own Google Cloud project:

- its own GitHub App (created through GitHub's App manifest flow);
- the published image deployed as a Cloud Run service and a Cloud Run job;
- its buckets, service accounts and secrets, created by `bootstrap/gcp`, which a
  human applies once. Sandcastle never manages its own infrastructure.

## 6. User-facing surface

### 6.1 Commands (a comment of its own, on an issue or pull request)

| Command | Who | Effect |
|---|---|---|
| `sandcastle create [name] [svc=ref …]` | allow | create, or converge an existing staging to the new composition |
| `sandcastle destroy [name]` | allow | destroy |
| `sandcastle status [name]` | allow | current state |
| `sandcastle list` | allow | live stagings of this instance |
| `sandcastle approve <id>` | approvers | approve the pending infrastructure code shown in a status comment |
| `sandcastle approve-config <id>` | approvers | activate a new config revision |
| `sandcastle unlock <name> <lock-id>` | approvers | last-resort lock release (see §8) |
| `sandcastle apply <plan-set-id>` | approvers | milestone 2: apply a long-lived root |

`ref` is `#<PR>`, a branch or a commit SHA. The name defaults to one derived
from the issue or PR (the *basis*). Not provided on purpose: `cancel` (destroy
or a new create does it), `recreate` (destroy + create), `--reset-db`.

### 6.2 Composition resolution

Fixed order per service: explicit `svc=ref` > open PRs linked to the basis
(newest per repository) > a branch with the same name as the basis PR > the
default branch. Refs are resolved to commit SHAs once, at admission. PRs from
forks are refused; ambiguity is an error, not a guess.

### 6.3 Status comment and result

Every command gets one reply comment, edited in place as the run progresses.
It ends with a fenced, versioned `sandcastle-result/v1` block (schema compiled
into the release):

```yaml
slug: si-0214
status: ready            # ready | failed | destroyed
basis: acme/platform#214
composition:
  api: {requested: "#76", sha: 3f9c…}
  web: {requested: main, sha: 81aa…}
digest: 95700604398d
urls: {web: https://…, api: https://…}
phases: {resolve: 2, build: 140, apply: 95, migrate: 12, probe: 20}
builds: [https://console.cloud.google.com/cloud-build/builds/…]
error: null
```

*Awaiting approval* and *needs attention* render as `failed` with the reason in
`error`.

### 6.4 CLI (milestone 2)

`sandcastle create --issue org/repo#N api=#76` posts the comment as the calling
GitHub user and tails its reply. One authorization path, and the audit trail
stays in the issue. Agents without an issue open one.

## 7. Architecture

```
GitHub ──webhook──▶ sandcastle-app (Cloud Run service, scale to zero)
                      │ verify, authorize, resolve, record, reply
                      ▼
                    GCS records ◀──────────────┐
                      │ start                  │ journal, bundles, index
                      ▼                        │
                    sandcastle-run (Cloud Run job, one execution per staging)
                      ├─▶ Cloud Build (images and asset bundles)
                      ├─▶ tofu (or terraform) apply/destroy, state in GCS
                      ├─▶ migration jobs inside the staging
                      └─▶ HTTP probes
Cloud Scheduler ──every 5 min──▶ sandcastle-app /reconcile
```

### 7.1 Components

- **sandcastle-app** — receives webhooks, authorizes, resolves refs, writes
  records, posts replies, starts executions, and runs the reconciler. The only
  holder of the GitHub App private key. Hands the executor short-lived
  installation tokens: read-only contents on the configured repositories, and
  issue write on the basis repository.
- **sandcastle-run** — one execution converges one staging. No automatic
  retries in the job itself; the reconciler is the only retry mechanism.
- **Cloud Build** — builds images and static asset bundles with BuildKit and a
  shared registry cache. The executor uploads the source tarball fetched at the
  pinned SHA; no GitHub credential enters the build.
- **Storage** — three buckets: TRUST (approvals and the active config pointer;
  only the app writes it), CONTROL (receipts and journals), STAGING (OpenTofu
  state, bundles, build index).

### 7.2 Durable records

All writes are conditional on the object generation (compare-and-swap).

- `receipts/<comment-id>` — one per command: actor, basis, requested refs,
  state (received | admitted | rejected | superseded | done), reply comment id.
  Written first; every reply is reconciled from it. Replies carry a hidden
  marker so a reply whose creation response was lost is found, not duplicated.
- `journal/<slug>` — the whole in-flight state of one staging:
  - `desired`: seq, op (up | down), pinned SHAs, component digests, receipt;
  - `observed`: seq, status, current step, phase timings, outputs, error,
    starts for this seq;
  - `lease`: the execution converging it;
  - `applies[]`: every apply attempt with its execution and outcome
    (running | ok | failed);
  - `bundles`: last good and pending;
  - `watermark`: the newest admitted command, so a stale command can never be
    replayed as the newest;
  - `expires_at`, tool release.
- `builds/<key>` — the build index: artifact digest and build link.
- `bundles/<digest>` — everything needed to re-apply or destroy (§7.4).
- `trust/<component-digest>` and `config/current`.

### 7.3 Converge

A command only changes `desired`. An execution:

1. takes the lease (re-entrant for itself; exits if another live execution holds it);
2. checks trust (§9.1) — untrusted code stops the run at *awaiting approval*;
3. builds what is missing (§7.5);
4. writes the bundle, marks it pending, records the apply attempt as running;
5. applies; marks the attempt ok or failed;
6. runs the migration jobs the stack declares (always; migrations are required
   to be replay-safe — their own history table and lock);
7. probes until healthy or the deadline;
8. records the terminal status and releases the lease in one write, then
   updates the reply.

Between steps it re-reads the journal. A newer command makes it finish the
current step (never interrupting an apply or a migration), mark the older
command superseded, and start again from step 1. Destroy (`op=down`) skips the
trust check and the current composition entirely: it uses the recorded bundle,
then verifies that the state is empty and that no resources labelled with the
slug remain.

### 7.4 Bundles

A bundle is exactly the files of the approved components, the tfvars (image and
asset digests), and the IaC binary name and version. Assets are referenced by
digest and pulled again when needed. A bundle never depends on a branch still
existing, and destroy always runs with the binary version the staging was
created with. Retained bundles and live journals pin their artifacts against
cleanup.

### 7.5 Builds

- Key = hash of the build context's git tree, the Dockerfile, the target, the
  build arguments (after `{slug}` templating), the output kind and the builder
  version. Floating base-image tags are accepted drift.
- A cache hit is only a `builds/<key>` entry written by the executor. Registry
  tags are never trusted.
- A miss is claimed with a conditional create of `builds/<key>`; the claimant
  submits one Cloud Build tagged with its attempt id; other stagings needing the
  same key wait for it. A lost submit response is recovered by the attempt tag.
- The commit SHA reaches the service at runtime (as a module input), never as a
  build argument, so identical contents are built once.
- Static assets: a Dockerfile stage exported with `--output type=local` and
  pushed as an OCI artifact; pulled into a local directory before apply.
- A sweeper deletes artifacts older than twice the TTL that nothing references.
- The shared build cache is one trust domain for all stagings — accepted; staging
  artifacts are never promoted to production.

## 8. Failure and restart behaviour

Nothing lives in process memory. Every situation below is recovered
automatically unless it says otherwise.

| Situation | Behaviour |
|---|---|
| The app crashes or is redeployed | Running executions are separate jobs and are unaffected. Webhooks that failed while it was down are redelivered by the reconciler from GitHub's delivery log; receipts make redelivery idempotent. |
| The executor dies (OOM, node loss, timeout, image update) | The journal shows `desired.seq ≠ observed.seq` with a dead lease holder; the reconciler starts a new execution, which converges from the top. |
| …during a build | The build runs in Cloud Build and continues; the new execution finds it by attempt tag or the finished artifact in the index. |
| …during apply | The attempt is `running` with a terminal execution. Only the executor's service account can write staging state (enforced by IAM), so the lock belongs to a dead execution: it is released automatically after checking its generation, and the same pending bundle is applied again. A resource created but not yet recorded ends in *needs attention* with the resource and the import command. The executor stops the IaC binary gracefully ten minutes before the job timeout so this stays rare. |
| …during migration | The migration job runs on its own; the new execution waits for it or reruns it (replay-safe by requirement). |
| …during probes or reporting | Repeated; the reply is re-rendered from the journal. |
| A failed apply | Does not wedge the staging: the next command applies its own bundle; the failed bundle stays as a destroy source until a later apply succeeds. |
| A new release mid-deploy | The running execution finishes on its image; the next one converges from the current state. The journal schema only grows; destroy uses the bundle's recorded binary version. |
| Repeated crashes | Three starts for one seq → `failed`, loudly in the reply. A new command retries. |
| Truly ambiguous outcome | *needs attention* with exactly what to inspect; cleared by a new command from an approver. `unlock` remains as a last resort when an unknown writer holds the lock. |

## 9. Security and trust

### 9.1 Who may run what

- `allow` (humans and agent accounts) may create, destroy and inspect stagings.
  Only comments from accounts with write access to the basis repository count;
  bot comments and edits are ignored; fork PRs are refused.
- **Service code** runs only in the build context (Cloud Build, builder account)
  and in the staging's runtime context (runtime account). Any allowed PR may
  supply it.
- **Infrastructure code** runs with deployer rights, so it runs only when a human
  approved its exact content. A *component* is an IaC entry directory (the stack,
  or a service's module directory) with its local module closure, its remote
  modules (only from repositories listed in the config, pinned to a commit), and
  the provider lock. Its digest covers contents, role, paths and dependency
  edges. A component is trusted when `trust/<digest>` exists. There is no
  "matches the default branch" shortcut: on GitHub Free nothing stops an agent
  from merging to main. One approval covers every staging using that content.
- The status comment lists untrusted components with links to their diffs and an
  approval id (16 hex of the pending manifest digest); `approve <id>` succeeds
  only if the pending manifest is still the one shown. Waiting stagings restart
  automatically after approval.
- Only approved files are materialized in a bundle, so approved code cannot read
  unapproved files from the same repository.

### 9.2 Configuration trust

The config file lives in a control repository chosen at install time. Changes
take effect only after `approve-config <id>`; until then every reply shows
"config pending". Approvers are set at install time in the app's environment,
not in the config. Environment variables passed to the IaC run are limited to
`TF_VAR_*` and a closed list of provider credentials.

### 9.3 Identities

| Account | Can | Cannot |
|---|---|---|
| app | start the job, read the App key, write TRUST and CONTROL | touch staging resources |
| deployer (job) | everything the stack needs in the project, STAGING bucket, Cloud Build submit, act as builder and runtime, read listed secrets | write TRUST (IAM condition), read the App key; it has no workload-identity bindings, so no workflow can impersonate it |
| builder | read uploaded sources, push images and cache, read package registries | anything else |
| runtime | what the application needs; runs migrations | deploy |

The deployer is deliberately powerful; that is why it is a separate service that
runs only approved code. Long-lived roots (milestone 2) get their own plan and
apply accounts and bucket.

## 10. Configuration

One file in the control repository, active through `config/current`:

```yaml
version: 1
gcp: {project: acme-staging, region: europe-west1,
      images: europe-west1-docker.pkg.dev/acme-staging/sandcastle,
      cache: europe-west1-docker.pkg.dev/acme-staging/sandcastle-cache}
iac: {binary: tofu, version: 1.11.2}      # or terraform — supported, not maintained
allow: [alice, acme-agent]
limits: {stagings: 6, ttl: 72h}
repos: [acme/infra, acme/api, acme/web]   # everything sandcastle may fetch
env: {TF_VAR_cloudflare_account_id: "…"}
env_secrets: {CLOUDFLARE_API_TOKEN: sm:cf-staging-token}
build_secrets: {pkg_token: builder-access-token}
read_state: [gs://acme-tf-state/foundation]
stack: {repo: acme/infra, path: stacks/staging}
services:
  api: {repo: acme/api, module: deploy/terraform,
        build: {dockerfile: Dockerfile, secrets: [pkg_token]}}
  web: {repo: acme/web, module: deploy/terraform,
        build: {dockerfile: Dockerfile, target: assets, output: assets,
                args: {PUBLIC_URL: "https://{slug}.staging.acme.dev"}}}
roots: []                                  # milestone 2
```

**Stack contract.** The stack references service modules by literal relative
path `../svc/<name>` (the bundle layout). Inputs: `slug`, `images{svc}`,
`assets{svc}` (local paths), `refs{svc}` (commit SHAs). Output:

```hcl
output "sandcastle" {
  value = {
    urls    = { web = "https://…", api = "https://…" }
    migrate = ["si-0214-api-migrate"]                  # jobs, in order
    probes  = [{ url = "https://…/health", status = [200],
                 contains = var.refs.api, timeout = "10s" }]
  }
}
```

Relations between services — URLs, environment wiring, per-staging databases,
DNS — live in the stack. Each service declares its own probes there.

## 11. Long-lived infrastructure roots (milestone 2, replaces Digger)

- Roots are selected by changed paths and include patterns and ordered by
  `depends_on`.
- Any plan of changed infrastructure code needs approval bound to the PR's head
  and base; a push invalidates it.
- The app creates the merge commit itself, plans it, shows head, base and the
  plan-set id; `apply <plan-set-id>` applies exactly that plan, then advances the
  base branch to the merge commit with a fast-forward-only update. If the base
  moved, the result is *applied, not merged* and a re-plan is required.
  Dependent roots are planned after their upstream apply and approved separately.
- A manual merge of an unapplied change turns the commit red and is recorded in
  a pinned drift issue; a nightly plan reports drift. Locks of roots are never
  released automatically (humans run IaC there too).

## 12. Documentation deliverables

- **Install guide**: prerequisites, `bootstrap/gcp`, creating the App with the
  manifest flow, first config and its approval, a smoke staging.
- **Configuration reference**: every key, validation rules, `sandcastle validate`.
- **Writing a stack**: the module contract, assets, migrations, probes, labels
  for teardown verification, an example stack.
- **Commands and result format**: for humans and for agents.
- **Operations**: failure behaviour (§8), upgrades, needs-attention playbook,
  costs and limits.
- **Security model**: §9 in full, including the accepted risks.

## 13. Milestones

- **M0 — spike (half a day of experiments)**: Cloud Run job executions pin the
  image digest; execution liveness via the API; finding a Cloud Build by tag
  after a lost response; BuildKit registry cache as the builder account; minting
  a short-lived token inside a build step; destroying from a restored bundle;
  redelivering App webhooks.
- **M1 — MVP**: §6.1–6.3, §7, §8, §9, §10, bootstrap module, `validate`, public
  CI and image, install guide and stack guide.
- **M2**: long-lived roots (§11), CLI, GitHub Deployments, `sandcastle init`
  (manifest flow helper), `sandcastle doctor` (resources outside state).

## 14. Acceptance criteria for M1

- Fault injection at each boundary — receipt→journal, journal→reply, claim→build
  submit, mid-apply kill, mid-migration kill — recovers without manual action.
- Two agents creating different stagings concurrently both succeed; two commands
  for one staging end with the latest composition.
- A staging created by release N is destroyed by release N+1 after its TTL.
- A PR changing only a local module of the stack waits for approval.
- A command from a non-allowed account, a bot or a fork PR changes nothing.
- Zero GitHub Actions minutes used by the instance.

## 15. Open questions

- Is Cloud Run + Cloud Build the only control-plane target for M1? (Assumed yes;
  the stack itself can target any provider.)
- Command word: `sandcastle` only, or also a configurable alias?
