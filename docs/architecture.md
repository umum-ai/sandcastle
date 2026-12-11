# Architecture

The parts of Sandcastle, the area each owns, which depends on which, and the
path of a request through them; how each area works inside is in the document
the [map](../CLAUDE.md#the-documents) names for it.

## The parts

One repository, one Cargo workspace, one binary `sandcastle` (`serve`,
`converge`, `reconcile` and [the CLI](cli.md)). Adapters plug into the same
operations. Each cloud deployment has its own bootstrap module.

| Part | Area it owns |
|---|---|
| `crates/sandcastle` | the binary: `serve`, `converge`, `reconcile` (each started from the instance settings, `--settings`, on the adapter of their `cloud.adapter`, `local` or [`gcp`](gcp.md) (`serve.rs` picks it; `gcp.rs`, `gcp/converge.rs`, `gcp/remove.rs` and `gcp/liveness.rs` put the gcp adapter together), and acting on GitHub as the App with its id and key from the secret area, but `converge` on `gcp`, which reads with the token it was given: [the App](app.md#the-apps-credentials)), `root-run`, `root-apply` and `drift-run` (a plan set's root run, its apply run and a drift plan, each with the tokens it was given alone: `local/root_run.rs` and `gcp/root_run.rs`, [root runs](root-runs.md#the-root-run), [gcp roots](gcp-roots.md#the-runs)), the fake GitHub of the stand and its App key (`app-key`), the client commands of [the CLI](cli.md) and its offline `validate`; it puts the adapters and the core together |
| `crates/sandcastle-core` | the domain model and records, the [staging operations](rest.md#calls) and the converge run, [the config](#the-config) and its approval, [trust](trust.md), [builds](builds.md), [bundles](bundles.md), [removal](removal.md), [reclamation](reclaim.md), refresh tokens, the replies to commands by comment and their publishing ([github](github.md)), a pull request's long-lived roots: their selection, record, merge commit, root runs, plan sets, applies, the base's advance, their status and reply (`roots`, [roots](roots.md)), the Store and the other [provider traits](how-to/cloud-adapter.md), the injected clock, the fault-injection points |
| `crates/sandcastle-server` | the ways in: `/v1/health`, [REST](rest.md) under `/v1`, the MCP server at `/mcp`, the token endpoint, the browser flow and the discovery documents of [authentication](auth.md), the links to full output, GitHub's webhook: the commands by comment ([github](github.md)) and the pull requests' deliveries ([roots](roots.md)) |
| `crates/sandcastle-github` | the GitHub client: repository contents (default branch, ref to SHA, the tree at a SHA), the account a GitHub token names, the GitHub App's user authorization, a branch by name (`branches/{name}`), a pull request's head (its SHA, branch and fork), its revision (head, base branch, count of changed files) and the files it changes (every page), the GitHub App authenticating as itself (its JWT, each repository's installation, the installation tokens renewed before they expire and minted anew on a 401: `installations`), the bot's issue comments and collaborator permissions (`Bot`, with the installation's token), the commit statuses and the issue of the drift report (`drift`), the App's webhook delivery log and its redeliveries, and the fetcher of clients' metadata documents |
| `crates/sandcastle-iac` | running the stack with the bundle's binary, [`tofu` or `terraform`](bundles.md#the-iac-binary), on the local backend or, on Google Cloud, the `gcs` backend with native locking off (`gcs.rs`, [gcp](gcp.md#builds-state-and-remnants)), and the plugin cache of each run ([bundles](bundles.md#the-provider-plugin-cache)); the plan of a long-lived root in its own directory with its own backend, and the apply of a saved plan (`plan.rs`, [root runs](root-runs.md#the-root-run)) |
| `crates/sandcastle-local` | the local adapter: a filesystem Store, child processes as executions, `buildx` on the local Docker, HTTP probes, the stand's OCI registry and its gate, the secret area, the instance's env file (`env_file`, the local `Secrets`), the shared states a config reads (`read_state.rs`, the local `SharedStates`), the fake GitHub (and its stand mode on Cloud Run) |
| `crates/sandcastle-gcp` | the [Google Cloud adapter](gcp.md), on the APIs' REST endpoints: the credentials, the Store on Cloud Storage, the processes' identities and records (`process`), the executions on Cloud Run jobs (`executor`), the builds on Cloud Build (`build`, its asset publishing step `publish.sh`), the images on Artifact Registry (`images`), the asset bundles there (`assets`), the state locks on the state bucket (`state`), the migrations on the stack's Cloud Run jobs, their output from Cloud Logging (`jobs`), the labelled Cloud Run services and jobs (`remnants`), the adopter's secrets on Secret Manager (`secrets`, [gcp secrets](gcp-secrets.md)), and the in-process doubles of the APIs (`double`, feature `double`, tests only) |
| `bootstrap/gcp` | the OpenTofu module that makes an instance in a Google Cloud project: its identities, buckets, repositories, secrets, settings, `serve` and its Cloud Run jobs, and the image ([gcp](gcp.md#the-bootstrap-module)) |
| `xtask` | the runner of the gate (`xtask ci`) and of the test tasks (`xtask test`), and their time budgets; what a release publishes and how (`xtask release`, [release](release.md)) |
| `scripts/` | the gate's entry (`ci.sh`), [the stand](../demo/README.md) (`stack-up.sh`, `stack-down.sh`, `stack-lib.sh` and its parts in `stack-lib/`) and [the Google Cloud stand](../demo/gcp.md) (`gcp-up.sh`, `gcp-down.sh`, `stack-lib/gcp.sh`) |
| `demo/` | the demo project the stand's fake GitHub serves |

## Which depends on which

The core (`sandcastle-core`) depends only on provider traits
and on an injected clock; an adapter (`sandcastle-local`, `sandcastle-gcp`)
implements them. `sandcastle-server`, `sandcastle-github`, `sandcastle-iac`,
`sandcastle-local` and `sandcastle-gcp` each depend on the core and on no other crate of the
workspace; the binary `sandcastle` depends on all of them. The core sends no
request of its own, but holds for the adapters the one reading of an HTTP
answer (`answer.rs`: which fault may pass, what an error shows) beside the
rule that asks a read again (`again.rs`,
[the reads of a run](builds.md#the-reads-of-a-run)).

## The path of a request

A caller reaches `serve` over MCP or [REST](rest.md) ([the CLI](cli.md) calls
REST), with an access token of [authentication](auth.md). The surface calls
the core operation, which reads the current config. Without an approved
config, staging operations return `no_config`. For a create or destroy,
`Ops::command` writes `receipts/<request-id>` before admission. A create pins
refs once. The conditional write to `journal/<name>` allocates the seq
and records the request id, so a crash before the receipt gets its answer
cannot cause a second admission. The caller gets the handle or refusal
after admission (HTTP 200 for a successful REST request). A comment
delivery can return 202 before its reply reaches GitHub.

The Store is the recovery boundary. Each write and delete compares the
generation read, with generation zero reserved for creation. The journal
keeps the current command, result, lease, pending apply and bundle references
together. Reply ids live in [reply records](app.md#replies-and-how-they-are-published).
The [record kinds](upgrades.md#the-kinds-of-records) describe what each
adapter persists.

`serve` admits commands and records them in the Store; one `converge`
execution per staging does the work (build, apply, probe) and records the
terminal status. The latest admitted command wins: a staging has at most one
execution at a time (the holder of its lease in the journal, taken by the
execution and released in its terminal write), which reads the journal
between steps and converges the newest seq; older ones end superseded,
and the admission of the newer seq marks the receipt of a pending older one
`superseded`, its answer kept for retries; a receipt not yet settled then
is written again unchanged, so that its admitter's conditional write of the
answer fails and reads the journal's record of superseded seqs before it
writes `superseded` (or, its admitter dead, its recovery reads the same);
an `admitted` receipt whose mark was lost with the newer seq's process is
marked `superseded` by the next reconciler pass from the same record.
A command issued before the newest one admitted for its name never
becomes the newest: the journal's watermark (the newest second a command
was admitted in, a comment's `created_at` or the receipt's time otherwise,
and the greatest comment id admitted in it) is checked in the same
conditional write that would admit a create or a destroy, and a stale
command ends `superseded`, allocating no seq
([GitHub](github.md#the-newest-command-wins)).
Different stagings converge in parallel, at most `limits.stagings` live.

An execution reads the current config when it starts and finishes on it,
also across the seqs it moves on to; a config approved meanwhile applies to
the executions started after. On a fresh create or update, `converge`
computes component digests from the pins and checks [trust](trust.md)
before it [builds](builds.md) anything. It prepares the assets, shared
states and IaC binary, takes the [state lock](bundles.md#the-state-lock)
and records the [bundle](bundles.md) as pending before running the apply.
It releases the lock, runs each declared migration in order, then probes
until healthy or the deadline. A newer command takes over between steps,
never partway through an apply or migration. Migrations can run again after
a crash and need their own lock and history table.

Destroy uses the recorded bundles under the same lock, independently of
current refs and approval. Success requires both an empty state and no
labelled resources left in the adapter's inventory (Docker containers or
Cloud Run services and jobs). A lock of an unknown writer
ends the seq `needs_attention`, which an approver clears with `unlock` or a
new update or destroy. Under that lock, before the apply runs (a replay
included), the execution lists the containers labelled with the staging
(`Remnants`, with their ids) and asks the `IacRunner` which of them its
state does not hold: `sandcastle-iac` reads the ids of the managed
`docker_container` resources from the state file, running no command, and
writes for each container outside it a `sandcastle import` from the
recorded bundle (`local/import.rs`). On `gcp` the check covers labelled
Cloud Run services and jobs, each with a
`sandcastle import` and a `gcloud` delete ([gcp](gcp-recovery.md#remnants)). A
replay first removes those its dead start created (`Remnants` gives each
one's creation time and whether the instance's identity made it: created
since the lease's `first`, the seq's first start), each only while it is
the one found (`Remnants::remove`), then applies. Any other one ends the seq
`needs_attention` (`outside_state`), nothing applied, the bundle
referenced by the journal so that a destroy runs from it once a container
is imported; an approver's new update checks again. `get`, `wait`, `list` and `logs` read the Store.

A comment on a GitHub issue or pull request reaches `serve` as a signed
webhook delivery ([the App](app.md#the-webhook-and-its-signature)). `serve` checks the signature, the
comment and its author (`allow`, and the collaborator permission it reads
from GitHub as the App), on a pull request reads the PR (a fork's
answers every command `fork_pr`), answers `status` or `list` as `get` and
`list` do, and
writes the record of the command and its reply (`replies/<comment id>`)
before it posts the reply as the App's bot. A `create` or `destroy` is
admitted after that record, as the same core operation as over MCP and REST
under the comment's id (its receipt), the issue or PR as its basis; a
basis composes, at admission, each service not overridden from the newest
open PR of its repository linked to the basis (`GitHub::open_pulls`, its
body read by `Basis::closed_by`), else (a PR basis) its repository's branch
named like the PR's head branch (`GitHub::branch`, which finds branches
only), else its default branch; an approver's `approve`, `approve-config` or
`unlock` runs the core's operation once, after its record is written, and
records its answer (`Privileged`; a record left without one by a crash is
answered "may not have run", never run again); after each reconciler
pass (`serve`'s background loop, or on `gcp` the scheduled `sandcastle
reconcile`), the replies owed are published: a record left without its
receipt is admitted and the reply edited as its seq moves on
(`Ops::publish`).

A `pull_request` delivery (`opened`, `synchronize`) reaches the same
endpoint: `serve` reads the PR's head, base and files from GitHub and
selects its roots on the current config (`Ops::pull_request_delivered`),
records them (`roots/prs/<id>`) and writes the PR's one roots reply, which
the same passes publish ([roots](roots.md)). Once an approver approved the
PR's id, a pass makes its merge commit, then claims the root run of each
plan set due (`roots/run/runs/<set id>`; the first set holds every selected root
with no selected upstream root), mints its token (contents read of the PR's
repository alone) and starts it through the `Executor`'s `start_root`:
`sandcastle root-run`, on the local adapter a process without `serve`'s own
variables that never opens the secret area, on Google Cloud an execution of
the roots job (`RootRun` of the core). The run takes its lease
(`roots/lease.rs`, shared with the apply and drift runs), checks the merge
commit out with that token, plans each root with `IacRunner::plan`
(`sandcastle-iac`'s `plan.rs`:
`init` and `plan -out` in the root's directory of a copy of the checkout,
its own backend), keeps the outputs behind links, the plans and the
dependency lock files in the Store, saves the plan set (with the exact
binary) and names it on its record. A pass puts the set on the PR's record
while its approval, merge commit and live head are current
(`roots/publish.rs`) and publishes the reply, the live head read again
before each post or edit of a reply showing a plan set
(`replies/publish.rs`).

An approver's apply of a set (`Ops::apply_set`, `roots/apply.rs`) is one
write of `roots/applies/<set id>`; a pass reads the PR's live revision
(`roots/start.rs`), claims the apply run in that record, mints the same
read token and starts it through `Executor::start_apply`: `sandcastle
root-apply`, launched as `root-run` is (`RootRun::apply`,
`roots/applying.rs`). The run finds the binary of the plans, checks the merge commit out and applies each root from its saved
plan with `IacRunner::apply_plan` (`init -lockfile=readonly`, then `apply`
of the plan file, in a copy of the checkout), writing each root's outcome
on the record. A pass asks the `Executor` whether an apply run lives and
ends one reported dead (`roots/publish.rs`); once every set has an outcome
for each root, the roots whose upstream roots are all applied are planned
together in one set by a new root run, which voids the older sets. Once
every selected root is applied, a pass advances the PR's base branch to
the merge commit with the write token by `GitHub::advance_branch`
(GraphQL `updateRefs`), or records the merge it finds done, or takes the
selection again on a base someone moved, the applied roots
`applied_unmerged` (`roots/advance.rs`). `GET /v1/roots/{owner}/{repo}/{number}`
(`sandcastle-server`'s `rest/roots.rs`) and `sandcastle roots` read a PR's
roots (`Ops::roots_status`, `roots/status.rs`).

## Faults of the Store

A call to the Store fails when it answers an error, the connection breaks or
nothing moves in it ([gcp](gcp.md)): `StoreError::Io`, kept in the error's
chain, where `store::faulted` finds it. A write refused because the record
changed meanwhile (`Conflict`) is none.

In a staging's run such a fault fails no seq: the execution ends as a crash
(`Stop::Store`), the seq still `converging`, the fault kept in the lease
where that can be written. The next pass counts the start as dead and
launches the next, as after any death; the failure after the third start
names the last one's fault. An error does not prove that a write was not
made, so each start goes by what the record says: a terminal status written
stays, with the lease released in the same write; a bundle still pending is
applied again; a build is found by its attempt's tag and not built again. The
files of a local asset build die with their execution.

These stop nothing: the release of the state's lock, a renewal of the lease
(tried again, in a task of its own that no blocked call holds up), the output
of a failure that cannot be kept, and the removal of a staged context. The
failure of a tool, and a read of another service whose repeats are used up,
end the seq `failed`.

The record of a state's lock, the staged contexts and the state objects in
Cloud Storage go through the same port, and their faults are the Store's (the
lock of a long-lived root's own state aside, an outside read). On
the local adapter a lock file that cannot be read fails the apply.

The runs of long-lived roots: a plan run ends as a crash, as here; an apply
run and a drift run, which nothing starts again, wait the fault out ([root
runs](root-runs.md#a-fault-of-the-store-in-a-run)).

## The skills of the MCP server

The axum router mounts `rmcp`'s Streamable HTTP service at `/mcp` behind
[the bearer check](auth.md#audience-allow-and-the-challenge). The SDK handles
protocol 2026-07-28 and initialization for 2025-11-25 clients. The [six
tools](rest.md#calls) cover staging operations. Even a caller with an
approver's token has no tool for approving code, applying plans or unlocking
state. A failed run returns its step, error, excerpt and output links in
the tool result so an agent can investigate without consulting GitHub.

The server exposes `use-sandcastle` and `adopt-sandcastle` through `rmcp`'s
`SkillCatalog` (`sandcastle-server`'s `skills.rs`): the extension
`io.modelcontextprotocol/skills` in `server/discover`, `skills/list`,
`skills/get`, and each file as the resource `skill://<skill>/<file>`; the
server's `instructions` condense the same guidance. The directory is the one
the environment variable `SANDCASTLE_SKILLS_DIR` names, else the workspace's
`skills/` at its compile-time path; it is read once, when the router is
built, never per request. A directory that cannot be read does not stop the
server: it lists no skills.

## The reconciler

The reconciler is a pass of `serve`'s background loop and of `sandcastle
reconcile` (one pass on demand). On `gcp`, `serve` runs no loop: the
reconcile job's pass, every 5 minutes and at once when the roots' flow can go
on, is the reconciler there ([passes](gcp-passes.md)). `serve` runs a pass at its start, then waits
the current config's `limits.expiry_interval` (its default, 5m, while nothing
is approved); a config's approval wakes a waiting loop, so the approved
interval applies at once. What lets the roots' flow go on ends the wait with
a pass at once: a root's approval, an apply admitted, an unlock, a drift plan
asked for, a `closed` or `reopened` delivery; a pass that changed a PR's
record, the holds or the drift, which may have made another step possible (one
that waits for a person, GitHub or a grace period changes none of them, and
the next pass is the interval's); and the end of a run. Each pass names the
root, apply and drift runs it starts or finds unfinished, whatever process
started them; while one is named the loop asks every 2 seconds whether it
ended, by its record or the `Executor` (`roots/follow.rs`), which is no pass,
and runs a pass once one did. With none named it asks nothing.

A pass first reads the control repository's config
([below](#the-config)); a read that fails is reported on stderr and changes
nothing. Then it redelivers the GitHub App's failed webhook deliveries
([app](app.md#failed-deliveries-and-their-redelivery)): it reads the App's
delivery log, as the App, back three days and asks once for each delivery
that failed and was never delivered; a log it cannot read is reported on
stderr the same way. The rest of the pass runs on the current config (the default limits
while none is approved): it resumes receipts, restarts a seq waiting for approval on
content now trusted, queues expiry (the destroy's events open with `expired`, its `by` naming
the pass and its process: `sandcastle reconcile <process id>`) and the `down` of a staging whose basis
closed ([github](github.md#when-the-basis-closes); neither for a staging in
`needs_attention`, which keeps its slot and waits for an approver) and starts a new execution for a staging
whose desired seq is not reached and whose lease holder is dead (the
`Executor` tells, also for an execution an earlier `serve` launched; it never
restarts a seq in `needs_attention`, even when its cause is gone). A start
is counted when it is launched; when the third start of one seq dies, the seq
ends `failed` at the step `start` ("the execution of seq N crashed again and
again: …").

A launcher claims the lease (its `launcher`, `key`, `start`) before the
launch, and a claim without a holder is left alone while its launcher lives,
whatever else is found. Once the launcher is dead, the pass asks the
`Executor` what became of the key. The launch begins when the executor
durably marks the key, before the spawn: the local executor writes an empty
`<logs>/launches/<key>` and syncs it and its directory entries (`launches`
and any directory created for it), spawns `converge` with `--launch <key>`
in its argv, then writes the id to `<key>.tmp`, syncs it and renames it over
the mark, so a host crash leaves the mark or the record, never neither.
So the pass finds one of three things. An execution (by its record, or a
live process by its argv): alive, it is recorded in the lease and not
doubled; dead, its start is counted (`dead_holder`). A mark and no execution
alive or recorded (the launcher died after the mark, the child dead or
never spawned): the start is lost and counted as a dead one, logged as
`execution_started` then `lost_start`. No mark (the launcher died after its
claim and before the mark): the launch never began and the same start is
claimed again, uncounted. So a launcher crash may cost a seq one start, and
no seq restarts without bound.

The lease names the launch key of the one start that may run: the pass
writes the next start's fresh key into the lease before it launches it, and
`converge` takes the lease only when its `--launch <key>` is the lease's,
in a write conditional on the generation read; any other start (one counted
dead and replaced, its container run late) exits before it writes
anything. Every take, renewal and release of the lease is such a write, so
a pass counting a start dead and a late container taking the lease cannot
both win. Where the `Executor`'s report of an end is proof of death (the
local adapter: docker, the process's exit) that report is all a pass reads.
Where it is not (`gcp`: Cloud Run may report an execution cancelled and
still run its container), the holder renews the lease every 30 s
(`LEASE_RENEW`) while it runs, and a holder the `Executor` reports ended
counts dead only once its last renewal is 90 s old (`LEASE_LIVENESS`, the
repository's choice, as for processes' records); one that exits without its
terminal write ends its renewals as it exits, and counts dead at once
([gcp recovery](gcp-recovery.md#recovery)). Each start's `execution_started` event names who launched it
(`serve`, `sandcastle reconcile`, the request that admitted its seq);
`sandcastle reconcile` prints first `pass of sandcastle reconcile <process
id>` (the text an `expired` event's `by` carries), then one line per thing its pass did (a config
made pending or withdrawn and each redelivery asked for among them), or that there was nothing to do. The [sweeper and the removals](removal.md), then the
[reclamation](reclaim.md), are steps of every pass. After each pass of its
loop, and so at its start, `serve` posts and edits the replies to commands
by comment still owed, and so does `sandcastle reconcile` after its one
pass: each reply under a claim in its
record that only a dead holder loses, each POST settled before another
([the App](app.md#replies-and-how-they-are-published)).

## The config

`serve`, `reconcile` and `converge` start from the instance settings, a local
file; the config is the control repository's file they name, in effect only
once [approved](trust.md#config-approval). One Store
record, `config/current`, holds it:

- the approved config, its id, the control repository's commit it came
  from and its content as approved. Every call, token exchange,
  browser-flow step, command and pass reads it at that moment
  (`Ops::current`), so an approval applies from the next one without a
  restart; nothing else is in effect;
- the pending config (its id, commit, link and problems, and its content
  when it has none) and every id once pending, so every process, a
  restarted one too, tells a stale id from an unknown one. Its problems are
  those of its bytes, judged once, and, when those are none, its reach
  problems (a secret of `env_secrets` or `build_secrets` the instance
  cannot reach, a `read_state` source unlisted, aliasing the stagings'
  state, writable by a run or missing: `SharedStates::reach`), judged
  again by every pass, also while its id stays, and at `approve-config`.

A pass reads the file at the head of the control repository's default
branch: bytes that differ from the current config's become the pending
config (one with the same id stays as it is), bytes equal to them withdraw
a pending config. The pass reads the record before it reads the file and
writes conditionally on that generation, so a slower read never overwrites
what a newer one wrote (it reads the file again); it writes after every read
that succeeds, changed or not, so a newer pass fences the older reads. A read GitHub has not
answered within 30 s on the clock has failed: it changes nothing, and the
rest of the pass goes on. `approve-config` checks the pending config and
promotes it in one write, conditional on the generation it read.
A seq's journal records the config current at its admission, against
which its pins were resolved: every execution of the seq takes its sources
(the stack, `repos`, the services) from it. Its runtime settings (`env`,
`env_secrets`, `read_state`, `iac`) are those of the config current when the execution starts, read
once before any step and kept across its handoffs to newer seqs; it
finishes on them, and a later execution reads the config current then. An apply replayed and a destroy
run from their recorded bundles.

The config has no rollback, history of approved versions, diff or revocation
operation. Inspect pending changes through `GET /v1/config` or `sandcastle
config`. There is no separate notification.

## The gate

The `ci` script of `t3.json` (`./scripts/ci.sh`) checks that every member
takes the workspace's lints and that no file the repository tracks is over
500 lines (except the generated workspace `Cargo.lock`), then runs clippy with warnings
denied, the handbook build and prose checks (`mise run docs:check`), the
tests, the commit hooks of `.pre-commit-config.yaml` over every
file and, where clippy found something, its own fixes, with the whole list
(`xtask/src/gate.rs`). A finding stops no later check: one run names them all.
What writes into the tree (the hooks' fixes, clippy's, both for the review loop
to commit) runs after the tests, which so judge the tree the run was given. A
check that could not be made (tests that do not build, the budget used up) is
named as left out. All within the budget of time; the GitHub workflow runs the
same on a budget of its own. A whole run takes at most `CI_BUDGET_SECONDS`: 300, the
default, is the local machine's, and GitHub's, 900, is set in
`.github/workflows/ci.yml`, whose guard against a hung runner is longer. One
test takes at most 20 seconds (`TEST_BUDGET_SECONDS`) in both places (decision 28).
The test tasks of `mise.toml` run through the same script, runner and budgets
(`./scripts/ci.sh test unit|acceptance <filter>`): only the tests cargo's
selection of the task holds whose name holds the filter, without the checks
before them or the doc tests; both refuse to run without a filter
(decisions 19 and 27).

### The lints

Clippy's lints are configured once, in `[workspace.lints.clippy]` of the root
`Cargo.toml` (decision 14): no `clippy.toml`, so every threshold is clippy's
default, and the gate's clippy (`--workspace --all-targets -- -D warnings`)
selects no lint of its own. A plain `cargo clippy --workspace --all-targets`
reports the same lints, as warnings.

- On: the groups `pedantic`, `nursery` and `cargo` (at a lower priority, so a
  single lint named there overrides its group), and
  `allow_attributes_without_reason`: an `allow` or `expect` without its
  `reason` is a warning, which the gate fails on.
- Off, each with its reason in the file: `restriction` as a whole (its lints
  contradict each other and idiomatic Rust, and clippy advises against the
  group), and `multiple_crate_versions` (dependencies bring several crates in two
  versions, syn 2 and 3, base64, getrandom, digest among them, which no code
  of the workspace can unify).

Every member takes them with `[lints] workspace = true`, the `xtask`
included, its `src/` and `tests/` alike: a warning is fixed in the code; an
`allow` or `expect` stays only where no code could satisfy its lint, with a
`reason` that says why. Where one file is compiled into two test binaries
(the server's harness, `tests/it/common/mod.rs`, which the CLI's tests include
by `#[path]`), what only the server's tests use sits in files beside it that
only the server's binary declares (`common/server.rs` and the files it names),
and an enum variant or a field the other binary never touches carries an
`allow(dead_code)` saying which binary uses it. `mod.rs` itself keeps the
`Harness`; each double and each group of helpers is a submodule of `common/`
it declares and re-exports (`pub use <part>::*`), so a test names everything
`common::X`. A test file over 500 lines is split the same way: the file keeps
the helpers its groups share, and each group of tests is a submodule in the
directory of its name (`stack_lib/`, `cli/`), so a test's path is
`<file>::<group>::<test>`.

### The checks of the members and the log

Before any other check, `xtask ci` asks cargo for the members
(`cargo metadata --no-deps`, so the `xtask` too) and reads each manifest
as TOML (`xtask/src/members.rs`): a member passes only when the effective
value of `lints.workspace` is the boolean `true`, whether a `[lints]` table,
a dotted key or an inline table sets it. A manifest without it, with an empty
`[lints]` table, with `workspace = false` or with the key under another table
(`[package.metadata]`) refuses the tree, one
line per member, ``ci: member `<name>` (<manifest>) <why>``.

Beside it, the length gate (`xtask/src/lengths.rs`, decision 14) checks
every file the repository tracks (`git ls-files`), of any kind and wherever
it lies, scripts and documents included. Only the generated `Cargo.lock`
at the workspace root is exempt.
A symbolic link is not followed, a file the repository does not track
(`target/`, say) is not checked, and each file's lines are counted as `wc -l`
does (a last line without its newline counts too). Every file over 500 lines
refuses the tree, all of them named, one line
each by path relative to the workspace's root,
``ci: <path> has <n> lines, over the limit of 500``.

The run's last line is its evidence: `ci: commit <sha>, exit <status>`, the
`HEAD` the run checked (`with uncommitted changes` when the tree differs from
it, `unknown` outside git) and the status the gate exits with. The xtask writes
it, or `ci.sh` when it stops before the xtask runs (the xtask's build failed or
reached the budget). A `CI_BUDGET_SECONDS` that is not a positive number
of seconds is refused before the run starts, with exit 2 and no such line. Once the tests ran, the line before it counts them:
`ci: <passed> passed, <failed> failed in <seconds>s` (the doc tests of the
workspace count as one).
