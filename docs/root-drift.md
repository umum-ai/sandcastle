# Root drift

Where a repository's default branch and its long-lived roots ([roots](roots.md))
part, Sandcastle says so in two places on GitHub: the status of the commit a
hand merge put on a base, and the repository's one drift issue. This document
holds both reporters (a PR merged by hand, the daily drift plan), the issue and
its publisher, and the read of a drift plan's output.

## The record

Both reporters write one record per repository, `roots/drift/<owner>.<repo>`
(`roots/drift.rs`), each by a write conditional on the generation read and taken
again after another's, so reports that overlap keep every entry. What GitHub
shows is rendered from that record alone.

## A PR merged by hand

Sandcastle advances a PR's base only once every root it selects is applied
([root runs](root-runs.md#the-base-advanced-and-the-pr-merged)). So a PR that
GitHub reads merged while a root it selects is not applied by its current
approval (approved or never approved) was merged by someone else. What is applied is
what the applies recorded by then, also when no pass has published it yet and the run
is still at the set's other roots ([root applies](root-applies.md#the-apply-run)); a
PR whose every root was applied is no drift, whoever merged it. A hand merge is found by
its `closed` delivery, or, none come, by a pass: each reads the PR of every
selection that is neither recorded merged nor closed, approved or not. It is
recorded before its selection is taken again: the PR, the commit that merge put on the
base (GitHub's `merge_commit_sha` of the merged PR: a merge commit, a squash, or
the head the base was moved to) and the roots not applied then.

A pass sets a failing status on that commit, never on a later tip, under the
context `sandcastle/roots`: its description names the roots not applied, its link
is the drift issue (the repository's issues while it has none). The PR's roots
flow goes on ([root runs](root-runs.md#the-merge-commit)): an approver approves
and applies on the PR as before. Each of those roots the PR's current approval
applies is marked applied; once all are, the status turns `success` and the entry
reads resolved. The status is read before it is set, so one whose answer was lost
is not set twice; while that one may still land (the grace [below](#the-drift-issue)),
no other is set, which it would hide.

A base moved by a direct push, not through a PR, is no hand merge: the drift plan
finds what it changes.

## The drift issue

One issue per repository holding roots (`roots/drift_issue.rs`), opened by the App
with the first thing to report (a hand merge, or a root a drift plan found not
clear), then edited in place: the PRs not applied, the last 20 resolved, and each
root's state by the last drift plans. Its body opens with a mark of its own, a
comment Markdown does not show: when GitHub's answer to the creation was lost, each
later pass looks for the issue by that mark among those the App opened and adopts it,
also when nothing is left to report by then. An issue someone closed is opened again by the next edit; one
GitHub answers is gone is looked for by its mark too, and replaced when not found.

One process writes at a time, by a claim on the record (`publisher`) that a dead
process's successor takes over. The record keeps the bodies GitHub may show
(`bodies`): the one last known there, and each one sent since, written before it is
sent, so a write whose answer was lost is known to have maybe landed. A pass edits
unless the body it renders is the only one of them; an edit that is answered leaves
that one alone.

A creation or an edit whose answer was lost (none within 10 s, a process dead during
it, a timeout or a gateway's error) may still land: the record notes when it began
(`writing`), and nothing else is written to the issue until the grace of a reply's
POST has passed since, 2 minutes ([app](app.md#replies-and-how-they-are-published)), unless the mark
shows the issue created. So no second issue is opened beside a late one, no late edit
undoes a later one, and every output a late body links stays. After the grace a
creation still not found is taken as never landed: another is made, or none when
nothing is left to report. A write GitHub refused is made again by the next pass.

The issue is pinned by GraphQL `pinIssue`; GitHub pins three
issues of a repository at most, and a refused pin leaves the issue unpinned and is
asked again by each pass until it is taken.

## The daily drift plan

The first pass of a UTC day claims the day's drift run (`roots/drift_plan.rs`): the
record `roots/run/drift-run`, written conditionally on the generation read, so two passes
start one. `POST /v1/drift-plans` ([rest](rest.md)) or `sandcastle drift-plan`
([cli](cli.md)) claims one at any time, whatever the day's did, and answers the run
under way when there is one.

The claim reads, for each repository of the config's roots, the tip of its default
branch, and mints a token that reads the contents of that repository alone. A root a
PR holds ([root locks](root-locks.md)) is skipped. While no repository can be read
nothing is claimed, and a later pass tries again; one among others that cannot be
read has its roots listed failed.

The run is `sandcastle drift-run --settings <file> --run <id> --launch <key>`,
launched as a root run ([root runs](root-runs.md#the-root-run)), its tokens in
`SANDCASTLE_GITHUB_TOKENS`, its log on the local adapter `<data>/logs/drift-<id>.log`.
It holds the lease of its record as a root run does ([root
runs](root-runs.md#the-lease-of-a-run)) and waits a fault of the Store out
([root runs](root-runs.md#a-fault-of-the-store-in-a-run)). It checks each
repository out apart, its reads asked again after a short fault ([the reads of
a run](builds.md#the-reads-of-a-run)), and runs
in each root's directory `init`, then `plan -lock=false -detailed-exitcode`: exit 0 is
clear, 2 drifted, anything else failed. It saves no plan and writes no state, and
takes neither a hold nor the state's lock, so it never stands in an apply's way. Its
work directory goes when it ends.

A pass then records the outcomes. A root found as it was keeps its entry (clear again;
held by the same PR; the same output on the same commit), so a day without changes
edits nothing. A run found dead ([root runs](root-runs.md#the-lease-of-a-run)) is
ended, not started again: the roots it did not plan read failed until the next run. An
error of its start ends nothing: the command that claimed the run is answered it, and
the run, if it was launched, goes on.

## The output of a drift plan

Each output (`roots/drift_output.rs`) is kept under `roots/run/drift-plans/<run>/<root>` while a
repository's drift, or a body its issue may show, links it, and 7 days more, counted
on the clock from when GitHub answered the edit that removed its last link, whatever
its run's age (`unlinked` on the record): a link someone read in the issue still
answers then. An output the issue never linked goes with the next pass that finds it
so. No output goes while an edit is under way. The issue, which anyone who
reads the repository reads, links `<public_url>/v1/drift-plans/<run>/<root>`: a REST
read behind Sandcastle's access tokens, `allow` checked on the call
([auth](auth.md)), never a capability link.
`sandcastle drift-plan <run> <root>` reads the same.
