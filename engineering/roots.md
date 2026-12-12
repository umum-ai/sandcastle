# Long-lived roots

A pull request (PR) can change infrastructure before its base branch moves.
The Store, the IaC backend and GitHub commit changes independently. To
recover after a crash, first identify which write succeeded. For operator
steps, see [Manage long-lived infrastructure](../docs/how-to/roots.md).

```text
Approver            Service / reconciler                 Root execution
   | approve ID  -> record approval, pin merge commit
   |                claim plan run                   -> plan ready roots
   |                publish set on current PR        <- save set once
   | apply set   -> take all holds in one write
   |                record admission, claim run      -> apply saved plans
   |                read each outcome                <- record per root
   |                repeat from plan for dependents
   |                advance base, record merge, release holds
```

The [Store prefixes](../crates/sandcastle-core/src/roots/keys.rs) separate
authority from results. The service owns selections, approvals, holds,
admissions and drift reports. Runs write under `roots/run/`. Only `serve`
and `reconcile` use the GitHub contents write token, scoped to configured
root repositories on the PR's installation. A run gets a contents read
token per repository it needs.

## Selection and approval

[Selection](../crates/sandcastle-core/src/roots/event.rs) reads the PR
record **before** GitHub. It checks the live PR and base branch tip on
both sides of the file listing. GitHub's PR `base.sha` can lag. If the
revision changes, repeat the read. Record even an empty selection with
a conditional write so an older delivery cannot replace it. Use both
paths of a rename and select every root in the repository if the file
count falls short. Save the selected definitions from the approved config.

The approval ID binds the PR, head, base commit and selection number.
Returning to an earlier head cannot revive its approval. Forks and empty
selections get no ID. A new selection invalidates the old ID and its sets.

[Commit creation](../crates/sandcastle-core/src/roots/merge.rs) waits for
GitHub's test merge to have the approved parents in order, base then head.
Only `mergeable: false` signals a conflict. After obtaining the write
token, recheck the revision and record generation.
Create a commit with the test merge's tree and those parents. A concurrent
selection can still prevent the service from recording the SHA. Creating
the commit moves no branch.

## Plan sets

[Scheduling](../crates/sandcastle-core/src/roots/start.rs) groups ready
roots on that commit. Each selected dependency must have applied
successfully. Another PR's hold blocks the held root and its dependents,
leaving independent roots free. The next set waits for every admitted
apply on this revision to settle. If a hold ends before admission, the
reconciler can replace the pending set to include the newly available
roots. Only the latest set accepts a new apply.

The set ID binds the approval, merge commit, ordered root names and each
root's `taken` counter. Admission and explicit unlock increment the counter.
Even after a competing hold disappears, an earlier plan is stale.

Each planning attempt saves its own plans and provider lock files. A
create-only write to `roots/run/sets/<id>` commits the attempt number,
exact IaC binary identity and plan results. One failed plan blocks the
entire set. The service [publishes](../crates/sandcastle-core/src/roots/publish.rs)
the saved set only for the current approval, merge commit and live head.
A pass can rebuild the PR reply from the record after a lost edit.

## Apply admission

[Admission](../crates/sandcastle-core/src/roots/admission.rs) commits when
one conditional write to `roots/holds/<owner>.<repo>` takes **every** root
in the set. A competing admission must reread the holds and check the
counters again. Each hold contains enough information to reconstruct
`roots/applies/<id>` if the process dies between writes. The same actor
retrying the same command gets the original admission even after the set
becomes void.

Before claiming an apply or a dependent plan, recheck the live revision
and record generation after obtaining the read token. A changed head
waits for its delivery. A changed base triggers reselection. Withdraw an
unstarted admission that lost its approval and mark its roots interrupted.

An outcome counts only under the launch key in the service's admission.
The [IaC runner](../crates/sandcastle-iac/src/plan.rs) uses a fresh copy
of the merge commit and the declared backend. It restores the exact
binary, saved plan and any provider lock file from the committed attempt.
It runs `init -lockfile=readonly` and checks the lease just before apply.
Record `applying` before the action and the outcome before the next root.
A tool failure leaves other roots free to finish. Losing the full output
link does not erase an outcome.

## Run recovery

A launch error can hide a running execution. Resolve the launch key through
the executor. If no execution is known, wait for the launcher to die or
for the 90-second grace period after a recorded launch error.

