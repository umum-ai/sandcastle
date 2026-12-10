# Google Cloud: recovery

How a pass on the `gcp` adapter ([gcp](gcp.md)) recovers a dead execution,
one killed mid-migration among them, and the labelled Cloud Run services and
jobs a staging's state does not hold.

## Recovery

A pass recovers a dead execution on `gcp` as on the local adapter (PRD
§10), with no manual action. Cloud Run may report an execution cancelled
and still start its container afterwards (seen live in 49's walk), so its
report alone proves no death. An execution that took the lease renews it
every 30 s while it runs (`LEASE_RENEW`, a write conditional on the
generation read), and counts dead only once Cloud Run reports it ended (its
one task succeeded, failed or cancelled) or does not know it (a get answers
404: deleted) and its last renewal is 90 s old on the clock
(`LEASE_LIVENESS`: the repository's choice, as for the processes' records
in [gcp](gcp.md); three renewals missed). One that never took the lease counts dead on
the report alone. A container that exits without its terminal write ends
its renewals as it exits, so its death counts at the next pass. The pass
logs it and launches the seq's next start, which converges from the top.

A start counted dead is fenced by its launch key: the pass writes the next
start's fresh key into the lease before it launches it (no holder recorded
yet), and `converge` takes the lease only when its `--launch <key>` is the
lease's, in a write conditional on the generation read. A late container of
a replaced start exits before it writes anything to the journal, takes no
lock, writes no state and touches no service; one already holding the lease
and renewing it is alive, and no pass launches a successor or releases its
lock while its renewals are fresh. The acceptance test `gcp_recovery_late`
holds both. Three dead starts of one seq end it
`failed` at `start`, naming them, and no fourth is launched. The successor
releases the dead execution's record `<name>/sandcastle.lock`, at the
generation read, when the journal names that execution as the locker, and
reads no other staging's record; a record someone else holds ends the seq
`needs_attention`, naming its `ID` and `Who`. A destroy stopped after it
began runs again from its bundles and ends `destroyed`; its image is then
removed by the remover a later pass launches. A build the dead execution
left on Cloud Build is found by its attempt tag (`builds.list`,
`tags="<attempt>"`): still `WORKING`, it is waited for; ended `SUCCESS`, its
image and its `logUrl` are taken, and nothing is submitted again. The
pending bundle of an apply it left is replayed alone, launched with no token
(above). The acceptance tests `gcp_recovery` and `gcp_recovery_locks` hold
each, stopping the execution at a fault-injection point or by cancelling or
deleting it on the Cloud Run double.

## Mid-migration

