# Root applies

An approver's apply of a plan set of a pull request's long-lived roots
([roots](roots.md), [root runs](root-runs.md)): its admission, the live
revision a pass reads before each start, the apply run and an interrupted
apply.

## Apply

An approver applies a plan set the PR's reply shows with the one verb of
applies: `sandcastle apply <plan-set-id>` by comment on the PR
([github](github.md#approvals-and-unlock-by-comment)), `POST
/v1/plan-sets/{id}/apply` over REST ([rest](rest.md), behind the guard of
approvals: any live token of the instance, an approver's too) and
`sandcastle apply <id>` with the CLI ([cli](cli.md)). An approver needs no
`allow` for it. MCP has no tool that applies: an agent asks a human.

Refused, changing nothing (the code of each in REST's table):

- `not_approver`: an account outside `SANDCASTLE_APPROVERS`;
- `unknown_plan_set`: an id no PR shows (404);
- `void_plan_set`: a set of an approval a push, or a moved base, made
  void, or one a newer plan set of the same approval voided ([root
  runs](root-runs.md#dependent-sets));
- `wrong_basis`: a comment on another issue or PR than the set's own;
- `nothing_to_apply`: a set with a failed plan;
- `plan_set_applied`: a set whose apply run was claimed: applying, applied,
  failed or interrupted;
- `root_held`: a root of the set held by another PR, which the answer names
  ([root locks](root-locks.md#the-holds));
- `void_plan_set` too for a set another admission took a root of since it
  was planned (stale: a pass plans that root again);
- `fork_pr`: a comment on a fork's PR, as every command there.

Otherwise the admission takes the holds of every root of the set in one
write, its commit point ([root locks](root-locks.md#the-holds)), then writes
`roots/applies/<set id>` (`roots/apply.rs`), only when absent, from them: the
only authority for the apply; a pass, or the same command retried, writes it
from the holds when the admitter stopped between the two. It
records the command that made it: `comment-<comment id>` by comment,
`api-<key>` or `cli-<key>` over REST, the key the request's
`Idempotency-Key` (made by the server without one). That command, retried
by the same account, answers the same admission again, whatever happened
since (its run started, ended, the set made void), also when it lost the
admission's write to its own retry (its request and account are read again
after a write refused); a comment whose reply
was never written (`serve` stopped after the admission's write, the test
fault point `after-apply-admission`) gets that answer from the record when
a pass recovers its reply, not "it may not have run". Another command
answers the same admission while no pass claimed its run, and is refused
`plan_set_applied` once one did. The admission writes nothing of the PR: its record and its reply are derived
from the apply's record by a pass, which publishes it like a plan set. The
answer is `{id, basis, roots, by}`: the set, the PR, the roots in
`depends_on` order and the approver. `serve`'s background loop runs a pass
at once after an admission.

## The live revision

Right before a pass claims each apply run and starts each plan of a
dependent root, after every wait before it (the run token minted, the start
before it), and on every pass once the PR has sets, every selected root
applied too, until Sandcastle records the PR merged, it reads the PR's live head, base branch and base commit
(`roots/start.rs`): the PR, then its base branch, both read twice and taken
only when the two reads are the same; otherwise read once more, at most five
times (`roots/event.rs`), so a base moved while the PR was read is not
missed. The PR's own `base.sha` is not compared: GitHub leaves it at an older
commit of the branch, for an open PR whose base moved as for a merged one:

- a head other than the recorded one starts nothing: its delivery voids
  the id;
- a base branch at the approval's merge commit with every selected root
  applied is no moved base: the advance records the merge ([root
  runs](root-runs.md#the-base-advanced-and-the-pr-merged)); with a root
  outstanding, someone else moved it there, and it is a moved base like
  any other (below), so the outstanding roots are planned again on it;
- a moved base takes the selection again on the new base, as before the
  merge commit: the old id and all its sets go void (the PR's record keeps
  their ids as `void_sets`), and the reply shows the new id and the void
  sets struck through. The roots applied under the old id keep their
  outcome and read `applied_unmerged`, and are selected again with the
  PR's own ([root runs](root-runs.md#the-base-advanced-and-the-pr-merged));
- the PR's record is read again, and nothing is started if it was written
  since.

## The apply run

A pass claims the set's one apply run by a write of the admission
conditional on the generation read, setting the launcher and the launch
key, mints the token of a root run (an installation token asking
`contents: read` on the PR's repository alone; never the write token, never
the App's key) and starts the run through the `Executor`'s `start_apply`,
then records the execution it started. On the local adapter it is
`sandcastle root-apply --settings <file> --run <set id> --launch <key>`,
launched as a root run is (the same filtered environment, its token in
`SANDCASTLE_GITHUB_TOKEN`), logging to
`<data>/logs/roots-apply-<set id>.log`; on Google Cloud an execution of the
roots job ([gcp roots](gcp-roots.md#the-runs)).

The run writes a record of its own, `roots/run/applies/<set id>`: its launch
key, its lease ([root runs](root-runs.md#the-lease-of-a-run)) and each root's
outcome. It takes the lease only while the admission names its key and nothing
was recorded under that key yet. What the record holds counts (in the reply,
the status, the next set, the advance of the base) only under the key the
service's admission of that PR, set and roots names, and goes on counting once
the hold that admission took ended with a merge or an unlock: an outcome no
admission names is none, and the next start writes over it. The run finds
exactly the binary of the plans (`Binaries::exact`: the shipped one if its
checksum matches, else a kept one, else a download, verified; one whose
executable is another is refused at once), checks the merge commit out with
its token, both asked again after a short fault ([root
runs](root-runs.md#the-root-run)), into a fresh `<data>/work/roots-apply-<set
id>/checkout`, and applies the set's roots in `depends_on` order, each from
the plan bytes and the lock file saved in the Store, written to files under
its own work directory. `IacRunner::apply_plan` copies the checkout fresh,
puts the lock file in place as `.terraform.lock.hcl` in the root's directory
of the copy, runs `init -input=false -no-color -lockfile=readonly`, then
`apply -input=false -no-color <plan file>`: no plan of its own, no override
file, no `-backend-config`, `-state=`, `-lock=false` or `force-unlock`, and no
`-auto-approve`, which a saved plan needs not. Right before that `apply`,
after the reads of the saved files, `init` and the wait for a backend lock,
the run asks whether it still holds its lease (`StillLeads`): once a pass
ended it the roots read `apply interrupted`, and nothing may change after.
The tool's data directory and
plugin cache go under the work directory.

Each root's state is written on the run's record before its apply begins
(`applying`) and after it (`applied`, or `failed` with the end of its
output and its link, `/logs/roots.apply-<set id>/<n>/<id>`). Once the passes it caused
are over the PR's reply shows it, whichever of them wrote the reply last ([the
App](app.md#replies-and-how-they-are-published)). That outcome counts from then
on, published by a pass or not (`roots/outcomes.rs`): a selection taken again
(a push, a moved base) keeps each root applied by then selected and
`applied_unmerged` with its set and merge commit, and a hand merge reports
only the roots not applied. A root such an apply applies after its approval
went void is shown so by the next pass. A failure does
not stop the set's other roots. An output the Store does not keep costs no
root its outcome, which is recorded with the end of the output and no link. A
root whose apply failed (the
tool's error, or a saved plan gone stale) shows its failure, its link and
the command that goes on: an approver's `unlock-root` plans it again, with
no push, as it does after an interrupted apply ([root
locks](root-locks.md#unlock)). Nothing runs for it before that; a root
following it waits; an apply of the same set again is refused
`plan_set_applied`.

## An interrupted apply

A pass asks whether each claimed apply run not ended is dead, as of any run of
the roots ([root runs](root-runs.md#the-lease-of-a-run)): an error of its
start ends nothing. One found dead is ended on the run's record, at the
generation it was judged on: every root without an outcome (`pending` or
`applying`) reads `apply interrupted` and waits for an approver; roots already
applied stay applied and are not applied again; no pass starts the run again.
A short fault of the Store or of an outside read interrupts nothing: the run
waits it out itself ([root runs](root-runs.md#a-fault-of-the-store-in-a-run)).
An admission whose approval went void before a pass claimed its run is
withdrawn instead, its roots reading so too. An approver's `unlock` of a root
plans it again ([root locks](root-locks.md#unlock)). On Google Cloud the lock
its tool left on a root's `gcs` state stays until that unlock, and goes with
the next run that uses the root ([the backend lock of a dead
run](gcp-root-locks.md)). A test fault point,
`between-root-applies`, stops a run after a root's outcome is written.
