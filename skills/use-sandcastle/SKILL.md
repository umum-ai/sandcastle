---
name: use-sandcastle
description: Use Sandcastle to get a throwaway staging environment of chosen refs (branches, SHAs, pull requests) of several repositories, wait for it, read its result block, react to each failure kind and clean up. Use over MCP (create_staging, wait_staging, get_staging, get_staging_logs, list_stagings, destroy_staging), REST or the sandcastle CLI.
---

# Using Sandcastle

Sandcastle builds a staging from refs of several repositories, deploys it, runs
its migrations and probes, and answers its URLs. You request, wait, test against
the URLs, read failures, and destroy the staging when done. The three surfaces
(MCP, REST under `/v1`, the CLI) call the same operations with the same
authorization; only approvals are not yours (below).

## 1. Request a staging

`create_staging` (REST `POST /v1/stagings`, CLI `sandcastle create [name] [svc=ref ...]`):

- `name`: lowercase `[a-z][a-z0-9-]*`, 2 to 29 characters (`invalid_name` otherwise).
  Optional only with a basis, which then names it `<repo>-<number>`.
- `overrides`: map `service -> ref`. A ref is a branch, a full commit SHA or
  `#N`, pull request N of that service's repository (open, closed or merged:
  it deploys the PR's last head commit). A service you do not override takes its
  default branch (with a basis: see below). Names of services come from the
  current config; an unknown one is `unknown_service`. Every ref is resolved to a
  commit SHA once, at admission.
- `basis` (optional): `owner/repo#N`, an issue or pull request. It binds the
  name to it until destroyed, and Sandcastle writes one comment there showing the
  seq and its end. Each service not overridden is then composed from the newest
  open PR of its repository linked to the basis (its body names the basis after a
  closing keyword), else a branch named like the basis PR's head branch, else the
  default branch. The stack always takes its default branch.
- `request_id` (optional, `[A-Za-z0-9][A-Za-z0-9._-]{0,127}`; REST
  `Idempotency-Key`, CLI `--request-id`): send the same id with the same command
  again and you get the first answer, nothing new is admitted. The same id with
  another command is `request_id_reused`.

The answer is a handle `{name, seq}`. Keep both: `seq` identifies this run.
Creating an existing name is an update: refs are resolved again, the staging
moves to the next seq, its TTL starts again, and the latest command wins (an
older converging seq ends `superseded`). Not provided on purpose: cancel
(destroy or a new create), recreate, database reset.

## 2. Wait

`wait_staging(name, seq, timeout_seconds)` (REST `GET /v1/stagings/{name}/wait`,
CLI `sandcastle wait <name> [--seq N] [--timeout 10m]`; at most 900 seconds,
else `invalid_timeout`). It returns once the seq is terminal (`ready`, `failed`,
`destroyed`) or needs a human (`awaiting_approval`, `needs_attention`) or is
`superseded`; at the timeout it returns the current block, so call it again.
`get_staging(name)` reads the latest seq's block without waiting;
`list_stagings` lists live stagings with name, seq, status, approval, attention,
`expires_at`, composition and basis. The CLI's `wait` exits 0 only on `ready` or
`destroyed`.

## 3. Read the result block (`sandcastle-result/v1`)

Fields: `name`, `seq`, `status`, `superseded_by`, `basis`, `composition`
(per service `{requested, sha}`: what you asked for and the commit deployed),
`urls` (per service, what you test against), `phases` (seconds per step),
`builds`, `error`, `approval`, `attention`, `expires_at`.

On `failed`, `error` is `{step, message, excerpt, links}`. `step` is one of
`trust`, `build`, `iac`, `apply`, `migrate`, `probe`, `start`, and for a
destroy `destroy` (a ref that does not resolve is refused at once, nothing
admitted: section 5). `excerpt` is the
end of the failing tool's output (at most 40 lines, 4 KiB; for a probe the URL
checked and the status and body it last got); `links` open the full output.
`get_staging_logs(name, seq)` (CLI `sandcastle logs`) gives the run's events,
each step with duration and links, for any seq from 1 to the latest.

## 4. React to each status

