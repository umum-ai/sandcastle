# Staging tests

The acceptance tests of a staging's run, for whoever adds one: which helper
builds which world, which double to script for which fault, where the
scenarios of each subject are. Those of long-lived roots have [their own
map](root-tests.md). Paths are under `crates/sandcastle-server/tests/it` (the
server's) or `crates/sandcastle/tests/it` (Google Cloud's, their files
`gcp_*`) unless given whole. Run some with `mise run test:acceptance -- <part
of a name>`.

## The worlds

| World | What it is | Take it for |
|---|---|---|
| `Harness::new()`, `Harness::with_config(instance, docker, config)` (`common/mod.rs`) | the real router and core on the in-memory Store, the test's clock and a double for each trait; `CONFIG` has `hello` and `web`, `assets_config(args)` an asset service `site` too | the core's rules, on either adapter: nearly all |
| `Harness::with_buildx(instance, config)` | the same, building with the local `Buildx` on a double of its command | what a local build is given and keeps |
| `OnFake::serve` and `serve_with(…, Extra)` (`common/app.rs`) | a harness whose GitHub is the real client, as the App, on the fake GitHub over HTTP; `Extra::gateway` is a layer of the test's on the way to it | GitHub's requests, tokens, deliveries and faults over HTTP; `again.rs` is the pattern |
| `Stand::new(config)` (`gcp_world/mod.rs`) | an instance on `gcp` settings: the real adapter on the doubles of Google's APIs and the fake GitHub, all over HTTP; `serve(faults)` and `start()` are each a process of its own | what the Google Cloud adapter adds, end to end |
| `Google::default()` served (`crates/sandcastle-gcp/tests/it`) | one trait of the Google Cloud adapter on those doubles, no staging | each kind of fault of one request; a page, a status, an etag |
| `crates/sandcastle-local/tests/it/registry.rs`, `crates/sandcastle-github/tests/it` | the local registry's adapter on a double of the OCI API; the GitHub client on the fake or on a scripted server (`scripted.rs`), the binaries' on that server too (`sandcastle-local`'s `downloads.rs`) | the same of the registry, of GitHub and of a publisher |

## From a create to its end

On a `Harness` (`common/runs.rs`, `common/processes.rs`):

| To get | Call |
|---|---|
| a staging `ready`; destroyed | `ready(name, overrides)`; `destroyed(name)` |
| a create admitted, then its execution run to its end | `create`, `run(name, seq)` |
| the same while the run sleeps on the clock (a repeat, a wait, a probe) | `driven(run(name, seq))`: a second at a time |
| a run beside the test's own steps | `spawn_run(name, seq)` |
| an execution killed at a point, and the next start | `crash_at(point, name, seq)`, then a pass (`sandcastle_server::reconcile(&h.ops)`) and `run` |
| an execution with another client or provider | `Converge { github, ..h.converge_as(&id) }`, `id` of `executor.last(name)` |
| stack content no approval trusted; the approval | `change_stack(seed)`; `approve_as(APPROVER, id)` |
| a restarted `serve`; its background work | `restart()`; `serve_background()` and `tick()` |

On a `Stand` the steps are in `gcp_world/walk.rs`: `create`, `approve`,
`ready`, `destroyed`, `pass`, `events`; `repeating` drives a run that asks
again. Executions run by themselves as `runs(Runs::…)` says and
`finished()` waits for the next one's end; `Migrations` says what a migration
job does, `container(&ran)` runs one late, `cancel`, `lose` and `freeze` end
one (`gcp_world/executions.rs`).

The REST, CLI and comment scenarios use `assert_services_live` to visit both
URLs in the returned block and compare the responses with the pinned commits.
After destroy, `assert_staging_removed` checks the state file and the Docker
double's labelled resources. The [live MCP scenarios](e2e.md) make the
corresponding checks against real tools.

## The doubles, by fault

Each is a field of the harness, or of `stand.google`
(`crates/sandcastle-gcp/src/double`).

| Fault of | On a `Harness` | On Google Cloud |
|---|---|---|
| GitHub | `github` (`FakeGitHub`): `down`, `fetch_fails`, `branch_fails`; over HTTP the gateway of an `OnFake` | `stand.mint_down`, `stand.fetch_forbidden` |
| the registry's reads | `registry.checks`, `.finds` (a tag), `.downloads`: `meet(&[Fault::…])` once each, `always`, `times(n)` when each began | `faults.meet(Asked::{Digest, Tag, Manifest, Blob, Challenge, RegistryToken}, fault, times)` |
| the publisher of an IaC binary | `releases` (`FakeReleases`): `meet(end, times, Fault::…)` for a URL's end; a run on a silent one by `through_silence` | the same `releases`, no fault of it scripted |
| the registry else | `registry.down`, `push_error` (`PushError`), `trap` and `pause` of a `Call`, `pause_collector` | `artifacts` |
| a build | `builder` (`FakeBuilder`): `fail`, `finish`, `forget_output`; `publishes` makes it one that pushes itself | `build`: `fail_step`, `hold_builds`, `finish`, `deny`, `search` (a list's first page empty); `Asked::{CreateBuild, Build, Builds, MoreBuilds}` |
| an apply, a destroy, a state's lock | `iac` (`FakeIac`): `fail`, `destroy_fails`, `leave`, `take` | `stand.tofu`; `Asked::{Lock, TakeLock, TookLock, Unlock}` |
| a migration | `jobs.outputs` (exit code and output) | `run` (Cloud Run): `pause_runs(Pause::…)`, `before_run`, `end`, `cancel`, `relabel`, `page`; `Asked::{Job, RunJob, Execution, Executions, Tasks, MoreTasks}` |
| its output | `jobs.outputs` | `logging`: `line`, `page`; `Asked::{Entries, MoreEntries}` |
| containers and services outside the state | `docker` (`FakeDocker`) | `services`: `service`, `replace_after_get`; `Asked::{Services, Service, Delete, Operation}` |
| a probe | `targets`: `answer`, `hang` | the service's URL on the double |
| a secret | `write_env_file` | `secrets`: `add`, `disable`, `delete`, `deny`; `Asked::{Secret, SecretValue, Versions, AddVersion, DestroyVersion, Mint}` |
| a shared state | `list_states` | `stand.share`, `grant_bucket`; `Asked::{Permissions, State}` |
| the Store | `store` (`GatedStore`): `fail(when)` until `heal`, `watched` to fail the nth call, also one whose write was done, `hold` to let another write come first | the bucket's objects beside the records: `Asked::{Stage, Staged, Unstage, TakeLock, TookLock}` |
| an execution | `executor` (`FakeExecutor`): `kill`, `lose`; `faults.arm(point)`, `.hold(point)` | `stand.faults`; `Stand::cancel`, `lose`, `freeze` |

The points are listed in `crates/sandcastle-core/src/faults.rs`, the requests
(`Asked`) and what they can meet (`Status`, `Silent`, `Closed`, `Cut`, `Says`,
`Redirect`) in `crates/sandcastle-gcp/src/double/faults.rs`. A double does what
the real service documents: a fault it lacks is added there, not in a test.

## The clock

A `ManualClock` moves only when the test advances it, and the test does so only
once the code waits again:

- `until_sleeping(n)`: `n` tasks sleep, every one has seen the time, and no
  read of a run is in flight. The usual driver: advance a second after each.
- `until_sleeping_for`, `until_sleeping_within`, `until_sleeping_past`: which of
  two intervals a loop waits out.
- `until_limited()`: a read of a run is in flight. Only where a double holds it
  back (it says so: `hung`, `faults.until(asked, n)`): then advance by
  `again::SILENCE`. The waits above never end while it hangs.

## Where the scenarios are

The server's, by subject: builds `builds`, `assets`, `build_secrets`; trust
`trust`, `closure`, `service_modules`, `remote_modules`, `compare_links`;
applies and bundles `bundles`, `iac`, `refresh`, `read_state`; migrations and
probes `failures`; ends and limits `lifecycle`, `parallel`, `supersession`,
`attention`; a dead execution `recovery`, and one on a fault of the Store
`store_faults`; what a run asks again: GitHub `again`, the registry
`asset_check`, the binary's publisher `iac/download_failures`; removal `removal`, `sweep`, `asset_sweep`, `reclaim`; commands by
comment `comments`, `comment_stagings`, `pr_comments`. For a crash before a
reply, check `receipts`, `receipts_late` and `comment_stagings::owed`.
For a lost build submission use `builds::recovery`. The admission order
across surfaces is exercised by `watermark` and `redelivery`.

Google Cloud's: a staging's life `gcp_staging`; builds `gcp_builds`,
`gcp_assets`, `gcp_build_secrets`, `gcp_build_token`; migrations
`gcp_migrations`; secrets and shared states `gcp_secrets`, `gcp_read_state`,
`gcp_read_state_runs`; launches and recovery `gcp_launch`, `gcp_recovery*`,
`gcp_token`; what a run asks again `gcp_again_reads`, `gcp_again_run`,
`gcp_asset_check`; faults of the Store `gcp_store_faults`; removal
`gcp_removal*`, `gcp_grace`, `gcp_remnants`.
