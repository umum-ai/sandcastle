# Manage long-lived infrastructure through a pull request

Use a **root** for infrastructure that must outlive a staging, such as
a shared network. Each root is a directory of OpenTofu or Terraform code
with its own persistent state. Sandcastle plans the change on the proposed
merge commit, applies the saved plans when an approver asks, then advances
the base branch. **An apply changes real infrastructure before the pull
request merges.** Closing a pull request does not undo those changes.

## Connect the roots

Start with an installed instance, a GitHub App that can receive pull
request events and write repository contents, and a repository listed in
the approved config. Enable issues for drift reports. Check that branch
rules permit the App to advance the intended base branch.

1. Give each root a durable backend. Sandcastle runs in a fresh copy of
   the repository, with the backend declared in the root and no staging
   variables. A relative local state path points into that temporary copy.
   On a [local instance](install-local.md), use an absolute path for file
   state and check access as the user running `serve`.
2. For a [Google Cloud instance](install-gcp.md) with a `gcs` backend, add
   each state prefix to the bootstrap variables. For example, for backends
   with bucket `acme-infra-state` and prefixes `network` and `app`, use

   ```hcl
   root_states = ["gs://acme-infra-state/network", "gs://acme-infra-state/app"]
   ```

   Use a bucket with uniform access, separate from the instance buckets.
   Omit the trailing slash. The module grants access to all objects under
   each prefix, including backend locks. Keep `read_state` sources outside
   those prefixes. The person applying the bootstrap needs permission to
   update bucket IAM.

   ```sh
   tofu -chdir=bootstrap/gcp plan
   tofu -chdir=bootstrap/gcp apply
   tofu -chdir=bootstrap/gcp output -raw roots_account
   ```

   Check the plan before confirming. Grant the printed service account
   the permissions needed to manage your resources. The bootstrap handles
   access to the listed state prefixes. You control any additional grants.
3. Add the roots to the [project config](../reference/configuration.md).
   Here both live in `acme/infra`. A change to the shared module also
   selects the network root.

   ```yaml
   roots:
     - name: network
       repo: acme/infra
       path: roots/network
       include: ["modules/shared/**"]
     - name: app
       repo: acme/infra
       path: roots/app
       depends_on: [network]
   ```

4. Merge the config into the control repository. An approver checks
   `sandcastle config` for the expected commit and an empty list of
   problems, then runs `sandcastle approve-config <id>` with the pending
   ID. Confirm that ID is current before opening the infrastructure pull
   request. If the pull request was already open, push the next change
   to trigger selection.

## Review and apply a change

Open a pull request from a branch in the same repository. Sandcastle
refuses forks with `fork_pr`. Look for one reply that Sandcastle updates
throughout the change. You can also check the status as an approver or
an account in `allow`. Substitute your pull request for this example.

```sh
sandcastle roots acme/infra#12
```

Check the head, base branch, `base_sha` and selected roots. Sandcastle
checks both paths of a renamed file. If GitHub returns an incomplete list
of changed files, Sandcastle selects every root in that repository and
explains why in the reply. A pull request that has never selected a root
gets no reply. Check the active config, paths, `include` patterns and webhook
deliveries if you expected one.

