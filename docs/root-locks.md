# Root locks

A long-lived root ([roots](roots.md)) is held by one pull request at a time,
from the admission of an apply of a plan set holding it ([root
applies](root-applies.md#apply)) to that PR's recorded merge ([root
runs](root-runs.md#the-base-advanced-and-the-pr-merged)) or an approver's
`unlock` of it. This document holds the holds, what a PR selecting a held
root sees and gets, the approval a hold's end carries over a moved base,
and the unlock.

## The holds

The holds of a repository's roots are one record of the Store,
`roots/holds/<owner>.<repo>` (`roots/lock.rs`): for each root it has held,
the number of admissions that ever took it and of unlocks that released it
(`taken`), its hold, if any: the PR (`owner/repo#N`), the plan set whose
admission took it, and that admission itself (its approval, roots, command,
approver and time); and the last [unlock](#unlock) that released it. A PR's roots are all of
its own repository, so the roots of one set are one record.

An apply's admission (`roots/admission.rs`) takes every root of its set in
one write of that record, conditional on the generation read: that write is
the admission's one commit point. Before it nothing is held and no apply can
run; after it every root of the set is held and the admission stands, its
record `roots/applies/<set id>` written from the holds right after (or, when
the admitter stopped first, by the next pass, or by the same command
retried, which answers that admission). The test fault points
`before-root-hold` and `after-root-hold` stop an admission on either side of
it. Two admissions sharing a root never both hold it: the one whose write
comes second reads the other's hold and is refused.

Refused, holding nothing:

- `root_held` (409): a root of the set is held by another PR; the answer
  names it, on each surface (comment, `POST /v1/plan-sets/{id}/apply`, the
  CLI);
- `void_plan_set` (409): another admission took a root of the set since it
  was planned (`taken` is not the count its root run recorded): its plan is
  stale and never applied, and a pass plans that root again.

A hold is released only by an approver's [unlock](#unlock), or when its
PR's merge is recorded: Sandcastle's
advance of the base, or a merge by someone else once every root is
applied (the one [root
runs](root-runs.md#the-base-advanced-and-the-pr-merged) records). Each pass
releases the holds of a PR whose current approval reads merged, so a pass
stopped between the merge's record and the release leaves it to the next.
Nothing else releases a hold: a PR closed without merging, a PR whose apply
failed or was interrupted and a PR left `applied_unmerged` keep theirs until an
approver unlocks them, and their
replies say so ("Held by this pull request …").

A PR's base is never advanced while a live revision reads the PR closed
without merging (GitHub's `state` `closed`, `merged` false): a `closed` or
`reopened` delivery, or the advance's own read, records it on the PR's
record (`closed`), and its reply says the PR was closed and its roots stay
held.

## A PR waiting for a hold

A selected root another PR holds, and every selected root following it
(`depends_on`), waits for that PR unless the PR's current approval applied
it already. Such a root is in no plan set: the first set, and each later
wave ([root runs](root-runs.md#dependent-sets)), holds only the roots that
wait for no hold. A set published before another PR's admission took one of
its roots is stale: no apply of it is admitted (`root_held` while that PR
holds the root, `void_plan_set` after), and a pass plans the set's other
ready roots in a new set, which voids it as any newer set does, so the PR's
independent roots go on.

Once the hold ends, the waiting roots are planned by a new root run with no
new command, on the PR's current merge commit, under a new set id: a set's
id binds the `taken` count of each of its roots
([root runs](root-runs.md#the-root-run)), so a root planned again after
another PR applied it never gets the id of its stale plan.

The reply names each waiting root and the PR it waits for (`` `network`:
waits for demo/hello#2, which holds it: … ``; GitHub links the reference),
and the roots' status ([roots](roots.md#the-roots-status)) gives each root
its `holder` and, for a waiting root, `waits_for` and the state
`waiting_for_holder`, each PR beside the link to its page (`holder_url`,
`waits_for_url`).

## The approval carried

While an approved PR's root waits for a hold, a pass records the holder on
its approval (`waited`). When its base moves meanwhile (the holder's advance,
someone's merge), its new selection carries that approval (`carry` on the
PR's record: the approval id, its approver, the head and the roots it
approved, the holder), and the reply keeps saying the roots wait for the
holder instead of asking for an approval. When the hold ends (no root of the
selection waits any more), a pass records the PR's current id approved by
that approver, `carried` from the holder, if the PR's head is still the
approved head and its selection holds no root the approval did not;
otherwise the carry is dropped and the reply asks for an ordinary approval.
A carried approval that made nothing yet (no merge commit) is carried again
when the base moves before its merge commit (someone's commit on the base
while the holder's hold was still being released), checked against the
same head and roots.
This is the exception to [binding an approval to the base
commit](roots.md#approval). It carries permission to plan. The plan set
itself must still be computed for the new merge commit.

## Unlock

An approver releases a root's hold by naming its repository and name:
`sandcastle unlock-root <owner/repo> <root>` by comment on a pull request
of that repository ([github](github.md#approvals-and-unlock-by-comment)),
`POST /v1/root-locks/{owner}/{repo}/{root}/unlock` ([rest](rest.md)) or
`sandcastle unlock-root <owner/repo> <root>` ([cli](cli.md)); never over MCP
(`roots/unlock.rs`). The release is one write of the repository's holds,
conditional on the generation read: the hold removed, `taken` counted up
(so no set planned before it ever gets the id of a set planned after), the
release recorded on the root (`released`) and its answer under the command
(`unlocks`, by the approver and `<surface>-<request id>`, a comment's
`comment-<id>`). A refusal that depends on the holds (`root_not_held`,
`root_applying`) is recorded there too before it is answered. The
same command again (a comment taken again, a REST or CLI request retried
with its key) answers that first answer, a refusal too, and changes
nothing, even after another PR took the root since: an unlock refused is
tried again by a new command (a new comment, another key).

Refused, changing nothing: `not_approver` from anyone but an approver (as
an approval is; by comment, from any account that may write to the
repository, in `allow` or not); `root_not_held` for a root no PR holds; `root_applying`
while the apply whose admission took it has a root with no outcome yet
(admitted and not started, or running, a root of a multi-root apply still
pending among them), so no admitted apply of a former holder ever runs on a
root released; `wrong_basis` for a comment on a PR of another repository.

The answer, `{repo, root, pr, set, by, at, replanned, approval}`, says what
was released: the PR that held it and its set, the approver and when,
whether the root is planned again for that PR, and that PR's approval id
then. The holding PR's reply shows each root an unlock released from it, by
whom and when.

When the holding PR is open and its apply of the root failed (the tool's
error, or a saved plan gone stale because the root was changed outside
Sandcastle) or was interrupted, or it reads `applied_unmerged`, the unlock plans that root again for that PR
(`replanned`), with no other command, the unlock being the approver's
authority:

- a failed or interrupted root of the PR's current approval is planned again on its
  current merge commit: a pass plans it in a new set, with every root of
  the PR's last set if that set was not applied yet (a root unlocked before,
  a wave waiting for its apply), which the new set voids; a root already
  applied is not planned again. The set's id differs from the earlier
  set's, whose roots, approval and merge commit it may share, since the
  unlock counted `taken` up;
- when the base moved since the PR's last approval (`applied_unmerged`, or
  a failed or interrupted apply followed by a moved base), the approval of the
  earlier selection is carried to the current id by the unlock if the head
  is still the approved one and the selection holds no root it did not
  (`unlocked` on the approval, by the unlocking approver); after a push the
  PR needs an approval as any. The merge commit is then made and the roots
  planned as after any approval.

A root left `apply failed` or `apply interrupted` without its unlock keeps
the PR from merging: what its apply changed is unknown, and the reply names
at the root the command that goes on, `sandcastle unlock-root <owner/repo>
<root>` as it is typed. So it stays when a moved base or a push
selects the PR's roots again: the root stays selected, and no approval
plans it before its own unlock. An apply admitted whose approval was voided
before its run started never starts, and a pass ends it as interrupted (as
it ends a dead run of a void set), so that its roots can be unlocked. A PR waiting for the released root is
planned once the hold ends ([above](#a-pr-waiting-for-a-hold)): a set of
its not applied yet is planned again with it.
