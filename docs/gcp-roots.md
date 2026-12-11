# Google Cloud: long-lived roots

The long-lived roots (PRD §14, [roots](roots.md)) on the `gcp` adapter
([gcp](gcp.md)). `bootstrap/gcp` makes for them an identity of their own, the
Cloud Run job of their runs and the grants that part their records and states
from the stagings' (`bootstrap/gcp/roots.tf`); their runs are executions of
that job, marked, renewed and fenced as below. The passes that start and
settle them are `sandcastle reconcile`'s, launched at once by each command and
each run's end, and by the tick ([passes](gcp-passes.md)).

## The identity and its grants

The roots identity is the service account `<prefix>-roots`
(`cloud.gcp.roots_account`). It holds, each on its narrowest resource:

| On | Role | For |
|---|---|---|
| each bucket of `root_states`, the objects under a listed prefix | `storage.objectUser`, under a condition | the roots' states and their backend locks |
| each such bucket itself, no object of it | `storage.objectViewer`, under a condition | listing, which the `gcs` backend does at `init` |
| the Store's bucket | `storage.objectViewer` | reading every record |
| the Store's bucket, the objects under `roots/run/` | `storage.objectUser`, under a condition | the runs' records |
| the settings secret | `secretmanager.secretAccessor` | the instance settings |
| the roots job | `run.viewer` | its own executions |
| the reconcile job | `run.invoker` | running a pass as the job is, without overrides |

Nothing else: no project-level grant, no other secret (never the App key), no
run of the converge job or of its own, nothing on the stagings' states, images
or builds. What the roots themselves manage is the adopter's to grant to this
account, outside the module.

## The records and who writes them

