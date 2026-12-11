# Google Cloud: `serve` and the passes

Who runs the reconciler's passes on the `gcp` adapter ([gcp](gcp.md)), and
when. `serve` runs no background loop there (`serve::serving` starts one only
on the local adapter), since Cloud Run takes its CPU away between requests:
the reconciler is `sandcastle reconcile`, the reconcile job
(`cloud.gcp.reconcile_job`). The Scheduler runs it every 5 minutes, the tick,
and Sandcastle launches it at once when the [long-lived roots](root-runs.md)
can go on.

## What a request does, and what waits

A request does its whole command before it answers, as on the local adapter:
its receipt, its admission, the launch of its execution and, for a command
with a basis or by comment, its first reply. What waits for the next pass: the
control repository's config (a pending config shows up to 5 minutes after the
control repository changed), the redelivery of failed webhook deliveries, the
receipts left `received`, the recovery of a dead execution or launcher, the
expiry and the `down` of a closed basis, the sweep and the reclamation, and
the replies still owed and their later edits (a reply edited as its seq moves
on is edited at the next pass).

## The passes launched at once

The roots' flow waits for no tick. A pass is launched, an execution of the
reconcile job, by:

- `serve`, after a request made one due and before its answer leaves
  (`gcp::launching`): an approval of a PR's roots, an apply admitted, an
  unlock of a root, a drift plan asked for, a PR closed, reopened or merged;
- the execution of a root run, an apply run or a drift run, as the roots
  identity, once its outcome is in the Store, or its failure past
  (`gcp::after_run`): when the run's record names it as the holder of the
  lease, so a container that started too late launches none.

It is run as the Scheduler runs it, its request an empty object: the
identities that launch it may give no overrides. Requests that overlap may
share one launch, made after each of them wrote. The launch is waited for 5
seconds on the clock (`LAUNCH_ANSWER`). One refused, lost or not answered by
then is a line on stderr: it changes neither the answer of the request nor the
exit code of the run, and the next tick does what that pass would have done.
Nothing marks these launches, as nothing depends on one. A run killed, or cut
by its timeout, launches none: the tick finds it dead.

## The passes of one execution

What comes due inside a pass is done by the same execution (`Ops::goes_on`):
the pass over and the replies published, it runs another while one is due at
once, as `serve`'s loop does on the local adapter. So one execution advances a
PR's base, releases its holds and starts the plan of the PR that waited for
them. While GitHub computes the test merge of an approved PR ([root
runs](root-runs.md#the-merge-commit)), the ordinary case right after its base
was advanced, it runs one every 3 seconds (`LAG`), for a minute per approval
(`LAGS`), then leaves the PR to the tick.

An execution with nothing due ends after its one pass and launches nothing.
None begins a pass later than 90 seconds after its start (`PASSES`), half the
job's timeout: it launches another execution for what is due then. A pass the
Store failed ends it.

Passes overlap, of one execution or of several. Each step is claimed by a
conditional write ([root runs](root-runs.md)): they start one run, make one
merge commit that counts and advance a base once.

## What it prints

`sandcastle reconcile` prints first `pass of sandcastle reconcile <process
id>`, the text the `by` of an `expired` event it logs carries, then the lines
of each pass, and exits 0, also with nothing to do, but when the Store (or
Google's credentials) failed a part of a pass: then non-zero, its lines
printed all the same, and the reconcile job retries it
([recovery](gcp-recovery.md#the-tick-and-its-retries)).
