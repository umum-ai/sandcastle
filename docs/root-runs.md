# Root runs

The runs that plan a pull request's long-lived roots ([roots](roots.md)):
the write token, the merge commit Sandcastle makes of an approved PR, the
root runs that plan its roots on that commit and save their plans as plan
sets, the lease of a run of the roots, how it bears a fault of the Store and
how its start is found dead, the sets of dependent roots, and the advance of the PR's base branch to the
merge commit once every root is applied. Their apply: [root
applies](root-applies.md).

## The write token

The merge commit and the advance of a PR's base branch to it
([below](#the-base-advanced-and-the-pr-merged)) are the only things
Sandcastle writes to a repository's contents, with a token of its own: an installation token asking for
`contents: write` alone, limited to the roots' repositories (those of the
config's roots) on the PR's own installation, so a config whose roots
span installations still gets one for the PR's. Only `serve` and
`sandcastle reconcile` mint it, in their pass, and never keep it apart
from their own client's tokens; an execution never holds it. On the
local adapter `converge` holds the App's key for its reads alone: no
step of an execution mints the write token or creates a commit. On Google
Cloud it holds no key, only a read-only token limited to the config's
repositories, and its client refuses to mint or create a commit ([the
App](app.md#the-apps-credentials)).

## The merge commit

Each pass of `serve` or `sandcastle reconcile` takes every PR whose
current id is approved and that has neither a merge commit nor an answer
that it cannot be merged. It reads the PR on GitHub, then its base
branch's commit:

- a head other than the recorded one (a push whose delivery has not come
  yet) makes nothing: its delivery makes the id void;
- a base branch or commit other than the recorded one makes nothing under
  the id: the PR's selection is taken again on the moved base, its changed
  paths read again although its head is the recorded one, so the roots
  selected follow those paths; the old id goes void, and a new id is made
  only when roots remain selected. The reply shows that selection;
- a PR GitHub reads `merged` makes no commit while its base branch's
  commit contains the commit its merge put there (`merge_commit_sha`: a
  squash holds no head; GitHub's compare of it to the base's commit
  reads `ahead` or `identical`): its merge commit is the base's commit
  itself ([below](#the-base-advanced-and-the-pr-merged)). GitHub's
  `merged` is historical, so a base moved off the head since (force-moved
  to another line) makes nothing and waits: GitHub makes no test merge of
  a merged PR;
- a mergeability GitHub has not computed yet (`mergeable` null), a test
  merge without its commit, or a test merge commit whose parents are not
  the recorded base commit and head (GitHub lags behind a move) is waited
  for: nothing is made or reported, the pass goes on with the other PRs and
  stagings, and a later pass takes the PR up again (on Google Cloud, whose
  tick is 5 minutes, one every 3 seconds for a minute:
  [passes](gcp-passes.md#the-passes-of-one-execution));
- `mergeable: false`: the approval is recorded as unmergeable and the reply
  says the PR cannot be merged onto its base; nothing is made;
- else Sandcastle creates its own commit (`POST
  /repos/{owner}/{repo}/git/commits`) of the test merge's tree, with the
  base commit and the head as its parents, using the write token, and
  records its SHA on the PR's record. Creating it moves no branch: the base
  branch stays where it was and the commit is on no branch.

A push delivered while the merge commit is pending voids the id. Its
reads of GitHub done and the write token in hand (held, or minted then),
the pass reads the PR's head and base branch again, then the PR's record,
and makes nothing if either changed; nothing is awaited between that read
of the record and the create, which is sent with that token alone. A
token GitHub refuses is dropped and the create is not sent again: a later
pass takes the approval up through the same reads. A push landing while
the create is on its way still finds the pass's write of the record
conditional on the generation it read, so a commit made meanwhile under
the old id is never recorded; it stays on no branch, where it changes
nothing.

## The root run

Each pass of `serve` or `sandcastle reconcile`, after the merge commits,
takes every PR whose current id is approved and has its merge commit, and
claims the root run of each plan set that is due and has none: the record
`roots/run/runs/<set id>` in the Store, written only when absent, so a second
pass, concurrent or later, claims none and starts none (the pass that made
the merge commit usually claims the first at once). The record is the run's
journal and lease: the PR, the approval, the head, the base and its commit,
the merge commit, the roots it plans, the claimer's process and the launch
key of its last start, the execution that start returned, then the
execution that took it, then the plan set it saved, how many admissions had
taken each of its roots then (`taken`, [root
locks](root-locks.md#the-holds)), its starts and its attempt ([a dead root
run](#a-dead-root-run)).

A plan set is the plans of some of the selected roots on the one merge
commit, and has its own id: the first 16 hex of SHA-256 over `plan-set`, the
approval id, the merge commit, the set's root names and the `taken` count of
each, so a root planned again once another PR's hold of it ended gets a new
id. No set holds a root waiting for another PR's hold, nor one following it
([root locks](root-locks.md#a-pr-waiting-for-a-hold)). The first set of an
approval holds every selected root that follows no other selected root
(`depends_on`); the roots that follow one are planned in later sets once
their upstream roots are applied, those ready together in one set
([dependent sets](#dependent-sets)). With A and B following A both
selected, the approval first plans A alone.

Before it claims, the pass mints the run's token: an installation token of the
PR's repository's installation asking `contents: read` alone, limited to that
repository ([the App](app.md#the-apps-credentials)); never the write token.
The `Executor` starts the run with it (`start_root`, given the set's id as the
run's, and its attempt). On the local adapter the run is a process on the
instance's host, `sandcastle root-run --settings <file> --run <set id>
--launch <key>`, logging to `<data>/logs/roots-<set id>.log`, launched as
`converge` is (its mark under `<data>/logs/launches/`), with `serve`'s
environment less every `SANDCASTLE_*` variable of it, and its token in
`SANDCASTLE_GITHUB_TOKEN`; it reads the instance settings and the Store and
opens nothing of the secret area: not the App's key, the webhook secret, the
signing key or the link password. On Google Cloud it is an execution of the
roots job, with the same arguments and token ([gcp
roots](gcp-roots.md#the-runs)).

The run takes its lease ([below](#the-lease-of-a-run)), then reads the config
in effect for its binary (as a staging's apply resolves it: the shipped
`tofu`, a kept or a downloaded binary), checks the merge commit out with its
token as a run checks out any commit (GitHub resolves the SHA to itself, then
its tarball is unpacked under `<data>/work/roots-<set
id>-<attempt>/checkout`), and plans each root
([`IacRunner::plan`](architecture.md)) in that root's directory of a fresh
copy of the checkout under the root's own work directory, the checkout itself
never written to: `init`, then `plan -out=<file>` with the backend the root's
own code declares, nothing overriding it: no override file, no
`-backend-config`, `-state=`, `-lock=false` or `force-unlock`, no variable of
a staging; the tool's data directory and plugins go under the run's own
directory, and the plan file outside the root's directory. The copy keeps the
tree's layout, so a root's relative modules resolve as in the commit; the
dependency lock file `init` writes in its working directory (neither binary
puts it anywhere else, and `plan` reads it there) is written in the copy, so a
root adding a provider still plans and the checkout stays as the merge commit
has it. A backend's relative path would point into the copy: a root's state
file is named by an absolute path. So a second run of the same root reaches
the same state; the place and the credentials of that backend must be
reachable by the run: from the instance's host with that environment, on
Google Cloud as the roots identity (the skill `adopt-sandcastle` tells an
adopter). What the run reads itself (the commit, its archive, the binary) it
asks again after a short fault, as a staging's run does ([the reads of a
run](builds.md#the-reads-of-a-run)), and no tool runs again for it. A checkout
or a binary that fails then fails every root of the run with that error.

## The plan set

Each root's output is kept behind a link to full output
(`/logs/roots.plan-<set id>/<n>/<id>`, `n` its place in the run), its saved
plan under `roots/run/plans/<set id>/<attempt>/<root>` in the Store and the
dependency lock file `init` wrote for it beside it, under `roots/run/locks/<set
id>/<attempt>/<root>` (none when `init` wrote none). The set, `roots/run/sets/<id>`,
written only when absent (the run's commit point: the test fault points
`before-plan-set-save` and `after-plan-set-save` stop a run on either side
of it), holds the attempt that saved it, whose files its apply reads and no
other attempt's, the approval, the
merge commit, each root planned (its directory, whether its plan was made,
the end of its output and its link) and the exact identity of the binary
that made the plans (the binary, its version and checksum, as
`Binaries::exact` pins one for bundles), so that the apply finds that
binary again and no other. A root whose plan fails is shown failed, and the
set has nothing to apply.

The run saves the set and names it on its record, and ends there: it
writes nothing of the PR, and its token, which reads contents alone, cannot
read the PR. A pass of `serve` or `sandcastle reconcile` puts the set on the
PR's record, and makes the reply owe it, only while the approval, the head
and the merge commit the run was given are still the PR's current ones, the
head read live from GitHub on the App's side just before the write (a write
conditional on the generation read). A push voids the id and empties the
approval once delivered; a push whose delivery has not come yet keeps the
live head off the run's head, so nothing is published meanwhile. Either way
the set stays in the Store and is no PR's plan. A reply that shows a plan
set is checked against the live head again each time it is posted or
edited: an edit GitHub refused after the set was put on the record is
written by a later pass only while the PR's head is still the record's, so
a push between the two passes, its delivery not come yet, shows no plan
of the old head. What a pass publishes of an apply (below) is put on the
PR's record by the same rule.

## The lease of a run

A root run, an [apply run](root-applies.md#the-apply-run) and a [drift
run](root-drift.md#the-daily-drift-plan) hold their lease alike
(`roots/lease.rs`), each in the record it writes. A run takes it only while
the record names its launch key and no end, no execution took it under that
key, and the `Executor` says that the run's own execution lives; the write
is conditional on the generation read, and the record read again when
another write came first. It holds the lease until the record names another
start or an end, and asks again at each write: a run that lost its lease
writes nothing more (no plan, output, set or outcome) and begins no further
root. The tool it runs then is not cut short, which would leave the lock of
the root's state behind.

Where the end the `Executor` reports is no proof that the container stopped
(Google Cloud alone), the holder renews its lease every 30 s (`LEASE_RENEW`)
while it runs, in a task of its own that no blocked or repeated call to the
Store holds up; a run that fails ends its renewals as it exits. Each start
renews a record of its own beside it, `roots/run/starts/<launch key>`, also
after it lost the lease: it tells whether the backend lock that start took
may go ([the backend lock of a dead run](gcp-root-locks.md)).

A pass finds a start dead when its last renewal, if it made one, is 90 s old
(`LEASE_LIVENESS`) and its execution, the one that took the lease or else
the one its start returned, is not alive. With neither recorded the launch
key tells (`Executor::launched`): an execution found counts by its own
liveness, whatever became of the launcher; with none found the start is
waited for while its launcher lives, and is dead once that is dead.

Whether the execution lives is an outside read: each kind of run asks it
again by the rule of [the reads of a run](builds.md#the-reads-of-a-run), as
it does its checkout and the download of its binary. A run that did not learn
it takes no lease and runs no tool: a dead start.

A start answered by an error ends nothing, since its execution may run all
the same: the launcher notes on the run's claim since when it waits for no
answer (`unanswered`), and the passes settle the start by its launch key as
above, but with no execution found it is dead once the note is 90 s old,
though that launcher lives.

## A fault of the Store in a run

What a fault of the Store is: [architecture](architecture.md#faults-of-the-store).

- **A root run ends on it as a crash**: no root reads failed for it, and the
  next pass finds the start dead ([below](#a-dead-root-run)). Its commit
  point is the plan set, written once: before it stands the next start plans
  anew; once it stands a pass publishes it, whether the run learnt of it or
  not. The fault is noted on the run's record where that can be written.
- **An apply run and a drift run wait it out** (`again::bearing`,
  `again::stored`), since no pass starts them again: what the Store did not do
  is asked again by the pauses and the 3 minutes of the rule of reads, each
  call with its own, from the first read of the run's record to its end. What
  a call rests on (the lease before a write or an output, the generation of
  the start's own record) is read again before each repeat, in a time of its
  own (`again::stored_on`). No tool is run again for it, and none
  begins before the record says so. Used up, the run ends as one whose process
  died.

An error does not prove that nothing was written, so each repeat finds its
own write. A lease is the run's own when the record names its launch key and
this very execution and no end, after an attempt of this process met a fault;
with another execution under the same key it is not. Before each further
attempt at the lease the run asks anew whether it lives. A run stops as soon
as its record, or an apply's admission, names another start, another
execution or an end.

## A dead root run

A run dead ([above](#the-lease-of-a-run)) before it saved its set is started
again by the pass that finds it so (`roots/recovery.rs`), with no human
action: its record rewritten conditionally on the generation read, under a new
launch key, its starts counted up and its attempt numbered anew, so a start
found dead late takes no lease, and each attempt writes its plans, lock files
and work directory under its own number. A run dead after it saved its set is
published as any ([the plan set](#the-plan-set)), with no other start.

A run gets three starts in all. Dead before its set on the third, its
record reads `failed` with that cause, and with the fault of the Store the
third ended on where that was noted, no pass starts it again, and its
roots read `failed` with the cause in the reply and in the roots' status
(`cause`, [roots](roots.md#the-roots-status)). An approver's approval of the
PR's current id again then starts it afresh (its starts counted from
none: [roots](roots.md#approval)), as does a push, whose new id plans in
runs of its own. A dead apply run is never started again: its roots read
`apply interrupted` and stay held ([root locks](root-locks.md#unlock)).

## Dependent sets

Once every standing set of the PR's approval that has something to apply
has an outcome for each of its roots (a set stands unless a newer one voided
it before its apply, or it is the last and stale: [root
locks](root-locks.md#a-pr-waiting-for-a-hold)) (applied, failed or interrupted: no apply
is waited for, admitted or running), a pass plans together, in one set by
a new root run ([above](#the-root-run)), on the same merge commit, every
selected root in no standing set, waiting for no hold, whose selected
upstream roots are all applied
(read from the applies the sets of the PR's record show): the roots that
become ready together, a wave. With `app` and `cache` following `network`,
`network`'s apply makes one set of both. Before it starts that run it
reads the live revision ([root
applies](root-applies.md#the-live-revision)).

A newer plan set of an approval voids every older one: only the last set
the PR's record holds is applied, a fresh apply of an older one is refused
`void_plan_set` ([root applies](root-applies.md#apply)) and changes
nothing, while the command that applied it, retried, still answers its
own admission. As a wave waits for every apply before it, no set voids
one still waiting for its apply: an older set is applied, or has nothing
to apply. Once every selected root is applied, a pass advances the base
([below](#the-base-advanced-and-the-pr-merged)).

## The base advanced and the PR merged

Each pass of `serve` or `sandcastle reconcile` takes every PR whose
current approval has its merge commit, every selected root applied by its
sets and no merge recorded (`roots/advance.rs`), and reads its live
revision (the PR, its base branch, the PR again, as [the live
revision](root-applies.md#the-live-revision) reads it):

- a head other than the recorded one makes nothing: its delivery voids the
  id;
- the base branch at the merge commit: the PR is recorded merged
  (`merged` on the approval) with no write. So a write whose answer was
  lost, or a pass stopped after the move and before its record (the test
  fault point `after-base-advance`), is never made twice, never reads
  `applied_unmerged` and asks for no approval or apply;
- the base branch at the base commit the plans were made on: the pass
  claims the write, naming its process on the approval (`advancer`) by a
  write of the record conditional on the generation read. A pass that
  finds the claim of a live process (its own process's too: another task
  of it) leaves the write to it, so passes that overlap submit one
  `updateRefs`; the claim is released when its pass ends, and a dead
  holder's is taken over. The pass then mints the write token, reads the
  PR's record again (a record written meanwhile leaves the PR to the next
  pass) and moves the branch with
  GitHub's GraphQL `updateRefs`: one ref, `refs/heads/<base>`,
  `beforeOid` the planned base commit, `afterOid` the merge commit, `force:
  false`, the repository named by the `node_id` of its ordinary read, the
  write token alone (a token GitHub refuses, 401, is dropped). Answered,
  the PR is recorded merged. Refused as the ref moved, the pass reads the
  branch again and judges by the tip it finds: at the merge commit, the
  move was Sandcastle's own (an earlier write whose answer was lost, of a
  holder judged dead) and the PR is recorded merged; elsewhere, the branch
  is left where it is and the PR's base taken as moved (below). The
  selection is taken again only from the record the pass read: one written
  since (a merge recorded meanwhile) is left as it is. Refused as no
  fast-forward or as forbidden, nothing is recorded and the error is told;
  a later pass takes the PR up again. A write with no answer records
  nothing: the next pass finds the branch at the merge commit, or where it
  was, and goes on from there;
- the base branch at another commit of the very tree of the merge commit
  (compared by their `tree`), GitHub reading the PR `merged`: someone merged
  it once every root was applied, so it is recorded merged at that commit,
  with no write, no drift entry and nothing to approve again;
- the base branch anywhere else (someone moved it): it is left where it is, never overwritten. The PR's selection is taken
  again on it, as for any moved base ([root
  applies](root-applies.md#the-live-revision)), with the roots applied
  before: their outcomes move to the record's `unmerged` (each root, the
  set it was applied from, that set's merge commit, the approver and the
  link to its apply's output), each reads `applied_unmerged`, and every
  later selection selects them again together with the PR's own, under a
  new approval id bound to the new base. A root applied again under a
  later approval reads its new state.

A PR whose base branch holds its head already (GitHub reads it `merged`:
someone pushed its head to the base, or merged it on GitHub, and the
base's commit contains the head, the head itself or a later commit) keeps
its roots flow. Its approval reads no test merge and makes no commit: the
merge commit recorded is the base's commit itself, and its roots are
planned there. Once every root is applied with the base still there, the
pass finds the branch at that commit and records the PR merged, with no
`updateRefs`; a base moved again meanwhile reads `applied_unmerged` again.

A PR read closed without merging is never advanced ([root
locks](root-locks.md#the-holds)). A recorded merge releases the PR's holds
of its roots ([root locks](root-locks.md#the-holds)), and stays: later
commits on the base branch change nothing of it, and no pass starts a run for its roots or takes its selection
again. The reply then says that every selected root is applied and the PR
is merged, with the merge commit.
