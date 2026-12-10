# Long-lived roots

Sandcastle's second job (PRD §14): it takes the place of Digger for an
adopter's long-lived infrastructure roots. This document holds the
config's `roots`, the selection of a pull request's roots from the paths
it changes, the PR's record and its approval id, an approver's approval of
that id, the reply on the PR, the read of a PR's roots outside it, and
what an approver sees at each step. The merge commit Sandcastle makes of
the approved PR with its write token, the root runs that plan the approved
roots on it and save their plans as plan sets, and the advance of the
PR's base branch to that commit once every root is applied: [root
runs](root-runs.md); an approver's apply of a plan set by an apply run:
[root applies](root-applies.md); the hold of a root by the PR whose apply
of it was admitted, and a PR waiting for it: [root locks](root-locks.md).
A failed or an interrupted
apply is planned again by an approver's unlock ([root
locks](root-locks.md#unlock)); a PR merged by hand before its roots were
applied, and the daily plan that finds drift: [root drift](root-drift.md).

## The config's roots

`roots` of the config (PRD §12) is a list; each entry is a mapping:

```yaml
roots:
  - {name: network, repo: acme/infra, path: roots/network,
     include: ['modules/shared/**']}
  - {name: app, repo: acme/infra, path: roots/app, depends_on: [network]}
```

- `name`: the root's name, of letters, digits, `-` and `_`, given to one
  root only;
- `repo`: `owner/name`, a repository of `repos`;
- `path`: the root's directory, relative to the repository's root (no
  empty part, no `.` or `..`);
- `include` (optional): glob patterns of paths that count as the root's
  code too, counted from the repository's root, so they may name paths
  outside the directory (a shared module). A pattern matches a path part
  by part: `*` any characters within a part, `?` one, `**` any number of
  parts, none included (`modules/**` matches every file under `modules/`;
  `modules/vpc` only that path). None: the directory alone;
- `depends_on` (optional): the names of the roots it follows.

Each of these is a problem of the config, judged where the config's other
problems are (`Config::parse` in `sandcastle-core`): by `sandcastle
validate`, in the pending config (`GET /v1/config`, `sandcastle config`)
and by `approve-config`, which refuses a config with problems
(`config_problems`):

- a malformed entry, named by its place (``roots[3]: missing field
  `path` ``), or `roots` that is no list; a malformed entry takes no part
  in the checks below nor in selection;
- a root in a repository `repos` does not list (`roots.<name>: repo <repo>
  is not listed in repos`);
- a `depends_on` naming no root (`roots.<name>.depends_on: <name> names no
  root`);
- a cycle of `depends_on`, named along it (`roots: depends_on makes a
  cycle: a → b → a`).

The roots are in `depends_on` order when each comes after every root it
follows, and otherwise in the config's order.

## Selection

A `pull_request` delivery ([the App](app.md#pull-request-deliveries)) of
action `opened` or `synchronize` selects the PR's roots
(`roots/event.rs`), on the config in effect (`config/current`): a root that
only a pending config lists selects nothing until an approver makes that
config current; then the PR's next delivery (a push) selects it. Without
a config approved, or for a repository with no root and a PR with no
record, nothing happens (204); a head that selects no root of a PR that
never selected one is recorded, with no reply (204).

1. The PR's current head, base branch and count of changed files are read
   from GitHub (`GET /repos/{repo}/pulls/{number}`), never from the
   delivery's body. A delivery whose head (`pull_request.head.sha`) is not
   that head is stale (a late `opened` of an earlier head, a redelivery of
   an earlier `synchronize`) and changes nothing; so does one whose head
   the PR's record has already (the same delivery twice).
2. The base branch's commit is read with the PR (`GET
   /repos/{repo}/branches/{base}`), then the PR's files (`GET
   /repos/{repo}/pulls/{number}/files`, every page of 100), then the PR
   and its base branch again: when the head, the base branch or its commit
   moved meanwhile, the files are read again, up to five times, so that
   the head, the base and the paths recorded describe one revision, read
   alike before and after its files.
3. The changed paths are each file's `filename` and, for a renamed file,
   its `previous_filename`: a file renamed out of a root's directory
   selects it.
4. A root of the PR's repository is selected when a changed path is under
   its directory or matches one of its patterns. A root is never added for
   following a selected one: a PR changing only an upstream root's paths
   selects that root alone. When GitHub listed fewer files than the PR
   changes (it lists at most 3,000), every root of the repository is
   selected, and the reply says why.
5. The selection is ordered by `depends_on`.

The PR's record is read before GitHub is, and written conditionally on
that read: when another delivery wrote it meanwhile (a newer head's, or
the same delivery taken twice), the write fails and the delivery is taken
again from the start, where it is stale or handled. A revision read
earlier never replaces one recorded later, though the delivery of the
older head reached its write last.

A GitHub that cannot be read (or a head or base that moved on each of five
reads) answers the delivery 502 `github_unavailable`, and a record written
by other deliveries on each of three attempts 500 `conflict`: GitHub logs
the failure and the next reconciler pass redelivers it ([the
App](app.md#failed-deliveries-and-their-redelivery)).

## The PR's record and its approval id

`roots/prs/<owner>.<number>.<repo>` in the Store holds the PR's last
selection: its basis (`owner/repo#N`), the head it is of, the base branch
and that branch's commit, the number of the selection (1 for the first,
one more for each later one), the roots in `depends_on` order, whether
the list was cut, the selected roots' definitions as the config in effect
gave them at that selection (`name`, `repo`, `path`, `include`,
`depends_on`: an approval plans these, whatever a config approved later
says), whether the head is a fork's, the approval id, the
ids made void, the plan sets a new selection made void (`void_sets`), the
roots applied on a merge commit the base never reached (`unmerged`, [root
runs](root-runs.md#the-base-advanced-and-the-pr-merged)), an approval to
be carried by the end of a hold (`carry`, [root
locks](root-locks.md#the-approval-carried)), whether a live revision read
it closed without merging (`closed`), and whether a
selection of it ever selected a root. It is
written for each new head of a PR of a repository with roots,
conditionally on the generation read, also for a head that selects no
root: a newer head's write, whatever it selects, makes an older head's
delivery read before it lose its write. A PR that never selected a root
has a record that says so and no reply.

The approval id is the first 16 hex of SHA-256 over the basis, the head,
the base's commit and the selection's number: it is bound to the head and
the base, and no other head or base has it; the number keeps a head the
PR returns to (a force-push back to an earlier head on the same base) from
getting an id a push made void. A PR that selects no root, or a fork's, has none. A new head makes the
id void: the record keeps it among the void ids and holds the new head's
selection and id; so does a base moved under an approved id, found by a
pass ([root runs](root-runs.md#the-merge-commit)). The record also holds the approval of
its current id once given: the id, the approver, when, and then the merge
commit made (or the base's commit, when the base held the head already)
or that the PR cannot be merged, then its plan sets (`sets`), in the order
published, each with its apply once an approver applied it ([root
runs](root-runs.md#the-plan-set)), and whether Sandcastle recorded the PR
merged (`merged`).

A fork's PR (its head in another repository, or in none) that selects a
root is refused `fork_pr`, as commands by comment on fork PRs are
([github](github.md#which-comments-are-commands)): its record holds the
selection and no id, its reply the refusal.

## Approval

An approver ([trust](trust.md#approvers)) approves a PR's current id with
the one verb of approvals: `sandcastle approve <id>` by comment on the PR
([github](github.md#approvals-and-unlock-by-comment)), `POST
/v1/approvals/{id}` over REST ([rest](rest.md)) and `sandcastle approve
<id>` with the CLI ([cli](cli.md)). An id found among the PR records'
current or void ids is a root approval; any other id goes on to the trust
approval as before ([trust](trust.md#approvals)). MCP has no tool that
approves: an agent asks a human.

Refused, changing nothing (the code of each in REST's table):

- `not_approver`: an account outside `SANDCASTLE_APPROVERS`, also one of
  the config's `allow`;
- `void_approval`: an id a push, or a moved base, made void;
- `wrong_basis`: a comment on another issue or PR than the id's own;
- `fork_pr`: a comment on a fork's PR, as every command there
  ([github](github.md#which-comments-are-commands)).

Otherwise the approval is recorded on the PR's record (conditionally on the
generation read; an approval already recorded answers the same again, nothing
new, except that a root run of that approval that gave up after its three
starts is started afresh: [root runs](root-runs.md#a-dead-root-run)), the PR's
roots reply is edited to show it, and `serve`'s background loop, waiting, runs
a pass at once, which makes the merge commit and starts the first root run
([root runs](root-runs.md#the-root-run)); on Google Cloud, where `serve` runs
no loop, the request launches that pass ([passes](gcp-passes.md)). The answer names the id, the PR,
the head, the base branch and its commit, the roots and the approver.

## The reply on the PR

A PR's roots have one reply comment, a record of `replies/` like a
command's ([the App](app.md#replies-and-how-they-are-published)), of the
surface `roots`, its key and marker `roots-<owner>.<number>.<repo>`. It is
made with the PR's first selection and posted at once by `serve`; each
later selection edits the same comment in place. Its body is computed from
the PR's record, so a post or an edit GitHub refused stays owed and the
next pass of `serve` or `sandcastle reconcile` publishes it from the
record, with no new delivery and no originating comment. The reply never
ends: it is owed whenever it does not show its body, and computed again
from the record on each publication. The record and the reply are two
writes: before it lists the replies, each pass makes every PR's reply owe
its record (made when missing, its body replaced and marked not shown when
it shows another), so a selection recorded by a `serve` that stopped
before writing its reply is published by the next pass, a first one
posted, a later one edited in place.

It shows the head and, onto the base branch, the base's commit; the
selected roots, numbered in `depends_on` order; the roots applied on a
merge commit the base never reached ("The base branch `<base>` moved
before Sandcastle's merge: what was applied stays, and each of these roots
reads `applied_unmerged` until it is planned and applied again on the new
base", each with the approver, the void set struck through, its merge
commit and its `[apply output](...)`), while the current approval has not
applied them again; and that they wait for an approver's approval under
the id. Once the id is approved it shows the approver and that Sandcastle
makes the merge commit of the head onto the base; then the merge commit's
SHA, that the base branch is not moved (said only until Sandcastle
records the base's advance; then the paragraph names the merge commit
alone), and that the roots wait for their
plan by a root run (for a base that held the head already: that the roots
are planned on the base's commit itself and no merge commit is made);
then each plan set, with its id and merge commit (an older one struck
through: "void: a newer plan set was published", its roots' states kept)
and, for each root of it, its directory and its
state: `planned`, `plan failed`, `applying`, `applied`, `apply failed` or
`apply interrupted`, each while the PR holds the root with `: held, it keeps
this pull request from merging until an approver's sandcastle unlock-root
<owner/repo> <root> plans it again`, the command as it is typed (`releases
it` once the PR is closed); then each root waiting for
another PR's hold, naming that PR, the roots this PR holds itself, each
root an approver's unlock released from it (by whom, when, and whether it is
planned again), that it was closed without merging, and an approval carried
by a hold's end or an unlock ([root locks](root-locks.md)). A line of each root holds the
link `[full output](...)` of its plan and, once its apply ran, `[apply
output](...)` of its apply; the end of the plan's output follows in a
fenced code block at the top level (its fence longer than any run of
backticks in the output, so no line of a plan ends it), then that of the
apply's. A set ends with one of:

- "The plans are saved under the plan set `<id>`: an approver applies them
  with `sandcastle apply <id>`.";
- "Nothing to apply", naming the plan that failed;
- "Applied by `<login>`.", with a note that its run was interrupted and its
  roots without an outcome wait for an approver, when it was.

Then each root waiting for the apply of its upstream roots; or, for an
unmergeable PR, that it cannot be merged onto its base and nothing is
planned. Once every selected root is applied: "Every selected root is
applied. The base branch `<base>` is not moved yet."; once Sandcastle
recorded the PR merged: "Every selected root is applied, and the pull
request is merged: the base branch `<base>` is at the merge commit
`<sha>`." The excerpts of all
plans and applies share one budget over the whole comment: past 60,000
characters (GitHub takes 65,536), each is cut alike to its end, marked
`[…]`, so every root keeps its status and its links; the body is measured
as rendered, fences included, and cut again while it is over. A mergeability
not computed yet is never shown as a conflict. The ids a push or a moved
base made void, and the plan sets of an approval made void, are shown
struck through. A PR left selecting no root is told that no root is
selected any more, with no id. A fork's PR that selects a root shows the
refusal `fork_pr`. A PR that never selected a root gets no comment.

## The roots' status

`GET /v1/roots/{owner}/{repo}/{number}` ([rest](rest.md)) and `sandcastle
roots <owner/repo#N>` ([cli](cli.md)) read a PR's roots without its reply
(`roots/status.rs`), for an approver or an account of `allow`; any other
token is refused 401 `unauthorized` as for the other reads, and learns
nothing of the PR. A PR with no record is `not_found`. MCP has no tool for
it. The answer:

- `basis`, `head`, `base`, `base_sha`: the PR and the revision its
  selection is of;
- `approval` (none: no root selected, or a fork's PR), `approved` and
  `approved_by`;
- `roots`, each selected root in `depends_on` order with its `state`, and
  the `set` and `merge_commit` it is of: `waiting_for_approval`,
  `waiting_for_plan` (approved, its plan not published yet),
  `waiting_for_upstream`, `waiting_for_holder` (it, or a root it follows,
  held by another PR), `planned`, `applying`, `applied`, `failed` (its
  plan or its apply), `apply_interrupted`, or `applied_unmerged` (applied
  under an earlier approval on a merge commit the base never reached, and
  in no set of the current one yet: its void set and that merge commit);
  a `failed` one with its `cause`: the end of its plan's or apply's output
  (the tool's message, which names the lock it failed on), or that its root
  run died on each of its starts;
  each with its `holder` (the PR holding it, this one or another, if any)
  and `waits_for` (the PR whose hold it waits for, if it does: [root
  locks](root-locks.md#a-pr-waiting-for-a-hold)), each beside its page on
  GitHub's web (`holder_url`, `waits_for_url`: `github.web`, else
  `github.url`, then `/<owner>/<repo>/pull/<N>`);
- `sets`: the plan sets of the current approval in the order published,
  each `{id, state, roots}`, its state `to_apply` (the one an approver
  applies now), `applying`, `applied`, `nothing_to_apply` or `void` (a
  newer set published), then the sets a new selection made void, `void`
  with no roots;
- `merge_commit` and `merged`: Sandcastle's merge commit of the current
  approval and whether Sandcastle recorded the PR merged on it;
- `github`: `{merged, base_tip}`, the PR's `merged` and its base branch's
  tip as GitHub shows them at the read (null when GitHub cannot be read):
  apart from Sandcastle's record, so a PR someone merged with a root
  outstanding reads `merged` there while its applied roots read
  `applied_unmerged` and Sandcastle's `merged` is false.

## What an approver sees

- **Approval**: the reply waits under the id; the status reads each root
  `waiting_for_approval`. After `sandcastle approve <id>`, the reply shows
  the merge commit, the status `waiting_for_plan` and
  `waiting_for_upstream`.
- **Plans and applies**: the reply offers the first set (`sandcastle apply
  <id>`); once applied, a pass plans the roots ready next together in one
  set, which the reply offers in turn, the older set struck through (void)
  with its roots still `applied`. A fresh apply of the older id is refused
  `void_plan_set` on every surface.
- **The merge**: once every root is applied, a pass moves the base branch
  to the merge commit: the PR reads merged on GitHub, and the reply says
  the roots are applied and the PR merged, with the merge commit; the
  status reads `merged` and that `merge_commit`, which stays when later
  commits advance the base.
- **A lost answer, a stopped pass**: the next pass finds the base at the
  merge commit and records the merge: the approver sees the merge, no
  `applied_unmerged`, no new approval or apply asked.
- **A moved base**: the base someone moved stays where it is; the applied
  roots read `applied_unmerged` in the reply (with what they applied, on
  which merge commit) and in the status, the old ids are struck through,
  and a new id waits for approval with the applied roots selected again.
  Approving it plans them again on the new base.
- **Merged by someone else**: GitHub shows the PR merged (its files as at
  that merge). With every root applied and the base still at that merge,
  holding the tree they were applied from, the PR is recorded merged there:
  nothing to approve again. With a root outstanding, or the base moved on
  since, the applied roots read `applied_unmerged` and Sandcastle's merge is
  not recorded. Approving the new id plans the roots on the base's commit
  itself (no merge commit); once they are applied with the base still
  there, the PR is recorded merged on that commit with no write. The roots
  outstanding at the merge are reported ([root
  drift](root-drift.md#a-pr-merged-by-hand)).
