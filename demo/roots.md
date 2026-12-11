# Long-lived roots on the stand

The example repository of long-lived roots, its two pull requests and what
the start prints of them, walked on the stand ([the stand](README.md)).

## The roots example: `demo/platform`

`demo/platform` is an adopter's infrastructure repository with two long-lived
roots ([docs/roots.md](../docs/roots.md)): `network` (`roots/network`) and
`app` (`roots/app`), whose config entry `depends_on: [network]`. Unlike the
repositories of `repos/`, it is written per stand, as the control repository
is (`platform_repo` of `scripts/stack-lib/roots.sh`, under
`$SANDCASTLE_DATA_DIR/platform`), because each root declares its own
backend: the local one, its state file `network.tfstate` or `app.tfstate` in
`$SANDCASTLE_DATA_DIR/roots-state`, an absolute path outside the data
directory and any run's checkout, so every run of a root plans against the
same state. Each root is one built-in `terraform_data`, made anew when its
text changes, and its output: a
real plan needs no provider and no cloud. `stack-down` removes the
directory with the stand.

| ref of `demo/platform` | what it is |
|---|---|
| `main` | both roots |
| `network-change` | `main` with `network` changed: the head of the PR `NETWORK` |
| `network-app-change` | `main` with `network` and `app` changed: the head of the PR `BOTH` |

