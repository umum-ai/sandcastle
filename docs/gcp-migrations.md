# Google Cloud: the migrations

A migration on the `gcp` adapter ([gcp](gcp.md)) is an execution of the Cloud
Run job the stack declares under `migrate`, by its short name, resolved in the
instance's project and region
(`projects/<project>/locations/<region>/jobs/<job>`), after the apply and
before the probes (`CloudRunJobs`, `jobs.rs`, Cloud Run Admin API v2, as the
converge identity).

The acceptance tests `gcp_migrations` hold each refusal and failure.

## One job, from check to output

For each job, in the declared order:

- `jobs.get`: a job not labelled both `sandcastle=<name>` and
  `sandcastle-instance=<instance>` is refused naming it, nothing run (a stack
  cannot have Sandcastle run another staging's or instance's job; one that
  becomes another's in the moment of its start is below);
- `executions.list`, every page: each execution with no `completionTime`,
  whichever start or seq launched it, is awaited to its end first, so two
  never run at once ([recovery](gcp-recovery.md#mid-migration));
- `jobs.get` again, right before the start: a job whose labels, `uid` or
  `generation` are no longer those of the first read is refused naming it,
  nothing run. The labels are compared themselves, as no document says that a
  change of them moves the `generation`; what a run leaves on the job (its
  latest execution, its `etag`) is no change;
- `jobs.run`, with no `etag`: Cloud Run ignores one and runs the job as it is
  at that moment ([`contract_stale_etag`](gcp-tests.md#the-contract-tests));
- `jobs.get` once more, right after the start was accepted. A job found
  changed, gone or not to be read leaves the execution unconfirmed: it may have
  run another staging's job. This read is made once (20 s without an answer
  fail it too): a job relabelled at its start and put back before a repeat
  would look unchanged. The execution is awaited to its end as any other, never
  cancelled, and only then the migration fails with Sandcastle's own message,
  which names the job and says why. Cloud Logging is not asked for its
  output, since the log view holds every job of the project;
- the execution is read every second on the clock until its
  `completionTime`, never until its first finished task (a job may have
  several). A read that fails, or gives nothing for 20 s, is asked again at the
  next poll, however long that lasts: the staging's lease is not given
  up while a migration may still run. An execution Cloud Run no longer knows
  (`404`) is awaited no more, and the migration fails at once, saying it is
  gone. Cancelled as a whole (its `Completed` condition's
  `executionReason: CANCELLED`) it "was cancelled", whatever its tasks did;
  else its counts: a failed task's last attempt's `exitCode` (`tasks.list`, every page)
  where Google reports one ("exited with code N"), else "failed with no
  exit code", cancelled tasks "was cancelled", or succeeded;
- its output is read from Cloud Logging, `entries:list` naming the
  instance's log view `<instance>-jobs` of the `_Default` bucket in
  `resourceNames` ([the identities](gcp.md#the-identities)), filtered on
  `resource.type="cloud_run_job"`, the job's name and the execution's
  (`labels."run.googleapis.com/execution_name"`), every page followed (a
  page may be empty and name a next one); an entry is its `textPayload`, or
  its `jsonPayload` as a line of JSON. A succeeded execution is read once; a
  failed or cancelled one again every 5 s until two reads 30 s apart give
  the same entries, at most 2 minutes after its `completionTime` (not after
  its end was seen), on the clock, the last wait cut short to end there.

## A read that fails

Every read above but the two that say otherwise is asked again after a fault
that may pass ([the reads of a run](builds.md#the-reads-of-a-run)), each page
of a list on its own; `jobs.run` is sent once. What cannot be read then, or is
refused, fails the migration naming it, until its execution failed: from there
the migration ends with its own failure, whatever the reads after it meet.

- The tasks could not be read: it "failed with no exit code", and its output
  says why the code could not be read.
- The output could not be read, or not to its end: the lines read until then
  are kept, followed by what failed, and by the `logUri` where all of them
  are. No repeat after a fault begins later than 2 minutes after the
  `completionTime`; only the first reading is made later, once, when the end
  was seen later.

The output of a migration that succeeded is a read as any other: not read, it
fails the seq at `migrate`.

## What becomes of the output and the job

Sandcastle keeps that output as the step's full output (`logs/<name>/<seq>/<id>`,
the link of the result block and of the `migrate` event, as on the local
adapter); its last line names the execution's `logUri`, where lines that
arrived after the read are found (Google project access needed). A
failing migration ends the seq `failed` at `migrate` with its message, the
excerpt and that link, the same over MCP, REST and the CLI. The job is the
stack's: a destroy removes it with the IaC destroy, and no pass sweeps
Cloud Run jobs ([removal](removal.md)).

## What the read after the start does not hold

- A change undone before that read is not seen when it moved neither `uid` nor
  `generation`, such as labels changed and put back: the run counts as the
  migration, and its output is shown.
- The failure holds once the converge has recorded it. One killed before that
  (at the start, during the wait, right before its record) leaves what it saw
  unrecorded: the next start awaits the execution, checks the job and runs it
  anew, and the seq may reach `ready` by that checked run.