A converge execution killed after Cloud Run accepted its migration's
`jobs.run` leaves an execution of the stack's job running, its answer read
or lost. Sandcastle records nothing of it: the next start finds it on Cloud
Run. Before any run of a job, `CloudRunJobs` lists the job's executions,
every page, and awaits each that has no `completionTime`, whichever start or
seq launched it, then runs the job anew (a migration reruns on every
apply, so it is replay-safe: [the skill](../skills/use-sandcastle/SKILL.md)).
It awaits, never cancels: a migration stopped half-way may leave half its
changes, and Cloud Run may start a cancelled execution's container late (as
49's walk saw of converge's), which would then run beside the new one. Two
executions of one job never run at once, and the seq reaches `ready` with no
manual action. A dead start that had found the job changed right after its
start ([migrations](gcp.md#migrations)) and died before it recorded that
failure is recovered the same: nothing tells the next start of it, which
awaits the execution, checks the job as it is now and, unless it refuses it,
runs it anew and may reach `ready`. The boundary: an execution of the job that
someone else started is awaited the same (the job is the staging's own, both
labels checked); one that never ends holds the start until Cloud Run's task
timeout ends it. The acceptance test `gcp_recovery_migrate` holds the kills (the
Run double holding the launch's answer, once the execution shows running, and
while the execution of a job found changed is awaited).

## Remnants

The remnants are the Cloud Run services and jobs labelled
`sandcastle=<name>` and `sandcastle-instance=<instance>` (all of the
region's, read page by page: the API filters nothing); a state holds a
service by its `uid` (`google_cloud_run_v2_service`), a job likewise
(`google_cloud_run_v2_job`), and one it does not hold is outside it. So the
migration job a staging's state records is its own on every update, run
again, never outside. What follows of services holds of jobs the same.

A replay of the current seq's pending bundle takes back what its dead start
created: a service outside the state whose `creator` is the settings'
`deployer_account` (the identity every apply runs as) and whose `createTime`
is not before the seq's first start (the lease's `first`, on the pass's
clock, to its full precision, compared with `createTime`'s nanoseconds: a
service created earlier in the same second is not the dead start's) is the
dead start's. It is deleted, not imported (an
import would need the address the bundle's plan creates it under, which
Sandcastle does not infer): a `GET` must still answer the `uid` found, and
the `DELETE` carries the `etag` that `GET` answered, which Cloud Run
refuses (`409`) once the service changed or another took its name; its
`Operation` is awaited, then the bundle is applied and creates the service
anew. This is 49's failure: a late container that created the service and
was stopped before the state recorded it recovers alone, one service left;
the stack's migration job it created is deleted and made anew the same way.
A service no start of the seq created (there before its first start, or
made by another identity) ends the seq `needs_attention` (`outside_state`,
nothing applied) and is left untouched, also when the dead start's own was
removed in the same pass; a removal refused because the service was
replaced meanwhile lists everything outside the state then, the
replacement included, and removes nothing more. The acceptance test
`gcp_recovery_remnant` holds each; `recovery::remnant` the same on the
local adapter, where a container is removed by its full id (`docker rm
--force <id>`) and docker's creation time stands for `createTime` (docker
records no creator). `docker ps` gives that time only to the second, too
coarse beside the lease's `first`, kept to the nanosecond: the containers it
lists are read again by id with `docker container inspect`, whose `Created`
has the nanoseconds, so in the second of the first start a container made
before it stays and one the dead start made after it is recovered. One gone
between the two reads is no remnant any more.

Each service or job left outside gives two commands
that stand alone, needing no execution's directory (`GcsTofu::outside`):

```
sandcastle import --settings /secrets/settings/settings.yaml --name first --bundle 3f0c…e1 '<address>' projects/p/locations/europe-west1/services/sc-first-stray
gcloud run services delete sc-first-stray --region europe-west1 --project p
```

and of a job, its full name in the import and its own delete:

```
sandcastle import --settings /secrets/settings/settings.yaml --name first --bundle 3f0c…e1 '<address>' projects/p/locations/europe-west1/jobs/sc-first-hello-migrate-older
gcloud run jobs delete sc-first-hello-migrate-older --region europe-west1 --project p
```

A destroy removes the staging's jobs with its IaC destroy; its verification
lists the labelled services and jobs again, and one that survives keeps the
seq from `destroyed`, named (`gcp_remnants`). No pass sweeps Cloud Run jobs.

`import` names the instance settings' path (the converge job's), the
staging and the digest of the bundle the seq was applying; the human
replaces `<address>` with the stack's resource address of the service and
runs it in a directory of their own, with the instance settings at that
path (or their own copy's path) and Google credentials that may read the
Store and the state bucket (`GOOGLE_OAUTH_ACCESS_TOKEN`, which `tofu`'s
`google` provider and `gcs` backend read too) and, for a bundle with
assets, pull from the images repository (`roles/artifactregistry.reader`
on that repository; a project owner holds it already) and, for a bundle
with `env_secrets`, read each secret of its mapping
(`roles/secretmanager.secretAccessor` on those secrets; a project owner
holds it too). `sandcastle import`
(`gcp/import.rs`) reads the staging's journal and its recorded bundle from
the Store, pulls each asset the bundle records by its digest from the
incarnation's package on Artifact Registry with that credential into a
fresh `./sandcastle-import/assets/<svc>` (one that cannot be pulled or is
refused stops it before any binary runs,
[gcp](gcp.md#asset-bundles)), materialises the bundle (the stack and its
modules as applied) under `./sandcastle-import/stack`, takes the bundle's binary at its
version built for the host (the `tofu` on `PATH` reporting that version,
else kept or downloaded under `./sandcastle-import/iac`, also when that
`tofu` cannot answer `version`, as a `mise` shim outside its project; the bundle's
checksum is of the converge job's `amd64`, which an `aarch64` host cannot
run), writes the `gcs` backend (the state bucket,
prefix `<name>`) into the root module and runs `init`, then `import
-input=false -no-color -lock=false` with the bundle's inputs (`-var name`,
`images` by reference, `assets` as those directories, `refs`) and its environment (the config's
`env`, `TF_VAR_*` included, and each secret of the bundle's mapping, read
again from Secret Manager with the operator's own credential, [bundles](bundles.md#the-env-secrets)), then the address and the service's or job's
full name; it prints their output. `delete` deletes it instead. Either way an
approver's update or destroy then checks again.

## The tick and its retries

The Scheduler job `<prefix>-tick` ([gcp](gcp.md#the-bootstrap-module))
runs the reconcile job every 5 minutes. A run that Google refuses or that
gets no answer within the attempt's deadline (60 s) is tried again: up to
three retries, the first 10 s after the failed attempt, the backoff
doubling twice up to 40 s, none later than 240 s after the tick, so before
the next one. Retrying a run that did start costs one more pass, which
does nothing the first did not.

`sandcastle reconcile` exits non-zero only when its pass could not do its
work: the Store failed a part of it, the list of owed replies included
(on `gcp` the Store is Cloud Storage, so Google's credentials refused fail
it so too), or the settings or the
process's record could not be read or written before it began. Its lines
are printed all the same. An error of one part that is no Store's (a
staging's, GitHub's, the sweep's removals, the remover's launch, the
reclamation's) is a line of
stderr, and the command exits 0. The reconcile job retries a failed
execution once (`max_retries` 1): Cloud Run starts the retry after a delay
that Google sets and the module cannot; the task's timeout, 180 s, leaves
the rest of the 5 minutes to it. A retried pass need not end before the
next tick: a pass takes over nothing a live one holds.

### The two 401s of 49's walk

Two ticks of 49's walk on `fixmate-r0` were refused by the Run API with
401 (the Scheduler's log: `UNAUTHENTICATED`, `URL_ERROR-ERROR_AUTHENTICATION`),
at 00:00:03 and 00:15:16 on 2026-12-08; every other tick of both stands
of that walk got 200 (read with `gcloud logging read`, decision 4). What
was checked in `bootstrap/gcp` and found right: the token is OAuth (the
Run API takes no OIDC token) of scope `cloud-platform`, minted for the
service identity, which holds `run.invoker` on the reconcile job (a
missing role answers 403, not 401), and the project's Cloud Scheduler
service agent holds `roles/cloudscheduler.serviceAgent`, which may mint it
(without it every tick would fail). Both refusals came on the walk's second
stand: its teardown at 23:31 deleted the service identity, and its second
`gcp-up` created one under the same email at 23:43, the reconcile job and
its grant at 23:58:03, the Scheduler job at 23:58:15; the first refused
tick came two minutes later, the second after two that passed. A grant
not yet in effect would answer 403, and a token minted for an identity
deleted minutes before under the same email is the likeliest cause left
(Google warns that a new service account reusing a deleted one's name may
be confused with it for a while); that is unverified. The cause stays
unknown, and nothing in the module could be shown wrong: the retries above
are the repair, a refused tick being tried again within seconds.
