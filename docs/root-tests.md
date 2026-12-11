# Root tests

The acceptance tests of long-lived roots, for whoever adds one: which helper
builds which world, which double to script for which fault, where the
scenarios of each subject are. Paths are under
`crates/sandcastle-server/tests/it` unless given whole. Run some with `mise
run test:acceptance -- <part of a name>`.

## The worlds

| World | What it is | Take it for |
|---|---|---|
| `RootsWorld::new(&[branches])` (`common/roots_world.rs`) | `serve`'s router and core on the in-memory Store and the test's clock, acting as the App on the fake GitHub served in the process; the roots `network`, `app` (following it) and `dns` of `demo/hello` (`PLATFORM`), `edge` of a second installation; a pass runs when the test calls `w.pass()` | a scenario step by step: nearly all |
| `Flow::new(&[branches])`, `Flow::drifting` (`roots/flow_world.rs`) | a `RootsWorld` whose `serve` runs its own background loop; the test lets seconds of the clock go by (`seconds`, `follow`) and never calls a pass | that a step needs no command and no tick |
| `harness_on(config)` (`roots.rs`) | the core on the GitHub double, no fake GitHub | selection, ids and the reply of a push |
| `Roots::new()`, `Roots::quiet()` with the day's drift plan recorded already (`crates/sandcastle/tests/it/gcp_world/roots.rs`) | an instance on Google Cloud on the doubles of its APIs, the fake GitHub beside it; passes are `sandcastle reconcile`'s, the runs executions of the roots job, each in an empty directory | the runs, their marks, lease and recovery on Google Cloud |
| `Roots::flowing()` (`gcp_world/roots_flow.rs`) | the same, its executions run at once, the reconcile job's as `sandcastle reconcile`: one command goes on to where the product stops, `settled` waits for that, `tick` is the scheduler's, `lose_the_next_pass` loses a launch | the flow without a tick, or the tick as its fallback |
| `crates/sandcastle/tests/it/stack_lib/stand_walks_the_roots_example.rs` | the printed commands of the stand, on shims | what the stand prints |

## From a branch to a merge

Each step is a helper; a later one takes the steps before it.

| To get | Call |
|---|---|
| a branch changing `network` and `dns`, or `network` and `app`, or `network` alone | `planning::NET_DNS`, `planning::NET_APP`, `holding::NET` |
| a PR opened; approved and its root run started | `w.open`; `planning::approved` |
| its root run run; its reply after a pass | `planning::run`; `planning::published` |
| all that, and the id its reply offers | `applying::planned`; for a PR besides others `holding::plan_pr` |
| a set admitted, run and published | `applying::applied`; by parts `apply_by_comment` or `rest_apply`, `apply_start`, `run_apply` |
| a hold taken; who holds; unlocked | `holding::hold`; `holding::holder`; `unlock::rest_unlock`, `unlock::comment_unlock` |
| both sets applied, the base about to advance; merged | `merge_advance::applied_both`; `merge_advance::merged` |
| a PR merged by hand; its status; the drift issue | `drift::merge_by_hand`; `drift::status`; `drift::issue` |
| a drift plan run | `drift_plan::ran`, `drift_plan::plan_now` |
| the roots' status over REST | `status::status`, `status::states` |

On Google Cloud the steps are methods of `Roots`: `open(NETWORK)`, `approve`,
`apply`, `pass`, then `executions(verb)` and `run`; an execution stands idle
until `run`, or at once under `stand.runs(Runs::Converge)`. On a
`Roots::flowing()`, `merged(n, names)` holds what a PR's flow ends with
however its passes overlapped: the recorded merge commit, each root planned
and applied once on it, one move of the base. Passes that overlap may both
make the merge commit, so no scenario counts the commits (`created`) unless
it orders the passes itself. `Due::new(kind)`
(`gcp_world/roots_kinds.rs`) is a world whose next pass launches a plan, an
apply or a drift run, for a scenario that holds for each of `Kind::ALL`;
`dead` is what a pass makes of its start found dead. `Roots::left()` is a PR
whose first plan start died holding the lock on `network`, its next start
launched.

## The doubles, by fault