The stand's config lists `demo/platform` among `repos` and both roots as
`roots`. Once the config is approved, every start opens the two PRs as
`demo-agent` (unless the fake GitHub has them open already), as opened
deliveries to `serve`, waits for each one's roots reply and prints, per PR
(`NETWORK`, `BOTH`; each found by its head branch, so its number is the one
its page and commands carry, whatever the drift issue or another PR took
before it; below, `#1` and `#2` stand for them): `SANDCASTLE_ROOTS_<PR>_PAGE`, its
page; `SANDCASTLE_ROOTS_<PR>_APPROVE`, the approver's command approving the
id its reply shows now (read again at every start);
`SANDCASTLE_ROOTS_<PR>_APPLY` and `SANDCASTLE_ROOTS_<PR>_APPLY_COMMENT`, the
approver's CLI command and the comment that apply the plan set its reply
offers (the id of its `sandcastle apply <id>` line, read again at every
start; no plan set exists before the PR is approved and planned, so then both
carry the placeholder `<plan-set-id>` beside a note in `stack.env`: take the
id from the reply once its plan is shown, and put it in place of the
placeholder, as a comment on the PR or in the CLI's command);
`SANDCASTLE_ROOTS_<PR>_PUSH`, the request that pushes
a commit to it, which voids its id; `SANDCASTLE_ROOTS_<PR>_HAND_MERGE`, the
request that merges it as someone on GitHub would (none once it is merged);
`SANDCASTLE_ROOTS_<PR>_STATUS`, the
approver's CLI command reading its roots (`sandcastle roots
demo/platform#N`, [roots](../docs/roots.md#the-roots-status));
`SANDCASTLE_ROOTS_<PR>_MOVE_BASE` and `SANDCASTLE_ROOTS_<PR>_MOVE_BASE_TO_HEAD`,
the stand's script `base-move` (`base-move commit`, `base-move head <N>`)
that arms the fake GitHub's move of `demo/platform`'s `main` by someone
else, to a new commit or to the PR's current head, made when Sandcastle's
next `updateRefs` of `main` arrives, before it is judged: so the moved base
shows without racing `serve`. The start's step takes the id the reply asks
an approval of now, never a struck-through one; on a PR Sandcastle merged
it pushes nothing and prints only its page and status command. With `SANDCASTLE_UNAPPROVED=1` the
start opens no PR and prints none of these lines: serve selects nothing
until a config is approved, and the first start after the approval opens
them (a PR open already whose reply shows no id, opened while no config was
approved, gets a push from that start, so serve selects its roots). `#1`
selects `network` alone; `#2`
selects both, and its approval plans `network` while `app` waits for
`network`'s apply.

```sh
"$SANDCASTLE_APPROVER_LOGIN"
eval "$SANDCASTLE_ROOTS_BOTH_APPROVE"      # or the page's form: demo-approver, `sandcastle approve <id>`
"$SANDCASTLE_RECONCILE"                     # serve's pass runs at once too: the merge commit, the root run
open "$SANDCASTLE_ROOTS_BOTH_PAGE"          # the one reply: network's plan, its link, app waiting
# the reply offers the plan set: `sandcastle apply <id>` by comment ($SANDCASTLE_ROOTS_BOTH_APPLY_COMMENT) or the CLI
# ($SANDCASTLE_ROOTS_BOTH_APPLY), with the id from the reply (the next start prints them with it)
eval "$SANDCASTLE_ROOTS_NETWORK_PUSH"       # a new head: #1's id is void, its reply shows the new one
eval "$SANDCASTLE_ROOTS_BOTH_STATUS"        # the PR, its id, each root's state, the sets, the merge record
```

What an approver sees on `#2` ([roots](../docs/roots.md#what-an-approver-sees)):
`network` applied, the reply offers `app`'s plan set and strikes
`network`'s through (an apply of it is refused `void_plan_set`); `app`
applied, Sandcastle moves `main` to its merge commit: the PR's page on the
fake GitHub reads merged, the reply says the roots are applied and the PR
merged with the merge commit (its approval paragraph no longer says the
base branch is not moved), and the status command shows `merged: true`
beside GitHub's `merged` and `main`'s tip. With the base move armed before
`app`'s apply (`eval "$SANDCASTLE_ROOTS_BOTH_MOVE_BASE"`), the write is
refused and `main` stays where someone moved it: both roots read
`applied_unmerged`, the reply keeps what was applied on which merge commit,
and a new id is asked for, which the next start prints in its approve
command. Moved to the head instead (`…_MOVE_BASE_TO_HEAD`), the PR reads
merged on GitHub, and approving the new id plans the roots on `main`
itself and records the PR merged there with no write.

For the repository the start prints:

| line | what it is |
|---|---|
| `SANDCASTLE_ROOTS_UNLOCK_<ROOT>` (`NETWORK`, `APP`), `…_COMMENT` | an approver's unlock of that root with the CLI, and the comment, on any PR of `demo/platform` |
| `SANDCASTLE_ROOTS_UNLOCK_<ROOT>_POST_COMMENT`, `…_POST_COMMENT_OUTSIDER` | the commands that post that comment on `BOTH`'s PR: as the approver, and as `demo-outsider`, no approver: outside `allow`, it may write to the repository |
| `SANDCASTLE_ROOTS_SLOW_APPLY` | the stand's script `roots-slow`: the next apply that changes a root takes 5 minutes, those after it none (the root's `local-exec` takes the file it leaves) |
| `SANDCASTLE_ROOTS_INTERRUPT` | the stand's script `roots-interrupt`: kills the stand's apply run, `tofu` with it, as a lost node would, and takes back an armed slow apply |
| `SANDCASTLE_ROOTS_DRIFT_<ROOT>` | the stand's script `roots-drift`: another text of that root applied by `tofu` on its state, outside Sandcastle |
| `SANDCASTLE_ROOTS_DRIFT_PLAN` | the drift plan run now with the CLI: `{run, running, roots, skipped}` |
| `SANDCASTLE_ROOTS_DRIFT_OUTPUT` | the CLI's reading of a root's output in a drift plan: put the `run` answered, or the drift issue's, and the root in place of `<run>` and `<root>` |

With both stands up, stack-up's block starts with these lines, so that a
runner's tail drops them before any other: all are in the file
`SANDCASTLE_STACK_ENV`. The Google Cloud stand has the same example, its lines
named `SANDCASTLE_GCP_ROOTS_…` ([gcp-roots.md](gcp-roots.md)).

The PRs, their comments and pushes live in the fake GitHub's memory: a
restart of it forgets them. The next start opens them again, but `serve`
has their heads recorded already and replies no more: that start waits a
minute for the replies, says so, and prints the lines of the start before.

Each walk below starts as the one above: the approver's login, the PRs
approved, `"$SANDCASTLE_RECONCILE"` after each step for a pass at once. A
merged PR is used up: a walk that needs it takes a fresh stand (`stack-down`,
then `stack-up`).

## A lock between the two PRs

Both PRs plan `network`. Approve both, then apply `#2`'s first set
(`network`): `#2` holds `network` until it is merged, which waits for `app`.

```sh
"$SANDCASTLE_APPROVER_CLI" apply <id>      # the set #2's reply offers
"$SANDCASTLE_APPROVER_CLI" apply <id>      # #1's: root_held, naming demo/platform#2
"$SANDCASTLE_RECONCILE"
eval "$SANDCASTLE_ROOTS_NETWORK_STATUS"    # network: waiting_for_holder, waits_for demo/platform#2; its reply says so too
```

Apply `#2`'s set of `app`: Sandcastle merges `#2`, the hold ends, and `#1` is
planned by itself on the new `main`, its approval carried; its plan shows no
changes, `#2` having applied the same text. Or end the hold by
hand: `eval "$SANDCASTLE_ROOTS_UNLOCK_NETWORK"`, or its comment on either PR;
`#2`'s `network` stays applied, and `#1` is planned.

## An interrupted apply and its unlock

```sh
"$SANDCASTLE_ROOTS_SLOW_APPLY"             # before the apply
"$SANDCASTLE_APPROVER_CLI" apply <id>      # the set #1's reply offers
"$SANDCASTLE_RECONCILE"                    # the apply run starts; the status reads applying
"$SANDCASTLE_ROOTS_INTERRUPT"              # fails, saying what to run first, while no apply run runs
"$SANDCASTLE_RECONCILE"
eval "$SANDCASTLE_ROOTS_NETWORK_STATUS"    # network: apply_interrupted, still held by #1
eval "$SANDCASTLE_ROOTS_UNLOCK_NETWORK"    # replanned: true
```

The reply shows `network`'s apply interrupted and, after the unlock, a new
plan set: applied, it is fast again. While the slow apply runs, the unlock is
refused `root_applying`. The state keeps no lock of the killed `tofu`. A set
whose plan has no changes runs nothing and leaves the slow apply armed.

## A merge by hand

Before its roots are applied, merge `#1` as someone on GitHub would:

```sh
eval "$SANDCASTLE_ROOTS_NETWORK_HAND_MERGE"   # a squash: one commit on main that is not #1's head
"$SANDCASTLE_RECONCILE"
```

The commit that merge put on `main` gets the failing status
`sandcastle/roots` (`Merged before its roots were applied: network`), and
`demo/platform` its one drift issue, pinned, which names the PR and the
root ([root drift](../docs/root-drift.md)). The status shows on that commit's
page and on the PR's (`SANDCASTLE_ROOTS_NETWORK_PAGE`), under the commit's
SHA there, beside the head's statuses. Approve the id the PR's reply
asks for now and apply its set as ever (the next start prints both again):
the status turns to success on both pages and the issue's entry to resolved.

## A root made to drift

The drift plan plans each root on `main`'s tip, so a root never applied
shows changes too (`1 to add`), and a fresh stand's first drift plan opens
the drift issue with both roots drifted: first apply `#2` whole, so that both roots
are as `main` says.

```sh
eval "$SANDCASTLE_ROOTS_DRIFT_PLAN"        # run: <run>, roots: [network, app]; a root a PR holds is under skipped
"$SANDCASTLE_RECONCILE"                    # once it ended: both roots clear on the drift issue
eval "$SANDCASTLE_ROOTS_DRIFT_APP"         # app changed outside Sandcastle
eval "$SANDCASTLE_ROOTS_DRIFT_PLAN"
"$SANDCASTLE_RECONCILE"                    # the pinned drift issue: app drifted, network clear
"$SANDCASTLE_APPROVER_CLI" drift-plan <run> app   # SANDCASTLE_ROOTS_DRIFT_OUTPUT: state: drifted, and the plan
```

`app`'s plan takes `the app of <EPIC_ID>, changed by hand outside Sandcastle`
back to what `main` says. It stays drifted until a PR that selects `app` is
applied. The first pass of a day runs that day's drift plan by itself: a
command given while one runs answers it, `running: true`; give it again once
that one ended.
