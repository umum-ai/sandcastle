# Recovery on Cloud Run

A Cloud Run execution can start a container **after** reporting
cancellation. A request can also succeed after the launcher loses its
connection. Neither response alone tells the reconciler whether another
execution can safely take over.

## What runs the next pass

Cloud Run can suspend `serve` between requests. Each `serve` or
`reconcile` start gets a new [process ID](../crates/sandcastle-gcp/src/process.rs).
It renews `processes/<32 hex>` every 30 seconds. After 90 seconds
without renewal another process can take over its claims. The
[request middleware](../crates/sandcastle/src/gcp/liveness.rs) checks
freshness before a handler takes a claim and returns 503 if renewal fails.

A request handles admission, launch and the initial reply. Recovery, expiry,
webhook redelivery, later replies and [cleanup](cleanup.md) depend on
the [reconcile job](../bootstrap/gcp/run.tf). Three paths can overlap.
Conditional Store writes decide who owns each step.

- Scheduler invokes the job every five minutes. It can retry a refused
  or unanswered invocation three times within four minutes. For a 401,
  check the `cloud-platform` scope, the Scheduler service agent's
  `roles/cloudscheduler.serviceAgent` grant and the service identity's
  invoker grant. See [unverified behavior](assumptions.md#known-gaps).
- A request that makes root work due asks for a pass before returning.
  A root execution that held the lease also asks when it finishes.
  [These launches](../crates/sandcastle/src/gcp/passes.rs) can fail or
  time out after five seconds without changing the command result.
  Scheduler provides the fallback.
- [One execution](../crates/sandcastle-core/src/ops/passes.rs) can run
  consecutive passes, including short waits for GitHub's test merge.
  After 90 seconds it hands immediately due work to a new execution.
  A Store failure ends reconciliation with an error. Cloud Run retries
  the task once. A single staging's failure can appear in the logs even
  when the job succeeds.

## Launches and leases

The [launcher](../crates/sandcastle-gcp/src/executor.rs) starts single-task
jobs with Cloud Run retries disabled. The core decides whether to restart.

```mermaid
sequenceDiagram
    Launcher->>Store: Create launch mark if absent
    Launcher->>CloudRun: jobs.run with launch key
    par Launcher learns the execution ID
        CloudRun-->>Launcher: Operation metadata
        Launcher->>Store: Add execution ID at mark generation
    and Container starts
        CloudRun->>Store: Claim lease for matching launch key
    end
```

The container can take the lease before the launcher records the ID.
The durable mark lives at `launches/<key>` or `roots/launches/<key>`.
On an uncertain launch, search the job's execution templates for
`--launch <key>` across all pages. A later pass can repeat the lookup
after a launcher dies. A staging launch with a mark but no execution
costs a start. Without a mark, the launch never began.
For roots, the mark also preserves the kind, run and attempt after the run
record changes. Keep it for [backend lock recovery](#root-backend-locks).

A holder renews every 30 seconds. Before replacing it, verify **both**
conditions.

- Cloud Run reports completion, a terminal task or 404. A failed read
  cannot prove death.
- The last renewal is missing or at least 90 seconds old. A process
  exiting on error can clear its renewal.

Write the successor's fresh key before launch. A late container with an old
key cannot take the [staging lease](../crates/sandcastle-core/src/ops/lease.rs).
A [root execution](../crates/sandcastle-core/src/roots/lease.rs) also checks
its own liveness before taking the lease, even if the key still matches.
Automatic recovery allows up to three starts per staging sequence or
root plan. [Root runs](roots.md#run-recovery) retry Store calls inside
an apply or drift run and never relaunch a dead one. See
[decision 32](decisions.md#32-root-runs) for the apply recovery policy.

## Staging task timeout

At each staging launch, set [`jobs.run` overrides.timeout](https://docs.cloud.google.com/run/docs/reference/rest/v2/projects.locations.jobs/run)
to the approved `limits.hard_timeout`. Pass the soft timeout in the
container arguments, including on a destroy without a token. The
[task maximum](https://docs.cloud.google.com/run/docs/configuring/task-timeout)
is 168 hours. The remover keeps the job's template timeout.

After taking the lease, read the current
[execution](https://docs.cloud.google.com/run/docs/reference/rest/v2/projects.locations.jobs.executions)
under the run's read retry policy. Add the soft timeout to `startTime`.
If the start time has yet to appear, use the earlier `createTime`.
Keep that deadline across sequence changes and bundles.

At the soft timeout, the [launcher](../crates/sandcastle-local/src/process.rs)
sends one `SIGINT` to an active apply, destroy or its preparatory `init`.
Keep draining both pipes and renewing the lease until exit. Use the
[usual outcome and recovery rules](staging.md#the-apply-boundary),
including state and inventory checks after destroy. A signal alone never
authorizes replay.

## Staging state and remnants

The [staging lock](../crates/sandcastle-gcp/src/state.rs) lives beside
`<name>/default.tfstate` as `sandcastle.lock`. Reusing `default.tflock`
would block the backend's first state creation even with `-lock=false`.
A manual IaC command can therefore bypass the staging lock. A successor
can release its dead predecessor's lock only at the generation read and
with ownership recorded in the journal. A foreign lock requires attention.

Before apply and after destroy, compare [regional services and jobs](../crates/sandcastle-gcp/src/remnants.rs)
carrying both staging and instance labels with the UIDs in state. During
replay of the current sequence's pending bundle, a resource missing from
state qualifies for automatic deletion only if the deployer created it
at or after the first start of that sequence. Compare full timestamps.
Recheck the UID, send the latest `etag` with the delete and wait for the
operation. A replacement can win the race, so rescan after a refusal.

Leave other remnants for [operator recovery](../docs/how-to/operations.md#resources-are-missing-from-the-state).
An [import](../crates/sandcastle/src/gcp/import.rs) needs a human to map the
resource to a stack address. It rebuilds the workspace from the recorded
bundle, fetches assets by digest and reads secrets and shared state again.
Use the recorded IaC version for the operator's host architecture.
Import takes the same staging lock as apply and destroy. Under the lock
it checks that the reported UID still has both labels and is outside
state, and that the journal generation has stayed the same during setup.
It releases only its own generation, including on failure. A killed
import can leave a foreign lock for an approver to resolve.
A surviving labelled job or service blocks `destroyed`.

## Migrations

[Migration jobs](../crates/sandcastle-gcp/src/jobs.rs) may have several
tasks. Use `completionTime` for the whole execution. A replacement
converge execution must be able to repeat a migration safely.

1. Check both ownership labels. List all executions of that job and wait
   for every unfinished one, including launches whose response was lost.
   Cancelling one could leave partial changes or a late container.
2. Recheck all labels, UID and generation just before sending `jobs.run`
   once. A [stale `etag`](contracts.md#api-assumptions-and-evidence) cannot
   prevent launch. Check again immediately afterward **once**. Retrying
   that read could miss a change that someone reverted.
3. Keep the lease and poll through read failures until completion or 404.
   If the job changed or the final check failed, fail the migration
   without fetching output. The log view covers every job in the project.
   See the [remaining race](../docs/concepts/security.md#two-google-cloud-risks).
4. For confirmed executions, check cancellation before task counts. Read
   [logs](../crates/sandcastle-gcp/src/jobs/logs.rs) by job and execution,
   following empty pages with a next token. Unreadable output fails an
   otherwise successful migration. For failure or cancellation, preserve
   the original cause and available lines with `logUri`. Reread every
   five seconds until reads 30 seconds apart agree or two minutes have
   elapsed since completion. A late first read still runs.

## Root backend locks

A [root hold](roots.md) controls which PR may apply. Separately, the
tool takes its own backend lock. After `init`, the [runner](../crates/sandcastle-iac/src/plan.rs)
uses the resolved backend in the tool's data directory, even if `init`
failed. Only a resolved `gcs` backend allows [automatic recovery](../crates/sandcastle-gcp/src/root_locks.rs)
of `default.tflock` under its prefix.

Each container [sets its user name](../crates/sandcastle/src/gcp/user.rs)
to `sandcastle-<launch key>` before any tool runs. The lock's `Who` field
then identifies a launch mark and a [start record](../crates/sandcastle-core/src/roots/starts.rs).
The start renews that record even after losing its run lease because
its tool may still hold the lock.

- Release a dead plan or drift start's lock. For a dead apply, require an
  approver's recorded unlock for this root and the exact plan set.
- Recheck the renewal after checking the execution and unlock. Delete
  only at the observed generation. Evaluate a replacement independently.
- Leave foreign locks and locks whose owner cannot be verified. For a
  potentially live start, poll every five seconds for up to three minutes.
  Drift uses `plan -lock=false` and only waits if `init` failed.
- Retry a failed `init` once if the lock is clear. A lock acquired after
  the check can still stop the tool. Preserve its diagnostic.