| Fault | Double |
|---|---|
| a plan, an apply or a drift plan that fails, a root that drifted, a tool held midway | `FakePlans` (`common/root_plans.rs`): `fails`, `apply_fails`, `change` (a saved plan gone stale), `drifted`, `hold`; what it was given: `planned`, `applies` |
| an execution or a process killed, a launch whose answer is lost | `FakeExecutor` (`common/executor.rs`): `kill`, `lose`; what was started: its `roots`, `applies`, `drifts` |
| on Google Cloud: a launcher killed in a pass; a container killed at a point, or run late whatever Cloud Run reports | `Roots::passing`; `Roots::killed_at`, `Stand::root_container` (`gcp_world/roots.rs`) |
| on Google Cloud: an answer of `jobs.run` lost, an execution made late | the Cloud Run double's `Pause::Lost`, `Runs::land` (`sandcastle-gcp/src/double/run`) |
| on Google Cloud: what each `tofu` was given, one held midway | `RootsTofu` (`gcp_world/roots_tofu.rs`): `ran`, `hold` |
| on Google Cloud: a root's applies that fail, a container whose password file cannot be written | `RootsTofu::fails`, `RootsTofu::lose_the_password_file` |
| on Google Cloud: a start killed while its `tofu` holds a state's lock; a lock of anyone's on a state; a run that waits for one | `Roots::killed_in`, `Roots::plant`, `Roots::waited` (`gcp_world/roots_locks.rs`) |
| on Google Cloud: a read of the lock on a root's state that fails or hangs | `stand.google.faults.meet(Asked::ToolLock, fault, times)`; the requests: `storage_calls` |
| on Google Cloud: a question of a run to Cloud Run whether an execution lives, its own or a lock's owner's, that fails | `faults.meet(Asked::Execution, fault, times)`; armed at `Roots::looking`, it is the owner's |
| on Google Cloud: a read, a write or a write's answer of a record of the Store that fails, or an answer that comes piece by piece | `faults.meet` or `.slowly` of `Asked::Read`, `Asked::Put`, `Asked::Wrote` with how the kind's keys begin (`sandcastle_core::roots::keys`) |
| on Google Cloud: the clock moved over a run's pauses, and when each request came | `Roots::timed`, `Roots::seconds_of`; a run stopped in the pause after its first look at a root's lock: `Roots::looking` (`gcp_world/roots_faults.rs`) |
| on Google Cloud: a lock replaced between its read and its delete; a container whose `tofu` does not see the user name its launcher prepared | `Google::replace_after_read` (`sandcastle-gcp/src/double/storage.rs`); `RootsTofu::unprepare` |
| on Google Cloud: a root with a local state in its repository, or on another kind of backend | the branches `NETWORK_LOCAL`, `NETWORK_S3` (`gcp_world/roots_locks.rs`) |
| a fault of the Store in a run of the roots, at every call the run makes, not made and, for a write, made with its answer lost | `store_faults::at_every_call`: the world made anew for each, the run, what it must leave; `paused` runs one that asks again and does something of the test's in the pause |
| a call of the Store that fails as often as it may, then the next one once, in a run that renews its lease meanwhile | `store_faults::at_every_call_after_a_long_fault`, the run's `me.renews` set |
| a fault that only the run's own calls meet, not its renewals' | `Watched::own` (`common/gates.rs`) |
| the Store down from a call on, or for some keys alone | `store_faults::down_from`; `w.h.store.fail`, `.heal` |
| what the Store holds as the tool of an apply begins | `FakePlans::applying` |
| another container of a start | the same start run under another id that lives (`store_faults_lease`) |
| an execution or a command stopped at a named point | `w.h.faults.arm(point)`, `.hold(point)`: the points are listed in `sandcastle-core/src/faults.rs` |
| a write of the Store held, so that another comes first | `w.h.store.hold(\|key, value\| …)`; the keys: `sandcastle_core::roots::keys` |
| a read of a run met by a status, or by a redirect to an address with a token that breaks off or refuses, so many times | `w.gate.meets.set(path, times, Instead::…)` (`common/meets.rs`); the publisher's: `w.h.releases.meet(end, times, Fault::…)` |
| GitHub down, slow, or an answer lost | `w.down(path)`, `w.gate.arm`, `w.gate.answer` then `w.land` |
| two passes that both make the merge commit | `w.gate.arm` on the create, a pass of `ops_on` beside the one held, and the clock moved a second: a commit's SHA follows the fake's second (`overlaps`) |
| a mergeability GitHub has not computed, a base moved between a read and a write | `w.hold(n, "pending")`; `merge_advance::arm_move`, `w.forward`, `w.push` |

## Where the scenarios are

In `roots/`, by subject: selection and pushes `pushes`, `stale`, `moves`,
`config`, `fake`; approvals `approvals`, `refusals`; the merge commit
`merges`; plans `plan`, `dependents`, `void_sets`, and a dead plan run
`recovery`; applies `apply`, `apply_once`, `apply_void`, `apply_faults`, and
what counts as applied `admission`, a failed one planned again `failed`; what
the reply shows after edits that overlapped or were lost `last_edit`; holds `lock`, `unlock`; the base
`merge_advance`, `moved_base`, `overlaps`; drift `drift`, `drift_lost`,
`drift_plan`; the flow with no command `flow`, `flow_*`; tokens `tokens`;
status `status`; a run replaced while its tool ran `replaced`; what a run of each
kind asks again, and what is shown of a read that goes on failing `again`; a
fault of the Store in a plan, an apply and a drift run `store_faults_plan`,
`store_faults_apply`, `store_faults_drift`, and whose a run's lease is
`store_faults_lease`, all by `store_faults`. The Store's fault at the first
read of `sandcastle root-run` and `root-apply` is
`crates/sandcastle/tests/it/local_roots_store_fault.rs`. Google Cloud's
are `crates/sandcastle/tests/it/gcp_roots_*.rs`, the module's
`bootstrap_gcp_roots` beside them; of these the faults a run bears are
`gcp_roots_alive` (does it live itself), `gcp_roots_lock_owner` and
`gcp_roots_lock_reads` (a root's lock), `gcp_roots_store_faults` and
`gcp_roots_renewals` (the Store). The CLI's are `crates/sandcastle/tests/it/cli/roots*.rs`,
the stand's `crates/sandcastle/tests/it/stack_lib/stand_*roots*.rs`.