Every record of the roots but a PR's reply begins with `roots/`
(`sandcastle-core`'s `roots/keys.rs`); no staging's record does, as no
staging's name holds a `/`.

| Keys | What | Written by |
|---|---|---|
| `roots/run/…` | the runs' leases and outcomes, each start's own record, plan sets, saved plans, lock files, drift plans' outputs, full outputs | the roots identity (and the service) |
| `roots/prs/`, `roots/applies/`, `roots/holds/`, `roots/drift/`, `roots/launches/` | the PRs and their approvals, the admissions of applies, the holds and unlocks, the drift reported, the launch marks | the service alone |
| `replies/…` | the replies, a PR's roots reply among them | the service alone |

So a run reads its approval, its admission and its hold, and can give itself
none. The rights are IAM conditions on the objects' names, which begin with
`projects/_/buckets/<store>/objects/`: a key moved out of its beginning
changes hands.

## The job

`<prefix>-roots` (`cloud.gcp.roots_job`) runs `sandcastle root-run --settings
/secrets/settings/settings.yaml` as the roots identity, its real args the
overrides of each execution ([the runs](#the-runs)): the instance's image by
digest, one task, no retries, only the settings secret mounted. Its timeout is
6 hours: an apply cut short leaves its state locked. Its size is the converge
job's unless `roots_cpu` or `roots_memory` says another; the outputs of those
names give the effective one. It carries the instance's tag ([the
identities](gcp.md#the-identities)).

## The runs

A [root run](root-runs.md#the-root-run), an [apply
run](root-applies.md#the-apply-run) and a [drift
run](root-drift.md#the-daily-drift-plan) are each an execution of the roots
job (`CloudRun`, `executor.rs`; put together in `gcp/root_run.rs`), its args
and one variable given as container overrides:

| Args, each with `--settings <path> --run <id> --launch <key>` | `--run` | Variable | Reads |
|---|---|---|---|
| `root-run` | the plan set's id | `SANDCASTLE_GITHUB_TOKEN` | the PR's repository |
| `root-apply` | the plan set's id | `SANDCASTLE_GITHUB_TOKEN` | the PR's repository |
| `drift-run` | the drift run's id | `SANDCASTLE_GITHUB_TOKENS`, a JSON object of a token by repository | each token its own repository |

Each token reads contents alone, and the pass that starts the run mints it.
It lasts an hour, GitHub's bound, and is not minted again: a drift run, given
all of its tokens at its start, reads no repository it comes to later than
that, whose roots then read failed.
The run opens no secret but the settings and knows itself by its execution's
name (`CLOUD_RUN_EXECUTION`), which begins with its job's: so `alive` asks of
an execution in the job it was launched in.

A container begins with an empty work directory, so no run finds another's
files: an apply takes the saved plan, its dependency lock file and the
identity of the binary that made it from the Store. That binary is the
image's `tofu` when its checksum matches, else the same version downloaded
and verified. The state backend is the one the root's own code declares:
Sandcastle overrides nothing, and takes no lock of its own beside the
backend's. The one a dead run left there is released by the next run that is
to use the root ([the backend lock of a dead run](gcp-root-locks.md)).

## The launch marks

The launcher marks each start at `roots/launches/<key>`, written only while
absent and before `jobs.run`: `{"kind": "plan" | "apply" | "drift", "run":
<the --run id>, "attempt": <n>}`, the attempt a root run's own and 1 for the
others; then, over it, the same with `"execution": <id>`. A mark stays when
the run's record names a later start, so each start's execution can be told
from its key, and none is ever removed.

A `jobs.run` answered by an error, or not at all, may have made the
execution. The launcher looks for it at once by the `--launch <key>` of the
job's executions, every page, and records the one it finds as if it had been
answered. Finding none, or no answer again, it returns the error, which ends
no run: the passes settle the start by its key ([root
runs](root-runs.md#the-lease-of-a-run)), looking through the roots job the
same way while the mark names no execution, as after a launcher that died.

## Liveness and late containers

An execution of the roots counts alive and dead as converge's does
([recovery](gcp-recovery.md#recovery)): it renews its lease every 30 s and is
dead only once Cloud Run reports it ended, or does not know it, and its last
renewal is 90 s old; one that never took its lease is dead on the report
alone.

Cloud Run may still start the container of an execution it reported
cancelled. Two checks before the lease stop it, and then no tool runs and
nothing is written to the Store or a state:

- once a pass replaced or ended its start, the launch key: the run's record
  names another, or an end;
- before any pass saw the cancellation, while the key still matches, its own
  execution: the run asks Cloud Run for it, and takes no lease when it is
  reported ended.

A container that holds its lease and renews it is alive whatever Cloud Run
reports: no pass starts another beside it.

A dead root run gets three starts in all ([root
runs](root-runs.md#a-dead-root-run)); a dead apply run none, its roots
without an outcome reading `apply interrupted`, still held ([root
applies](root-applies.md#an-interrupted-apply)); a dead drift run is ended,
its roots without an output reading failed.

## The variable `root_states`

A list of `gs://<bucket>/<prefix>` (default `[]`, the form of
[`read_state`](gcp-secrets.md#shared-states-in-bootstrapgcp), no `/` at the
end): the `bucket` and `prefix` of each root's `gcs` backend. Everything under
`<prefix>/` opens to the roots identity, `default.tfstate` and its lock
`default.tflock` included; `net` opens nothing of `net-2`. An entry may repeat
or hold another. Each bucket needs uniform access (IAM conditions), and
whoever applies the module the right to set its IAM policy.

The plan fails (a `precondition` of `roots_state`) for:

- a state in a bucket of the instance's own (the Store's, the stagings'
  states', the build source's): the deployer or the service writes there;
- a `read_state` source whose object lies inside a listed prefix: `serve` and
  the deployer would read a root's state.

## What the deployer and the service can

- The service runs the roots job with overrides (`run.jobsExecutorWithOverrides`)
  and reads its executions (`run.viewer`), on that job alone; it writes the
  whole Store. It holds nothing on the roots' states.
- The deployer reads the Store, the roots' records among it, and every Cloud
  Run resource. That project-wide `run.viewer` lets it read the overrides of
  a roots execution, its read token among them, as it does converge's. It
  writes nothing under `roots/` nor `replies/`, cannot run, change or delete
  the roots job (its tag), and holds nothing on the roots' states.
- Nobody acts as the roots identity or mints a token of it, and nobody runs
  the reconcile job with overrides.