For an apply claimed by this process, track the launch from before the
claim write until the launch attempt ends. The Store can commit the claim
and lose its reply before the executor is called. Once the attempt ends,
recheck the admission and look up the key. If neither shows an execution
and no launch error is pending, interrupt the apply even while the service
process lives. A concurrent pass still waits for a launch in progress.

A [lease](../crates/sandcastle-core/src/roots/lease.rs)
requires the current launch key and a live execution. A second execution
with the same key cannot take over. On [Google Cloud](gcp.md), a fresh
renewal also prevents recovery even if the executor reports termination.
Losing the lease stops further work. A tool already running can still
hold the backend lock.

Runs [retry transient reads](../crates/sandcastle-core/src/again.rs),
including execution liveness, checkout and binary download. Store
recovery depends on whether another attempt could repeat a side effect.

| Point of failure | Recovery |
| --- | --- |
| Plan process dies or the Store fails before the set exists | Use a new launch key and attempt, up to three starts in total. After exhaustion, approving the current ID again resets the start count. |
| Set exists but the run failed to acknowledge it | Publish the saved attempt. Never mix its files with another attempt's. |
| Store I/O fails during apply or drift | Retry the call within its own three-minute budget. Recheck ownership and look for a write whose answer was lost. Never repeat a tool invocation to recover a Store write. |
| Apply dies | Keep recorded outcomes. Mark each unfinished root interrupted and retain its hold. Never restart the apply automatically. |
| Drift run dies | Mark roots missing output as failed. A new drift run can check them again. |

For fault injection around these writes, see the
[root acceptance tests](../crates/sandcastle-server/tests/it/roots/),
especially `lock.rs`, `store_faults_*.rs` and `merge_advance.rs`.

## Unlock

Failed and interrupted roots remain blocked across pushes and approvals.
[Unlock](../crates/sandcastle-core/src/roots/unlock.rs) refuses to release
even one root while any outcome in that apply is pending. The holds record
stores the answer, including hold-related refusals, under the actor and
command. Replaying an unlock cannot release a later holder.
Read the holding PR before writing the release and its answer. If that
read fails, leave the hold intact so a retry can still request a plan.

On an open PR, unlock requests a new plan for a failed, interrupted or
`applied_unmerged` root. If the base moved,
[approval can carry over](../crates/sandcastle-core/src/roots/waiting.rs)
when the PR finishes waiting for another holder or an approver unlocks
the PR's own root at its current ID. The head must match and every root
name must be in the previous selection. This authorizes planning only.
A closed, unmerged PR keeps its holds until unlock, which requests no
new plan for it.

## Base advancement

[Advance](../crates/sandcastle-core/src/roots/advance.rs) only after every
selected root succeeds under the current approval. Recheck the live
head and base. Stop if the PR closed without merging. One pass claims
the write. GitHub's `updateRefs` must match the planned base in
`beforeOid` and fast-forward to the merge commit with `force: false`.

- If the answer was lost, finding the merge commit at the tip suffices.
  A manual merge also qualifies if GitHub reports it merged and the tip
  has the exact tree applied. Record the merge before releasing holds.
  A later pass can finish releasing them.
- Otherwise leave a moved base untouched. Reselect and carry forward
  [recorded outcomes](../crates/sandcastle-core/src/roots/outcomes.rs),
  including successes from a run that outlived its approval. A root in
  `applied_unmerged` still needs a new plan and apply. Once a new set
  includes the root, the status shows its state in that set.

## Drift

If a manual merge leaves outstanding roots, record them **before**
reselection. Set a failing `sandcastle/roots` status on the commit that
landed. Mark that commit successful once all outstanding roots have
applied, even if the tip moved. Plan a merged PR on the current tip only
if it contains that merge. Checking the original head would miss squash
merges. Direct pushes get no PR status.

The daily and on-demand drift checks share one run record. They skip
held roots and run `plan -lock=false -detailed-exitcode` on default branch
tips without saving an applicable plan. Both drift sources update one
record per repository by generation.

The [issue publisher](../crates/sandcastle-core/src/roots/drift_issue.rs)
records each possible body before sending it. After an uncertain creation,
look for the App's marker and allow two minutes for a late write before
trying again. [Output cleanup](../crates/sandcastle-core/src/roots/drift_output.rs)
pauses during publication and keeps the latest run and any output linked
by a report or possible issue body. The seven-day retention period starts
when GitHub confirms removal of the last link. Reading drift output
requires a token and current access through `allow`.
