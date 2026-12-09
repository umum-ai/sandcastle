# Root locks

A long-lived root ([roots](roots.md)) is held by one pull request at a time,
from the admission of an apply of a plan set holding it ([root
applies](root-applies.md#apply)) to that PR's recorded merge ([root
runs](root-runs.md#the-base-advanced-and-the-pr-merged)). This document holds
the holds, what a PR selecting a held root sees and gets, and the approval a
hold's end carries over a moved base. An approver's release of a hold
(`unlock` of a root) is a later step of milestone 56 ([roadmap](roadmap.md)).

## The holds

The holds of a repository's roots are one record of the Store,
`root-locks/<owner>.<repo>` (`roots/lock.rs`): for each root it has held,
the number of admissions that ever took it (`taken`) and its hold, if any:
the PR (`owner/repo#N`), the plan set whose admission took it, and that
admission itself (its command, approver and time). A PR's roots are all of
its own repository, so the roots of one set are one record.

An apply's admission (`roots/admission.rs`) takes every root of its set in
one write of that record, conditional on the generation read: that write is
the admission's one commit point. Before it nothing is held and no apply can
run; after it every root of the set is held and the admission stands, its
record `root-applies/<set id>` written from the holds right after (or, when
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

A hold is released only when its PR's merge is recorded: Sandcastle's
advance of the base, or a base found at the PR's head once every root is
applied (the hand merge [root
runs](root-runs.md#the-base-advanced-and-the-pr-merged) records). Each pass
releases the holds of a PR whose current approval reads merged, so a pass
stopped between the merge's record and the release leaves it to the next.
Nothing else releases a hold: a PR closed without merging, a PR whose apply
was interrupted and a PR left `applied_unmerged` keep theirs, and their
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
This departs from the binding of an approval to the base's commit ([PRD
§14](PRD.md#14-long-lived-infrastructure-roots-replaces-digger)).
