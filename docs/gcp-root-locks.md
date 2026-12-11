# Google Cloud: the backend lock of a dead run

A run of the long-lived roots ([gcp roots](gcp-roots.md)) killed while its
`tofu` or `terraform` held the native lock of a root's `gcs` state leaves
that lock behind, and every later plan or apply of the root would fail on it.
The next run that is to use the root, whichever PR it is for, releases it, as
the roots identity (`sandcastle-gcp/src/root_locks.rs`, called between `init`
and what follows it in `sandcastle-iac/src/plan.rs`). Nobody clears a lock
Sandcastle left in a `gcs` backend. The local adapter releases none.

## Where the lock is

Where the tool itself says: `init` writes the backend's kind, bucket and
prefix, as it resolved them from the root's code, into `terraform.tfstate` of
its data directory before it opens the state, also when it then fails on a
lock. The lock is the object `<prefix>/default.tflock` of that bucket,
`default.tflock` with no prefix. Neither the config nor `root_states` names
it.

With another kind of backend, or with nothing written, no bucket is asked,
nothing is deleted and the tool's message stands. Nothing is written by the
`init` of a root whose directory carries a local state of its own: it asks
about a migration, which `-input=false` refuses, with or without a lock, so
that root never plans. The first run after the repository dropped that state
learns the address and releases the lock.

## Whose it is

Both tools write `<user>@<host>` (`Who`) into a lock as they take it, the user
as the container's `/etc/passwd` names the process's uid, before any `$USER`.
Cloud Run gives every container one host name. So before its first tool each
start renames its uid's entry there to `sandcastle-<launch key>`
(`gcp/user.rs`), an entry added when there is none: the container is that one
start's, and the root's code is never touched. A start that cannot do so fails
before any tool. The key leads to the launch mark
([gcp roots](gcp-roots.md#the-launch-marks)): the kind of run, its id and
attempt. A lock naming no mark of this instance is someone else's.

## Whether it may go

Each start keeps a record of its own, `roots/run/starts/<launch key>`
(`roots/starts.rs`): its execution, and its renewals, written before its
first tool and renewed beside the lease every 30 s for as long as its process
works, also after it lost the lease. So what became of the run's record tells
nothing: a push may have voided a plan whose run still lives, and the one
record of the drift run names only the latest.

A start is dead once its last renewal is 90 s old and its execution ended or
is not known to Cloud Run, as for any run
([gcp roots](gcp-roots.md#liveness-and-late-containers)). These questions may
take minutes, so its renewal is read once more after the others, and counts as
it stands then.

| The lock is of | It |
|---|---|
| a dead plan or drift start | is released |
| a dead apply start, its root released from that very plan set by an approver's `unlock-root` ([root locks](root-locks.md#unlock)) | is released |
| a dead apply start, no such unlock | stays, and the tool fails on it |
| a start not shown dead | is waited for, at most 3 minutes on the clock, looked at every 5 s, until it is given back or its start is dead; then the tool fails on it |
| a start of which Cloud Run does not tell: a refusal, or the repeats used up | stays, not looked at again, and the tool fails on it |
| anyone else, or it names no owner | stays, and the tool fails on it |

Whether the execution lives is asked by the rule of [the reads of a
run](builds.md#the-reads-of-a-run). A fault of the Store in the other reads is
the run's own: a plan run ends as a crash, an apply or a drift run waits it
out ([root runs](root-runs.md#a-fault-of-the-store-in-a-run)).

It is deleted only at the generation read: a lock taken meanwhile by another
stays, and is judged by itself. That read is asked again after a fault that
may pass, by the rule of [the reads of a run](builds.md#the-reads-of-a-run);
the delete is sent once. A lock that could not be read stays, and the tool
fails on it.

## The steps of a run

Before each use of a root (a plan, the apply of a saved plan, a drift plan):
`init`; the lock at the address it wrote, judged as above; `init` again when
it had failed and no lock is there any more. `init` takes the lock itself to
make a state that does not exist yet, whatever `-lock` says, so a start killed
there leaves one too, a drift run among them. The plan of a drift run takes no
lock (`-lock=false`): it waits for one only where its `init` failed. The lease
goes on being renewed during the wait.

A lock that stays fails the plan or the apply with the tool's own message,
which names the lock and its owner: in the PR's reply and, as `cause`, in the
roots' status ([roots](roots.md#the-roots-status)); a drift plan's in its
output.

A lock another start takes after the look, before the tool asks for it, fails
the tool as any lock does.

The identity needs no grant beyond its own
([gcp roots](gcp-roots.md#the-identity-and-its-grants)): the objects under the
listed prefixes, the runs' records, the Store's read and the roots job's
executions.
