# Google Cloud

The `gcp` adapter (PRD §8, its GCP column) and `bootstrap/gcp`, the module
that makes an instance in a Google Cloud project. Roadmaps 46 to 48 build
it; this document says what is built so far. The stand that runs
one in a project is [demo/gcp.md](../demo/gcp.md).

## What is built, what is not

Built: the instance itself and a two-service staging, a built image, an
asset bundle and a migration, from create to destroy. `serve` and `reconcile` start
from `gcp` settings, on the Store in Cloud Storage, acting on GitHub as the App with the secrets Cloud Run
mounts; `/v1/health`, the sign-in, MCP, REST, the config and its approval
work as on the local adapter. A create or destroy launches an execution of
the converge job (`Executor`, `executor.rs`), which builds its image on
Cloud Build (`Builder`, `build.rs`), applies the stack with `tofu` on the
`gcs` backend (`sandcastle-iac`'s `gcs.rs`) under Sandcastle's lock on the
state bucket (`StateBackend`, `state.rs`), runs the stack's migrations as
executions of its Cloud Run jobs (`Jobs`, `jobs.rs`,
[below](#migrations)), and lists the labelled Cloud Run services and jobs
outside the state (`Remnants`, `remnants.rs`,
[recovery](gcp-recovery.md#remnants)). The images
the builds push are listed, untagged and deleted on Artifact Registry
(`Images`, `images.rs`, [below](#removing-an-image)) by the remover, an
execution a pass launches ([below](#the-remover)). `serve` runs no
reconciler of its own: the reconcile job's pass, every 5 minutes, is the
reconciler ([below](#serve-and-the-scheduled-pass)).

The asset bundles are on Artifact Registry too (`Registry`, `assets.rs`,
[below](#asset-bundles)): each incarnation's own package of the images
repository, published by the Cloud Build build ([below](#asset-builds)),
read by converge and `sandcastle import` and deleted by the remover; a
reconciler pass's reclamation frees nothing there (deleting a version frees
its bytes) and retires its batch. The asset publishing step is unproven
against Google until the stand (in `ci` the build double publishes).
Recovery with no manual action is built and held on the
doubles ([recovery](gcp-recovery.md)); what the adapter assumes of Google's APIs
is checked by the contract tests against a real project, run on request
([below](#the-contract-tests)).

## Processes and executions

`serve` and `reconcile` are each a process of their own identity,
`process.<32 hex>`, random at each start (`process.rs`): a restart in the
same revision is another identity. It is the `me` of their Ops, which
holds launch, reply and sweep claims. A process lives while its record
`processes/<32 hex>` of the Store, `{"expires": <seconds>}`, has not
expired: written at its start, renewed every 30 s (`Process::keep`),
lasting 90 s. A renewal whose write conflicts (two renewals at once)
reads the record again and writes again. Once a dead process's record
expired, a successor takes its claims over through the core's paths, as
on the local adapter; a process removes the records already expired when
it starts.

`serve` has CPU only while a request is open: between requests `keep`
renews nothing, and its record may have expired when the next request
comes. So every request first renews the record, unless this process did
within the last 30 s (`Process::awake`, the layer `gcp/liveness.rs` over
the whole router), before its handler takes any claim; a renewal that
fails answers 503 `{"code": "internal", …}` and runs nothing. While any
request is open (an MCP stream among them, whose tool calls run beside
the request), the CPU is there and `keep` renews as it does anywhere. A
pass that runs meanwhile finds the record live and takes over none of
the request's claims (its receipt, its launch, its reply): the request
ends what it began. A request whose client went away mid-way leaves its
claims to `serve` while it lives; the scheduled pass takes them over once
its record expired (90 s with no request).

An execution is a Cloud Run execution of the converge job, its id the
execution's own name (`CLOUD_RUN_EXECUTION` in its container); no such name
holds a dot, so the two kinds of id never meet. Its launcher marks the
launch in the Store (`launches/<key>` = `{}`, only while absent), runs the
job (`jobs.run`) with the container overrides `args` (`converge --settings
… --name … --seq … --launch <key>`, in place of the job's) and `env`, then
records the execution over the mark (`{"execution": <id>}`). A launcher
dead between the two leaves the mark: the next pass finds the execution by
the `--launch <key>` of the job's executions, or reads the launch as lost
(its start used). An execution lives until it completes or counts its one
task succeeded, failed or cancelled; one Cloud Run does not know is dead.
`launches/` records are never removed.

The remover (the core's `Remover`) is an execution of the converge job
too, launched the same way under its launch key: the args `remove
--settings … --launch <key>`, no GitHub token minted and no environment
given ([below](#the-remover)).

## `serve` and the scheduled pass

`serve` runs no background loop on `gcp` (`serve::serving` starts one
only on the local adapter): the reconciler is `sandcastle reconcile`, the
reconcile job the Scheduler runs every 5 minutes. A request still does
its whole command before it answers, as on the local adapter: its receipt,
its admission, the launch of its execution and, for a command with a
basis or by comment, its first reply. What waits for the next pass:
the control repository's config (a pending config shows up to 5 minutes
after the control repository changed), the redelivery of failed webhook
deliveries, the receipts left `received`, the recovery of a dead
execution or launcher, the expiry and the `down` of a closed basis, the
sweep and the reclamation, and the replies still owed and their later
edits (a reply edited as its seq moves on is edited at the next pass).

`sandcastle reconcile` prints first `pass of sandcastle reconcile <process
id>`, the text the `by` of an `expired` event it logs carries, then its
lines, and exits 0, also with nothing to do, but when the Store (or
Google's credentials) failed a part of its pass: then non-zero, its lines
printed all the same, and the reconcile job retries it
([recovery](gcp-recovery.md#the-tick-and-its-retries)).

## The remover

The service identity, which runs `serve` and the reconcile job, may not
remove images (they are the stagings' resources, decision 7). So a pass
there only judges ([removal](removal.md)): when it finds a removal owed,
it launches the remover, unless one runs or is being launched (the
`remover` record of the Store), and says `removal is owed: launched the
remover as execution <id>`. The remover is `sandcastle remove --settings
<path> --launch <key>`, an execution of the converge job as the deployer:
the whole sweep, removing, with no GitHub access (`gcp/remove.rs`): it
reads `config/current` for the limits and writes `sweep/`, `builds/` and
`bundles/`, untags and deletes images and deletes asset bundles on Artifact
Registry ([below](#asset-bundles)), a destroyed incarnation's with its
images, their digests then owed to reclamation
([reclaim](reclaim.md#what-an-incarnation-pushed)). It prints
each removal (`removed image sha256:… (untagged …); …`, `untagged image
… ; it stays, still tagged …`), or `nothing to remove`, and exits 0; its
name is `CLOUD_RUN_EXECUTION`, as `converge`'s. A remover that dies
mid-way leaves its marks: the next pass finds the removal owed again and,
the execution dead, launches another, which ends it.

## The execution's GitHub token

An execution never acts as the App: the converge job mounts no secret but
the settings, and `converge` reads none. Before the mark, its launcher
mints an installation token reading the contents of the repositories of the
config the seq was admitted under, and nothing else
([the App](app.md#the-apps-credentials)), and gives it in the execution's
environment: `SANDCASTLE_GITHUB_TOKEN`, with `SANDCASTLE_GITHUB_REPOS` (the
repositories, space separated). A failed mint is a failed `start`: the seq
ends `failed` at `start`. The token is minted on one installation of
the App, so the config's repositories must share one: `approve-config`
on `gcp` asks GitHub as the App for each one's installation and refuses
`config_problems` a config whose repositories span two
([trust](trust.md#config-approval)); the mint refuses them still (no
one installation holds them all), a failed `start`. A destroy reads
nothing on GitHub and mints nothing, nor does the replay of the pending
bundle a dead execution of the seq left (it runs from that bundle): its
launch gives no environment. An execution that would hand over to a newer seq whose
repositories its token does not cover ends there, its lease released, the
seq converging: the next pass starts an execution with a token of its own.

GitHub may refuse that token on a read: 401 (revoked, or forgotten) or
403 (forbidden). The execution then ends as a crash, whatever step the
read failed: it writes nothing terminal, the seq is not failed, its lease
stays its own, and it exits with an error (`GitHub refused this
execution's token: …`). Its start is counted in the journal as any
crash's: the next pass finds the execution dead (`seq N: holder … is
dead; launched start 2`) and starts the seq again, its launcher minting a
new token; a crash of the last of the three starts fails the seq, as any
crash does. On the stand, the fake GitHub revokes a token by its id
(`POST /_stand/tokens/{id}/revoke`) or, armed beforehand (`POST
/_stand/tokens/revoke-next`), the next token minted with a scope, as it
is issued: an execution's, never the App's own; a walk arms it before
the command whose execution it means to crash.

## Builds, state and remnants

A build's context is staged as a gzipped tar at `contexts/<attempt>.tgz` of
the source bucket and built by the builder identity with a `docker
build` step for `linux/amd64`, logging to Cloud Logging only, an image
pushed to `<images_repository>/build:<attempt>` (an asset bundle:
[below](#asset-builds)), and found again by the build's tag `<attempt>`; the context is removed whatever the end. The stack gets each
image as `<images_repository>/build@<digest>`; the bundle and `builds/`
keep the digest ([builds](builds.md#build-keys)). A build's log is Cloud
Build's own `logUrl`, linked as it is.

Each staging's state is the object `<name>/default.tfstate` of the state
bucket: the `gcs` backend, prefix `<name>`, written into the stack's root
module as `sandcastle_backend_override.tf.json` before `init`. Every
`tofu` command runs with `-lock=false`; the one lock an operation honours
is Sandcastle's record `<name>/sandcastle.lock`, beside the object where
the backend writes its own, `<name>/default.tflock`. It is written only
while absent and released only at the generation read, in the shape of
`OpenTofu`'s lock info (`"Operation": "sandcastle"`). Not the native
object itself: the backend creates a missing state object under its native
lock whatever `-lock` says (its `StateMgr`, on the first `init` of a
staging), and that create-only write would fail at an object Sandcastle
already holds. A workspace's objects end in `.tfstate` and `.tflock`, so
none reaches Sandcastle's. A record there that Sandcastle did not write is
another writer's: `needs_attention` and `unlock` work as on the local
adapter. A hand-run `tofu`, locking on, takes only the native lock and is
not refused by Sandcastle's record: run it with the staging's lock
released.

### Asset builds

A service whose build has `output: assets` is built on Cloud Build too:
the builder publishes (`Builder::publishes`), so the core gives the request
a destination, the attempt's tag in the incarnation's package,
`<images_repository>/assets-<incarnation>:<attempt>`. Its `docker build`
step builds the target stage with `--output
type=local,dest=/workspace/.sandcastle-assets` (no image, no label, no
`images`); the asset publishing step (`id` `sandcastle-publish-assets`,
`gcr.io/cloud-builders/gcloud`, `publish.sh` run by `bash`) packs those
files as the asset bundle of PRD §9.3 (the empty config, one gzipped tar of
the files, the artifact type `application/vnd.sandcastle.assets.v1`) and
pushes it to the destination through the OCI distribution API, with the
registry token the host's token service gives for the builder identity's
Google token: its `artifactregistry.writer` on the images repository, no
right added. The build is tagged with the attempt and with
`assets-<incarnation>`. Once it ends `SUCCESS`, its digest is that of the
destination's tag, whatever `results.images` holds; converge records it in
the incarnation's blob record, as a push does, so that removal owes it,
and logs `asset_pushed`; a takeover asks Cloud Build by the attempt's tag
([recovery](builds.md#asset-bundles)). The publishing step is unproven
against Google until the stand.

### Removing an image

The stagings' images are the versions of the package `build` of the
images repository; Sandcastle's tags on them are `<images_repository>/build:<attempt>`,
and an image's id is its version, `sha256:<hex>` (`images.rs`, Artifact
Registry's REST v1). A list reads every page of the package's tags and
groups them by version; a version with no tag is not listed. An untag
deletes the tag by its name, and refuses one outside
`<images_repository>/build:`; a tag already gone is `false`. Deleting a
tag leaves its version, so the sweep then deletes the version, never with
`force` (which would take every tag on it): Artifact Registry refuses to
delete a version a tag still names (its operation ends in
`FAILED_PRECONDITION`), and a version kept so, by a tag that is not Sandcastle's, stays; that is done,
not an error. A version already gone is done too. The delete is a
long-running operation, read every second by the clock until done. Any
other failure leaves the removal outstanding for a later pass. Google
accepts the delete of a version a tag still names and ends its operation
in `FAILED_PRECONDITION` (the contract tests, [below](#the-contract-tests)),
which is done too; the operation is not done in its first answer.

## Asset bundles

An incarnation's asset bundles (PRD §9.3, [builds](builds.md#asset-bundles))
are the versions of its own package of the images repository,
`<images_repository>/assets-<incarnation>`, each tagged with the attempt
that built it; the result block and the events name one as
`<images_repository>/assets-<incarnation>@<digest>`, and the stack gets the
directory its files were unpacked into, `assets{svc}`. Converge never
pushes one (`ArtifactAssets::push` refuses, unreachable: the build
publishes it, [above](#asset-builds)): it finds one by its tag, checks and
pulls one by digest through the OCI distribution API of the repository's
host (`https://<region>-docker.pkg.dev/v2/…`), with the registry token that
the host's token service (the realm of its `/v2/` challenge) gives for the
user `oauth2accesstoken` and the process's Google token (the deployer's in
converge and the remover, the operator's own in `sandcastle import`).
Pulling reads the manifest, checks its artifact type and its one layer,
and checks each digest against the bytes; the files are unpacked as on the
local adapter, a link leading outside their directory refused
(`sandcastle_core::assets`). The remover deletes an asset bundle with its
tags through the REST API (`versions.delete` with `force`, which only that
incarnation's package holds; a version already gone is done), which frees
its bytes: it deletes a destroyed incarnation's asset versions with its
images and owes their digests, and the next reconciler pass's reclamation
finds nothing eligible on Artifact Registry (`eligible` answers nothing,
asking nothing of it) and retires that batch.

## Migrations

A migration is an execution of the Cloud Run job the stack declares under
`migrate`, by its short name, resolved in the instance's project and region
(`projects/<project>/locations/<region>/jobs/<job>`), after the apply and
before the probes (`CloudRunJobs`, `jobs.rs`, Cloud Run Admin API v2, as
the converge identity). For each job, in the declared order:

- `jobs.get`: a job not labelled both `sandcastle=<name>` and
  `sandcastle-instance=<instance>` is refused naming it, never run (a stack
  cannot have Sandcastle run another staging's or instance's job);
- `executions.list`, every page: each execution with no `completionTime`,
  whichever start or seq launched it, is awaited to its end first, so two
  never run at once ([recovery](gcp-recovery.md#mid-migration));
- `jobs.run` with the `etag` read: a job changed or replaced since its
  labels were checked is refused by Cloud Run (`409 ABORTED`) and the
  migration names it, nothing run;
- the execution is read every second on the clock until its
  `completionTime`, never until its first finished task (a job may have
  several); its result is its counts: a failed task's last attempt's
  `exitCode` (`tasks.list`) where Google reports one ("exited with code
  N"), else "failed with no exit code", "was cancelled", or succeeded;
- its output is read from Cloud Logging, `entries:list` naming the
  instance's log view `<instance>-jobs` of the `_Default` bucket in
  `resourceNames` ([the identities](#the-identities)), filtered on
  `resource.type="cloud_run_job"`, the job's name and the execution's
  (`labels."run.googleapis.com/execution_name"`), every page followed (a
  page may be empty and name a next one); an entry is its `textPayload`, or
  its `jsonPayload` as a line of JSON. A succeeded execution is read once; a
  failed or cancelled one again every 5 s until two reads 30 s apart give
  the same entries, at most 2 minutes after its end, on the clock.

Sandcastle keeps that output as the step's full output (`logs/<name>/<seq>/<id>`,
the link of the result block and of the `migrate` event, as on the local
adapter); its last line names the execution's `logUri`, where lines that
arrived after the read are found (Google project access needed). A
failing migration ends the seq `failed` at `migrate` with its message, the
excerpt and that link, the same over MCP, REST and the CLI. The job is the
stack's: a destroy removes it with the IaC destroy, and no pass sweeps
Cloud Run jobs ([removal](removal.md)).

## The Store's and the buckets' keys

Besides the core's records, the Store holds `processes/<32 hex>` (a
process's record) and `launches/<key>` (a launch's mark, then its
execution). The state bucket holds `<name>/default.tfstate` and
`<name>/sandcastle.lock` (and, for the moment `tofu` creates a state,
`<name>/default.tflock`); the source bucket, `contexts/<attempt>.tgz` while
a build runs (the context of an execution that died stays there).

## The REST clients and the credentials

`crates/sandcastle-gcp` calls the APIs' REST (JSON) endpoints through the
workspace's `reqwest` (PRD §13), never the SDK crates. Every call carries an
OAuth access token (`credentials.rs`): `GOOGLE_OAUTH_ACCESS_TOKEN` when it is
set and not empty (the stand's host: `gcloud auth print-access-token`),
else the `authorized_user` ADC file `GOOGLE_APPLICATION_CREDENTIALS` names
when it is set and not empty (the form `gcloud` keeps per account,
`legacy_credentials/<account>/adc.json`: its refresh token is exchanged at
Google's token endpoint, `https://oauth2.googleapis.com/token`; a file of
another type, a service account's key among them, is refused), else the
metadata server's token of the identity the process runs as
(`GCE_METADATA_HOST`, else `metadata.google.internal`); a fetched token is
kept until a minute before its `expires_in` ends, by the injected clock.

The Store (`storage.rs`) is one object per key in the Store's bucket,
through Cloud Storage's JSON API: a get is a media download whose generation
is its `x-goog-generation`; a put is a media upload with
`ifGenerationMatch` (0: only while absent); a delete carries
`ifGenerationMatch`, and a 412 or a 404 is the contract's conflict; a list
is by `prefix`, page by page. A generation is Cloud Storage's object
generation: the Store's contract takes every generation as an opaque
compare-and-swap value (`sandcastle-core`'s `store::contract`). The `Store`
trait is synchronous: each call blocks its thread with `block_in_place`, so
it needs a multi-threaded runtime (the binary's).

The tests point the clients at in-process doubles by base URL
(`double/`, feature `double`): the metadata server's token, Cloud
Storage's objects, Cloud Run's job executions and services, Cloud
Build's builds and Artifact Registry's tags and versions (which the build
double pushes into), scripted from the APIs' documentation, handing out
nonsequential generations and lists in pages. `sandcastle`'s acceptance
tests run `serve` and `converge` on them, with a double of `tofu` on the
`gcs` backend whose native lock is the storage double's object. No test
talks to Google.

## The contract tests

What the adapter assumes of Google's APIs is checked against a real
project by the contract tests: the example `contract` of `sandcastle-gcp`
(`crates/sandcastle-gcp/examples/contract`). The gate builds and lints it
(`cargo test` builds examples, clippy's `--all-targets` lints them) and
never runs it, whatever `SANDCASTLE_GCP_TEST_PROJECT` says: it is no test
target, and the xtask refuses a workspace where it would be one
(`xtask/src/contract.rs`). One command runs it: `mise run contract --
[point…]` (`scripts/contract.sh`), every point when none is named, in
`SANDCASTLE_GCP_TEST_PROJECT` (region `SANDCASTLE_GCP_TEST_REGION`, else
`europe-west1`), with the `authorized_user` ADC file of
`GOOGLE_APPLICATION_CREDENTIALS` (by default the one `gcloud` keeps for its
active account). It runs the gate's own build of the example, and keeps its
log at `docs/contract/<UTC time>-<commit>.log`, the first line naming the
commit it ran on; the log is committed with the verdicts below.

Each of the eight points gives a verdict, `true` when Google answers as
the adapter assumed, `false` when it does not, or breaks with none (the
suite's fault, or an answer not to be had): a point that gave its verdict
is not run again; one that broke is repaired and run again alone. All the
suite makes carries the prefix `sc-contract` (a Cloud Run job, an Artifact
Registry repository, a bucket); a run begins by removing what an earlier
broken run left under it and ends by removing all of it, then lists what
is left, which must be nothing (its cleanup held on the doubles by
`tests/it/contract.rs`). Its Cloud Build builds push nothing and stay in
the build history, which keeps every build.

The verdicts, on `fixmate-r0` (the logs `docs/contract/20261207T212312Z-e456ff134897.log`,
all eight points, and `docs/contract/20261207T213653Z-9691841ea8d3.log`,
the one point that run gave no true verdict on; both ended with nothing
left under the prefix). All eight have their verdict: no round runs them
again.

| Point | Verdict | Run | What Google answered; the repair |
|---|---|---|---|
| the `Execution` in the metadata of `jobs.run`'s operation | true | 2026-12-07 | `metadata` of `@type` `…run.v2.Execution`, its `name` `…/jobs/<job>/executions/<job>-<5 chars>` |
| the overridden `args` in `Execution.template` | true | 2026-12-07 | `template.containers[0].args` the override's; the adapter's lookup of a launch by `--launch <key>` found the execution |
| `CLOUD_RUN_EXECUTION` being the short name | true | 2026-12-07, second run | the container read `<job>-<5 chars>`, the last segment of the name `jobs.run` answered (its line in Cloud Logging). The first run's `false` was the suite's: it read only Cloud Logging's first page, which may hold no entry while a search goes on; repaired, run again alone |
| `builds.list`'s filter `tags="…"` | true | 2026-12-07 | the build of that tag, and no build for another tag |
| `init -lock=false` | true | 2026-12-07 | `tofu init` on the `gcs` backend succeeded |
| an override file's backend where the stack declares none | true | 2026-12-07 | `apply` wrote the state as the bucket's object `<prefix>/default.tfstate`, no local `terraform.tfstate` |
| deleting a tagged version answers 400 `FAILED_PRECONDITION` | false | 2026-12-07 | the delete is accepted (200, an operation not done); the operation ends with the error 9 (`FAILED_PRECONDITION`, "Cannot delete version … because it is tagged."), the version and its tags kept. Repaired: the adapter takes that operation's end as done (it already did: its codes 9 and 5), its 400 branch removed, the double answers as Google (`tests/it/images.rs`) |
| a version delete's operation done at once | false | 2026-12-07 | not done in its first answer, in each of 3 deletes: the adapter reads the operation every second until done, as it did; nothing to repair |

## The settings

On `gcp` the instance settings (PRD §12) hold `cloud: {adapter: gcp, gcp:
{…}}` with these keys (`GcpCloud`, no other), written by the module from
the names it creates (its outputs repeat them):

| Key | What |
|---|---|
| `project`, `region` | where the instance runs |
| `secrets` | the directory of the secret files, `/var/lib/sandcastle/secrets` in the image: each a link to the file Cloud Run mounts |
| `store_bucket` | the Store's bucket |
| `state_bucket` | the stagings' IaC states |
| `images_repository` | the Artifact Registry repository of the stagings' images, `<region>-docker.pkg.dev/<project>/<repository>` |
| `source_bucket` | the bucket the stagings' build contexts are staged in for Cloud Build |
| `instance` | the value of the label `sandcastle-instance` on what the instance makes: the module's `prefix` |
| `converge_job` | the Cloud Run job whose executions run `converge` |
| `service_account`, `deployer_account`, `builder_account`, `runtime_account` | the identities of PRD §11.3, by email |

The rest of the settings is as on the local adapter: `public_url` (the
service's Cloud Run URL, `https://<service>-<project number>.<region>.run.app`,
known before the service exists), `github`, `clients`,
`allow_http_client_ids` and `control`. The config holds no cloud key.

## The secrets

`serve` reads the secret files of `sandcastle-local`'s secret area
(`signing-key`, `github-app-id`, `github-app-key`,
`github-app-client-secret`, `github-webhook-secret`) from `cloud.gcp.secrets`.
Each is a Secret Manager secret `<prefix>-<file>` that Cloud Run mounts as a
volume of its own at `/secrets/<file>`, its one item `<file>`, mode 0400 (the
secret area takes only files its owner alone may read); the image links
`/var/lib/sandcastle/secrets/<file>` to it. The settings are the secret
`<prefix>-settings`, mounted at `/secrets/settings/settings.yaml`, the
`--settings` of `serve` and of the converge job.

## The identities

The four identities of PRD §11.3 are service accounts the module makes,
`<prefix>-service`, `-deployer`, `-builder` and `-runtime`, each grant on the
narrowest resource that holds it (`bootstrap/gcp/identities.tf`):

| Identity | Runs | Can |
|---|---|---|
| service | `serve` and the reconcile job | run the converge job with overrides (`run.jobsExecutorWithOverrides` on the job) and read and list its executions (`run.viewer` on the job: the executor role has neither `run.executions.get` nor `.list`); invoke the reconcile job (`run.invoker` on that job alone: the Scheduler's tick calls it with this identity's token); read every instance secret, the App key among them (it mints the executions' tokens); write the whole Store bucket; read the state bucket (`unlock` reads the lock records). Nothing on Artifact Registry or Cloud Build, at the project or on a repository: images are a staging's resources (decision 7), the deployer removes them |
| deployer | the converge job | read the whole Store bucket, write it but `trust/` and `config/` (`objectAdmin` under an IAM condition excluding both prefixes); write the state bucket; stage and remove build contexts in the source bucket; read the settings secret alone, never the App key's; submit and list builds (`cloudbuild.builds.editor`); deploy Cloud Run services (`run.admin` under an IAM condition: never on the instance's own service and jobs, below) and read every Cloud Run resource (`run.viewer`); act as builder and runtime; push to the images repository, read it and remove from it (`artifactregistry.repoAdmin` on that repository alone: tags and versions, asset bundles among them) |
| builder | Cloud Build | push to the images repository (images, and asset bundles from the asset publishing step); read the build source bucket; write logs |
| runtime | the stagings' services | nothing yet |

The deployer also reads migration jobs' output from Cloud Logging, through one
view and nothing else: the module makes the log view `<prefix>-jobs` of the
project's `_Default` bucket (global; `bootstrap/gcp/logs.tf`), filtered to
`resource.type="cloud_run_job"`, its description the module's labels (log
views take none), and grants the deployer `roles/logging.viewAccessor` under
the IAM condition `resource.name == "projects/<project>/locations/global/buckets/_Default/views/<prefix>-jobs"`.
It holds no other `roles/logging.*` role; the adapter lists the entries with
`entries:list` naming that view in `resourceNames`.

The deployer is deliberately powerful (it runs only approved code): its
limits are the trust area, the App key and the instance's own Cloud Run
resources. Its `run.admin` holds under the condition that the resource
does not carry the instance's tag (`!resource.matchTagId(<key>, <value>)`):
the module makes the project's tag key `<prefix>-instance` with the value
`own` and binds it to `<prefix>-serve`, `<prefix>-converge` and
`<prefix>-reconcile` in their region (`bootstrap/gcp/tags.tf`,
`local.own_run`). IAM conditions tell Cloud Run's services and jobs apart
by their tags, which both take; `resource.name` lists no Cloud Run type. So
it cannot update them, delete them, run them with overrides (the reconcile
job runs with the App key, PRD §11.3) or change their IAM, nor take the
binding off (that needs the tagged resource's permissions and `tagUser`
on the value), while its project-wide `run.viewer` keeps it reading them
and their executions, and the stagings' services, which carry no tag, stay
its own. Whoever applies the module makes the tag key and its bindings:
`roles/resourcemanager.tagAdmin` and `tagUser` on the project, which an
owner holds. The Store bucket has uniform
bucket-level access, which IAM conditions need; the condition names the
object paths `projects/_/buckets/<bucket>/objects/trust/` and `…/config/`.

## The bootstrap module

`bootstrap/gcp` (OpenTofu, `google` and `random` providers, their lock
kept) makes an instance in a project, in two steps of its variable `image`:

1. `image` null: the APIs it uses (enabled and left enabled on destroy,
   `logging.googleapis.com` among them), the
   identities and their grants, the log view `<prefix>-jobs`, the buckets, the Artifact Registry
   repositories (`<prefix>-images` for the stagings' images and asset
   bundles, `<prefix>-instance` for
   Sandcastle's own image), the secrets and the settings. The image is then
   copied by its digest into `<prefix>-instance` from
   `ghcr.io/umum-ai/sandcastle`, which Cloud Run cannot pull from. GitHub
   Actions builds it there (`.github/workflows/image.yml`, decision 20)
   from the repository root (`bootstrap/gcp/Dockerfile`: the release binary
   for `linux/amd64`, its dependencies a layer of their own, the pinned
   `tofu`, the secret links, the stand's repositories), tagged by its
   commit and by its inputs (`scripts/image-tag.sh`), the same image for
   every stand.
2. `image` by digest (`…@sha256:…`, the variable refuses another form):
   `serve`'s Cloud Run service (from zero to one instance, CPU only during
   requests: it runs no reconciler of its own on `gcp`; public with the
   invoker check off rather than an `allUsers` binding, health `GET
   /v1/health`), the converge job (one task, no retries), the reconcile
   job (`sandcastle reconcile --settings …` as the service identity with
   `serve`'s secrets, one task retried once, 180 s) and the Cloud
   Scheduler job `<prefix>-tick` (enabling `cloudscheduler.googleapis.com`),
   which every 5 minutes POSTs the Run API's `…/jobs/<prefix>-reconcile:run`
   with an OAuth token of the service identity, retrying a refused run
   ([recovery](gcp-recovery.md#the-tick-and-its-retries)), its description the module's
   labels (Scheduler jobs take none), all of that digest.

Every bucket (the Store's, the state's, the build source) has soft delete
off from its creation, uniform access and public access prevented. The
module assembles the instance settings from the names it creates and the
service's URL, stores them as the secret `<prefix>-settings`, and repeats
each key of `cloud.gcp` (and `public_url`) as an output. Its variables are
the project, region, prefix, labels (every resource that takes labels; a
service account's description holds them), the image, the settings' GitHub
part and the control repository, the approvers (`serve`'s
`SANDCASTLE_APPROVERS`) and the App's secrets.

The sizes are variables too, each with the default of milestone 48 (as
Cloud Run takes them: a CPU such as `1` or `1000m`, a memory such as
`512Mi` or `1Gi`): `serve_cpu` / `serve_memory` (1 / 512Mi),
`reconcile_cpu` / `reconcile_memory` (1 / 512Mi, the reconcile job) and
`converge_cpu` / `converge_memory` (1 / 1Gi); each is an output of the same
name, beside `reconcile_job` (`<prefix>-reconcile`, the Cloud Run job of
`sandcastle reconcile`) and `scheduler_job` (`<prefix>-tick`, the Cloud
Scheduler job that runs it every 5 minutes). The stand overrides a size
from `SANDCASTLE_GCP_<SIZE>` and prints what it deployed
([the stand](../demo/gcp.md#what-it-prints)).

The stand's fake GitHub is no part of the module: `gcp-up.sh` deploys it
beside it, one instance with CPU always allocated. That instance does not
keep the fake's memory: Cloud Run replaces an instance at will, minimum
instances or not (48's first walk saw it twice in ten minutes, with no
change to the service), and a replacement starts empty. So the fake keeps
what it records (the PRs' and issues' states and comments, the default
branches the stand moved, the installation tokens with their reads, writes
and refusals, the App's delivery log) in one record of a Store: a
directory's on the local stand (`fake-github --state-dir`), on this stand
an object of a bucket of the stand, `<prefix>-github-state-<number>`
(`fake-github --state-bucket`, through Cloud Storage's JSON API with the
metadata server's token), whose objects only the fake's own account reads
and writes, and which `gcp-down.sh` removes and counts with the other
buckets. The record, not an instance's memory, is the state: Cloud Run may
start the replacement while the old instance still serves. So each change
(a request answered, a delivery attempt logged) is a transaction: the fake
reads the record, makes the change, and writes the record only over the
generation it read (`ifGenerationMatch`, as the Store's every write). When
another instance wrote it meanwhile, the change is made again on that
state, and only then answered and its deliveries sent: no acknowledged
change is lost, and each comment's, token's and delivery's id is given
once. A read or write Cloud Storage fails (it answers 429 to more than
about one write a second of one object) is tried again five times, after
waits from half a second, doubled each time; then the request is answered
503.