**Review the code before authorizing a plan.** A plan runs code with
[the roots identity's permissions](../concepts/security.md). The reply
shows the approval ID for this revision. An approver can run the following
in the CLI or as the first line of a new comment on this pull request.

```comment
sandcastle approve <id>
```

Look for `approved: true`, then a merge commit and a plan set. The base
branch stays in place. If the reply reports a merge conflict, resolve it
and push the fix. A push invalidates the previous ID. Review the new
revision and approve its ID.

**Read every plan in the set.** Open the full output from the reply.
Excerpts can be truncated and are visible to repository readers. Confirm
the merge commit, the resources to change or destroy, and the target
state. For a set marked `to_apply`, an approver uses its **plan set ID**,
which differs from the approval ID.

```comment
sandcastle apply <id>
```

The response identifies the accepted set, roots, pull request and
approver. Follow the reply or run `sandcastle roots acme/infra#12` again.
Sandcastle uses the saved plan, provider lock file and exact binary that
made the plan. A set marked `applied` has finished running. **Check each
root's outcome** because a failure in one can leave others applied.

In this example, a change to both directories produces a plan for
`network` first. While `app` shows `waiting_for_upstream`, apply the
reviewed network plan. Sandcastle then plans `app` against the updated
network. Review and apply its new set. Changing only `network` leaves
`app` out of the selection. The `depends_on` list orders selected roots.

When every selected root is applied, a reconciler pass advances the base
branch to the merge commit and releases the pull request's holds. Check
for `merged: true` and the expected `merge_commit`. The separate `github`
field reports GitHub's current view, or null if the read failed. If the
branch has yet to advance, check App permissions, branch rules and the
[reconciler logs](operations.md#run-the-reconciler-now).

Approval, apply and root unlock also work over [REST](../reference/rest.md).
They require an approver and are unavailable over MCP. For a GitHub
comment you also need repository write access. Use the original pull
request for approval and apply. For an uncertain CLI response, repeat
the identical `apply` or `unlock-root` command with the same
`--request-id` if you supplied one.

## Find out why a change stopped

| What you see | What to do |
|---|---|
| `waiting_for_approval` or `void_approval` | Review the current revision and use its approval ID. |
| `waiting_for_plan` | Check whether GitHub has computed mergeability and whether the reconciler and root job can run. |
| `waiting_for_holder` or `root_held` | Follow `waits_for_url` to the pull request holding this root or an upstream root. Finish that change or resolve its hold. Independent roots can proceed. |
| `void_plan_set` | A newer set, a revision change or another apply invalidated the plan. Review the latest set before applying. |
| `nothing_to_apply` or **plan failed** | A failed plan blocks its whole set. Read the root's `cause` and output, fix the problem, and push a change to trigger a new plan. A failed plan alone takes no hold. |
| `plan_set_applied` | The set already has an apply run. Check each root and recover any failed or interrupted applies. |
| `applied_unmerged` | The branch moved after the apply. The infrastructure change remains. Review the new base, approve the current ID if requested, then review and apply the replacement plans. |

For a failure reading GitHub or downloading the infrastructure binary,
allow the three-minute retry budget for transient reads. If a planning
process dies or loses access to the Store before saving the set,
Sandcastle can start it up to three times in total. If the reply reports
that all three starts failed, restore access and approve the current ID
again to restart planning. For a tool error, push a fix.

A pull request holds a root from the time Sandcastle accepts an apply
until it records the merge or an approver releases the hold. Once a hold
ends, Sandcastle replans waiting roots under a new set ID. If the base
moved during the wait, the approval can carry over when the head is
unchanged and the selection adds no roots. Check the reply for the
current ID and approver. See the [error reference](../reference/errors.md)
for other refusals.

## Recover a failed or interrupted apply

Sandcastle cannot know exactly what a broken apply changed. It never
restarts that apply on its own. If the Store fails during an apply,
the run retries Store calls for up to three minutes each. A prolonged
outage or a killed process can leave roots without recorded outcomes.

1. Read the reply and `sandcastle roots acme/infra#12`. Find the affected
   roots, the hold owner (`holder`) and plan set. The reply distinguishes
   **apply failed** from **apply interrupted** (`apply_interrupted` in
   the CLI). A stale saved plan can fail if someone changed the state
   elsewhere. Check actual resources and state before continuing.
2. Repair the cause. Let any active writer finish. A push may require
   approval of a new revision, but the stopped root still needs its own
   unlock.
3. Have one approver handle **each** stopped root. Immediately before
   releasing a hold, check `holder` and `set` again. Stop if either changed.
   The command targets the current hold by repository and root name.
   Even a comment on the original PR can release another PR's hold.
   Coordinate with other approvers to prevent a change during recovery.
   Run this in a shell or post it on a PR in the same repository.

   ```comment
   sandcastle unlock-root <owner/repo> <root>
   ```

   For a retryable CLI request, add `--request-id` with a unique value
   per root. If the connection drops or the Store fails, check the hold
   and retry the identical command with that ID. Check that `pr`, `root`
   and `set` in the reply match your review.

   `root_applying` means a root in the set still lacks an outcome. Wait
   for the run to finish. If the process died, check Store access and
   [reconciler logs](operations.md#run-the-reconciler-now). A pass must
   confirm the process stopped before it records the interruption.
   `root_not_held` means there is no hold to release. Repeating a request
   ID returns the same refusal. Use a new ID after checking the hold again.
4. For a failed or interrupted root on an open PR, expect
   `replanned: true`. If it says `false`, stop and check the PR, its
   revision and the hold with the operator. Never retry the interrupted
   apply. Check the latest approval and wait for the new
   plan set. Review it and run `sandcastle apply <id>` with **that set's**
   ID. Roots already applied on this revision keep their outcomes.
   Follow dependent sets through to the merge.

Closing a pull request without merging leaves its holds in place.
After checking the infrastructure and any partial changes, use
`unlock-root` for each remaining hold. This frees the roots for other
pull requests without requesting new plans for the closed one.

### Clear a backend lock safely

A pull request's hold belongs to Sandcastle. A backend lock belongs to
OpenTofu or Terraform. Read the tool's error for the lock ID and owner.

- On Google Cloud, the next run using a `gcs` root can release a lock
  left by a verified dead Sandcastle run. For a dead apply you must
  first use `unlock-root` for the affected root. A lock whose owner is
  unknown or still active stays in place.
- Locally, or with another backend, Sandcastle leaves backend locks
  alone. Contact the owner. Only after verifying that no writer is
  running, use the backend's recovery procedure, such as the tool's
  `force-unlock` with the exact lock ID in the correct root and backend.
- Another writer can acquire the lock just before the tool starts.
  Once it is free, push a change after a plan failure, use `unlock-root`
  after an apply failure or request a new drift plan after a drift
  failure.

## Investigate drift

Read the repository's drift issue. Sandcastle opens it on the first
finding, tries to pin it and updates it in place. If the pin fails, look
in the issue list. Closing the issue does not resolve the findings.

**A pull request merged before its roots were applied.** Look for the
failing `sandcastle/roots` status on the merge commit and the outstanding
roots in the issue. The App needs **Commit statuses** write access to set
that status. The App created by `sandcastle create-app` requests it.
Without it the issue still reports the merge. Review and finish approval
and apply on the original pull request, even though GitHub shows it as
merged. If the base still contains that merge, Sandcastle plans against
the current base commit. Once all outstanding roots are applied, the
status turns green and the issue records resolution.

**A plan shows unexpected changes.** The first reconciler pass of each
UTC day checks the default branches. This also catches changes from
direct pushes, which receive no merge status. Protect those branches.
Drift checks run the code there without asking for a pull request
approval. A drift plan skips roots held by pull requests, saves no
applicable plan and never applies changes. To request one now as an
approver or an account in `allow`, run

```sh
sandcastle drift-plan
```

The response names the run, the roots and the skipped roots with their
holders. If `running: true`, you got an existing run. To read a finding,
use an account in `allow` and the run ID and root from the issue link.

```sh
sandcastle drift-plan <id> <root>
```

Check the commit, `state` and output. For `drifted`, reconcile the intended
code and infrastructure through a reviewed pull request. For `failed`,
check the backend, credentials and job logs. A run that dies marks roots
without output as failed. Store calls during drift have the same retry
budget as applies. A run gets repository read tokens at startup that
expire after one hour. Repositories reached later can fail even while
the job is still running. After a fix, rerun the drift plan and check
for `clear`.

Drift output links require a Sandcastle token. Outputs linked in the
issue remain available for at least seven days after the last link is
removed. For an old link that returns `not_found`, check the current issue
or request a new run.