| Status | What it means | What you do |
|---|---|---|
| `converging` | still working | `wait_staging` again with the same seq |
| `ready` | deployed, migrated, probes passed | test against `urls`; check `composition` shows the shas you meant |
| `failed` | a step failed; see `error.step` | below; fix, then `create_staging` with the same name |
| `awaiting_approval` | stack or module code is not approved yet; nothing was built or applied | ask a human approver (below) |
| `needs_attention` | Sandcastle cannot settle it itself | tell a human approver (below); do not retry blindly |
| `superseded` | a newer command took the name; `superseded_by` is its seq | `wait_staging` on `superseded_by` |
| `destroyed` | gone | nothing |

`superseded` is answered only by `wait`, never by `get` or `list`.

### Failure steps

- `trust`: the stack or a module could not be checked or fetched (a source that
  leaves the repository, a remote module outside the config's `repos` or not
  pinned to a commit, a file that does not parse). Read `message`, which names
  the file; fix that file in the repository. `sandcastle validate` shows the same
  refusal offline.
- `build`: an image or asset build failed. The excerpt is the end of the
  builder's output: fix the Dockerfile or code of that service, push, create
  again (an `#N` ref picks up the PR's new head).
- `iac`: the IaC binary named by the config could not be resolved. Not yours to
  fix: report it to a human. A message `the listed state <source> cannot be read: <why>` is a
  shared state of the config's `read_state` that is missing, refused or out of
  the instance's reach: not yours to fix; report it to a human.
- `apply`: the IaC apply failed. Read the excerpt; a stack or module change is
  approved by a human before it runs (below), so a fix to it waits for approval.
  The next command applies its own bundle; a failed apply does not wedge the name.
  A message `the env secret <secret> of <VAR> cannot be read: <why>` (at `apply`,
  or at `destroy`, no IaC command run) is a secret of the config's
  `env_secrets` that is missing, disabled or out of the instance's reach: not
  yours to fix. Report it to a human, who restores or grants the secret; the
  next command or the staging's destroy reads it again. No value is ever shown
  there, and none is yours to ask for.
- `migrate`: a migration job failed. Migrations rerun on every apply, so they
  must be replay-safe; fix the migration and push. `message` says how it ended:
  its exit code, or on Google Cloud (a Cloud Run job's execution) also that it
  failed with no exit code or was cancelled. There the excerpt and the link
  hold its lines from Cloud Logging, the last line naming the execution's
  `logUri`, where lines that arrived later are (it needs Google project
  access). A job not labelled for the staging and the instance when it is
  checked is refused naming it, not run: that is the stack's to fix. A
  `message` that the job changed, is gone or could not be read again after its
  start, or that its execution is gone, means that the run could not be
  confirmed as this staging's: it does not count, and its output is not shown.
  Create again; if it repeats, tell a human that something else changes the
  job.
- `probe`: the staging deployed but a probe never got the expected status or
  content before its deadline. The excerpt shows the URL, status and body. Fix
  the service (or its probe, which lives in the stack), push, create again.
- `start`: an execution died three times for one seq; a message that names a
  fault of the Store says why the last one did. A new command retries it;
  if it repeats, tell a human.

A message that ends in `asked N times, the last time: …` is a service that
stayed down for minutes; a shorter fault is waited out, the staging
`converging` meanwhile, and needs nothing from you.

### Approvals: never yours

`awaiting_approval` carries `approval: {id, components: [...]}`: each untrusted
component with its repository, path and `diff_url` (GitHub's compare view). Only
a human approver can approve it, by `sandcastle approve <id>` (REST
`POST /v1/approvals/{id}`) or a `sandcastle approve <id>` comment. **MCP has no
approval tool on purpose, and you must never approve yourself**, with a human's
token or otherwise. Tell the human the approval `id`, the repository and paths
and the `diff_url`s so they can review what changed, then `wait_staging` on the
same seq again: after the approval the same seq goes on. One approval covers
every staging using that content.

### Long-lived roots

Long-lived roots are not operated over MCP: no MCP tool approves, plans or
applies them. A human approver approves a PR's roots by comment on the PR
(`sandcastle approve <id>`), over REST or with the CLI, and applies a plan
set the reply shows the same way (`sandcastle apply <plan-set-id>`); a root
another PR holds waits for it (the reply and the status name the holder),
and only an approver releases a hold early (`sandcastle unlock-root
<owner/repo> <root>`). Read the
PR's roots reply for the ids and the state, or read them without it: `GET
/v1/roots/{owner}/{repo}/{number}`, `sandcastle roots <owner/repo#N>` (each
root's state, the plan set to apply, whether Sandcastle merged the PR); then
ask a human; never approve or apply yourself. A PR merged on
GitHub before its roots were applied turns its merge's commit red (status
`sandcastle/roots`) and is listed in the repository's pinned drift issue, beside
the roots a daily plan finds drifted: `sandcastle drift-plan` plans them again
now, `sandcastle drift-plan <run> <root>` reads a plan's output. Never merge
such a PR by hand, nor fix drift yourself: tell a human. Only the newest plan set
applies: an older one is `void_plan_set`. Once every root is applied
Sandcastle moves the PR's base branch to its merge commit, and the PR reads
merged: the reply says every root is applied and the base branch is at the
merge commit (before that move it says the base branch is not moved). When the base moved first, the applied roots read
`applied_unmerged` and a new approval id waits: ask a human to approve it,
and the roots are planned again on the new base.

### `needs_attention`

`attention.cause` is `lock` (`lock: {id, holder}`: a lock on the staging's IaC
state that no dead execution of this staging left) or `outside_state`
(`resources: [{name, id, import}]`, on Google Cloud also `delete`, `message`:
containers labelled with the staging that its IaC state does not hold and that
no dead start of the seq created; nothing was applied: what a dead start of the
seq created outside its state is removed by the next start, which goes on by
itself). Only an approver clears it: `unlock <name> <lock-id>` (REST, CLI
or comment, never MCP; for a lock only), or a new update or destroy from an
approver. The same command from you is refused `approver_required`, naming the
cause. Report the cause, the lock id and holder, or the containers and their
`import` (and `delete`) commands, to a human. The
reconciler never resumes or expires a staging in this status, and it keeps its
slot of `limits.stagings`.

## 5. Refusals

A refusal is a tool error `<code>: <message>` (REST: `{code, message}` under an
HTTP status); nothing is changed. The ones you will meet:

- `no_config` (409): no config is approved yet, every staging operation is
  refused. Ask a human approver to approve the config; do not retry.
- `unauthorized` (401): no valid token (REST/CLI: `sandcastle login`, or
  `SANDCASTLE_TOKEN`). `not_approver` is for approvals and unlock: not yours.
- `fork_pr` (422): an override `#N` or the basis is a PR whose head is in a fork;
  fork PRs are never deployed. Use a branch of the repository itself.
- `unresolved_ref` (422): a ref is no branch or commit, or `#N` is no pull request
  of that service's repository (an issue's number included). Check the name.
- `unknown_basis` (422): GitHub shows no issue or PR for that basis, or
  Sandcastle may not read the repository. `invalid_basis` (400): not `owner/repo#N`.
- `bound_elsewhere` (409): the live staging is bound to another basis (the
  message names it). Use that basis, no basis (a command without one is allowed
  to update or destroy it), or another name.
- `staging_limit` (409): `limits.stagings` stagings are live, failed and
  `needs_attention` ones included. Destroy one of yours or ask a human.
- `approver_required` (409): the staging is in `needs_attention`; see above.
- `superseded` (409): your command was issued before the newest one already
  admitted for that name (the message names its seq); it got no seq, so there
  is nothing to wait on. `get` the staging to see what it runs now; send the
  command again if you still want it.
- `not_found` (404): no such staging or seq. `invalid_name`, `unknown_service`,
  `invalid_request_id`, `request_id_reused`, `invalid_timeout`: fix the argument.
- `github` (502): GitHub did not answer a resolve; nothing was admitted: retry
  later (the same `request_id` is safe). `internal` (500): report it.

## 6. Clean up

`destroy_staging(name)` (REST `DELETE /v1/stagings/{name}`, CLI `sandcastle
destroy`) answers a handle with the next seq: `wait_staging` on it until
`destroyed`. A destroy that ends `failed` names what remains (such as a labelled
container outside its IaC state); `needs_attention` is a lock an approver must
clear. A converging staging can be destroyed too: its seq ends `superseded` and
everything it deployed is torn down. An unknown name is `not_found`; a destroy
with a basis other than the staging's is `bound_elsewhere`. Leave nothing running: a staging also
expires by itself at `expires_at` (`limits.ttl`, which an update restarts) and is
destroyed when its basis issue or PR closes, but `needs_attention` is never
expired.
