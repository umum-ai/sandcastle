# Google Cloud

The `gcp` adapter (PRD §8, its GCP column) and `bootstrap/gcp`, the module
that makes an instance in a Google Cloud project. The stand that runs one in a
project is [demo/gcp.md](../demo/gcp.md); the adopter's secrets are [gcp
secrets](gcp-secrets.md), the long-lived roots [gcp roots](gcp-roots.md).

## What is built, what is not

Built: the instance itself and a two-service staging, a built image, an asset
bundle and a migration, from create to destroy, and the runs of the
[long-lived roots](gcp-roots.md#the-runs). `serve` and `reconcile` start from
`gcp` settings, on the Store in Cloud Storage, acting on GitHub as the App
with the secrets Cloud Run mounts; `/v1/health`, the sign-in, MCP, REST, the
config and its approval work as on the local adapter. A create or destroy
launches an execution of the converge job (`Executor`, `executor.rs`), which
builds its image on Cloud Build (`Builder`, `build.rs`), applies the stack
with `tofu` on the `gcs` backend (`sandcastle-iac`'s `gcs.rs`) under
Sandcastle's lock on the state bucket (`StateBackend`, `state.rs`), runs the
stack's migrations as executions of its Cloud Run jobs (`Jobs`, `jobs.rs`,
[below](#migrations)), and lists the labelled Cloud Run services and jobs
outside the state (`Remnants`, `remnants.rs`,
[recovery](gcp-recovery.md#remnants)). The images the builds push are listed,
untagged and deleted on Artifact Registry (`Images`, `images.rs`,
[below](#removing-an-image)) by the remover, an execution a pass launches
([below](#the-remover)). The reconciler is the reconcile job's pass, every
5 minutes and when one is due at once ([passes](gcp-passes.md)).

The asset bundles are on Artifact Registry too (`Registry`, `assets.rs`,
[below](#asset-bundles)): each incarnation's own package of the images
repository, published by the Cloud Build build ([below](#asset-builds)),
read by converge and `sandcastle import` and deleted by the remover; a
reconciler pass's reclamation frees nothing there (deleting a version frees
its bytes) and retires its batch. In `ci` the build double publishes the
bundles; the publishing step itself has run against Google on the Google Cloud
stand.
Recovery with no manual action is built and held on the
doubles ([recovery](gcp-recovery.md)); what the adapter assumes of Google's APIs
is checked by the contract tests against a real project, run on request
([gcp tests](gcp-tests.md#the-contract-tests)).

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

An execution is a Cloud Run execution of the converge job, or of the roots job
([gcp roots](gcp-roots.md#the-launch-marks)), its id the execution's own name
(`CLOUD_RUN_EXECUTION` in its container); no such name holds a dot, so the two
kinds of id never meet. Its launcher marks the launch in the Store
(`launches/<key>` = `{}`, only while absent), runs the job (`jobs.run`) with
the container overrides `args` (`converge --settings … --name … --seq …
--launch <key>`, in place of the job's) and `env`, then records the execution
over the mark (`{"execution": <id>}`). A launcher dead between the two leaves
the mark: the next pass finds the execution by the `--launch <key>` of the
job's executions, as a launcher answered by an error does at once, or reads
the launch as lost (its start used). An execution lives until it completes or
counts its one task succeeded, failed or cancelled; one Cloud Run does not
know is dead. `launches/` records are never removed.

The remover (the core's `Remover`) is an execution of the converge job
too, launched the same way under its launch key: the args `remove
--settings … --launch <key>`, no GitHub token minted and no environment
given ([below](#the-remover)).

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
/_stand/tokens/revoke-next`), the next execution's token as it is issued
(limited to repositories, `contents: read` alone; never one of `serve`'s
own), armed before the command whose execution it means to crash.

## Builds, state and remnants

A build's context is staged as a gzipped tar at `contexts/<attempt>.tgz` of
the source bucket and built by the builder identity with a `docker
build` step for `linux/amd64`, logging to Cloud Logging only, an image
pushed to `<images_repository>/build:<attempt>` (an asset bundle:
[below](#asset-builds)), and found again by the build's tag `<attempt>`; the context is removed whatever the end, once the end is known: a create Cloud Build refuses with a client error (`4xx` but `408`) made no build, so the context and the build's token version go at once; a create whose answer was lost or failed otherwise, or a poll that failed, leaves the end unknown (`Unread`), the claim kept, and the context stays for the queued build until a `find` (a takeover's, a removal's) sees the build end. The stack gets each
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
([recovery](builds.md#asset-bundles)). The publishing step has run against
Google on the Google Cloud stand ([a staging there](../demo/gcp.md)).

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
in `FAILED_PRECONDITION` (the contract tests, [gcp tests](gcp-tests.md#the-contract-tests)),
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
  run another staging's job. It is awaited to its end as any other, never
  cancelled, and only then the migration fails with Sandcastle's own message,
  which names the job and says why. Cloud Logging is not asked for its
  output, since the log view holds every job of the project;
- the execution is read every second on the clock until its
  `completionTime`, never until its first finished task (a job may have
  several). A read that fails is asked again: the staging's lease is not given
  up while a migration may still run. An execution Cloud Run no longer knows
  (`404`) is awaited no more, and the migration fails at once, saying it is
  gone. Cancelled as a whole (its `Completed` condition's
  `executionReason: CANCELLED`) it "was cancelled", whatever its tasks did;
  else its counts: a failed task's last attempt's `exitCode` (`tasks.list`)
  where Google reports one ("exited with code N"), else "failed with no
  exit code", cancelled tasks "was cancelled", or succeeded;
- its output is read from Cloud Logging, `entries:list` naming the
  instance's log view `<instance>-jobs` of the `_Default` bucket in
  `resourceNames` ([the identities](#the-identities)), filtered on
  `resource.type="cloud_run_job"`, the job's name and the execution's
  (`labels."run.googleapis.com/execution_name"`), every page followed (a
  page may be empty and name a next one); an entry is its `textPayload`, or
  its `jsonPayload` as a line of JSON. A succeeded execution is read once; a
  failed or cancelled one again every 5 s until two reads 30 s apart give
  the same entries, at most 2 minutes after its `completionTime` (not after
  its end was seen), on the clock, the last wait cut short to end there.

Sandcastle keeps that output as the step's full output (`logs/<name>/<seq>/<id>`,
the link of the result block and of the `migrate` event, as on the local
adapter); its last line names the execution's `logUri`, where lines that
arrived after the read are found (Google project access needed). A
failing migration ends the seq `failed` at `migrate` with its message, the
excerpt and that link, the same over MCP, REST and the CLI. The job is the
stack's: a destroy removes it with the IaC destroy, and no pass sweeps
Cloud Run jobs ([removal](removal.md)).

Two things the read after the start does not hold:

- A change undone before that read is not seen when it moved neither `uid` nor
  `generation`, such as labels changed and put back: the run counts as the
  migration, and its output is shown.
- The failure holds once the converge has recorded it. One killed before that
  (at the start, during the wait, right before its record) leaves what it saw
  unrecorded: the next start awaits the execution, checks the job and runs it
  anew, and the seq may reach `ready` by that checked run.

The acceptance tests `gcp_migrations` hold each refusal and failure.

## The Store's and the buckets' keys

Besides the core's records, the Store holds `processes/<32 hex>` (a
process's record) and `launches/<key>` (a launch's mark, then its execution;
[a root's](gcp-roots.md#the-launch-marks) apart). The state bucket holds
`<name>/default.tfstate` and `<name>/sandcastle.lock` (and, for the moment
`tofu` creates a state, `<name>/default.tflock`); the source bucket, `contexts/<attempt>.tgz` while
a build runs or its end is unknown (an execution that died, or lost its build's end, leaves it to the `find` that sees the build end).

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

How the adapter is tested, on doubles and against a real project:
[gcp tests](gcp-tests.md).

## The settings

On `gcp` the instance settings (PRD §12) hold `cloud: {adapter: gcp, gcp:
{…}}` with these keys (`GcpCloud`, no other), written by the module from
the names it creates (its outputs repeat them):

| Key | What |
|---|---|
| `project`, `region` | where the instance runs |
| `secrets` | the directory of the secret files, `/var/lib/sandcastle/secrets` in the image: each a link to the file Cloud Run mounts |
| `env_secrets` | the ids of the adopter's Secret Manager secrets the instance reaches ([gcp secrets](gcp-secrets.md)); none when absent |
| `build_secrets`, `build_token_secret` | the ids of the adopter's secrets a config's `build_secrets` may name, none when absent; the token secret `<prefix>-build-token` ([gcp secrets](gcp-secrets.md)) |
| `read_state` | the shared states a config's `read_state` may name, each `gs://<bucket>/<prefix>` (the `gcs` backend's `<prefix>/default.tfstate`), none when absent ([gcp secrets](gcp-secrets.md#shared-states-in-bootstrapgcp)) |
| `store_bucket` | the Store's bucket |
| `state_bucket` | the stagings' IaC states |
| `images_repository` | the Artifact Registry repository of the stagings' images, `<region>-docker.pkg.dev/<project>/<repository>` |
| `source_bucket` | the bucket the stagings' build contexts are staged in for Cloud Build |
| `instance` | the value of the label `sandcastle-instance` on what the instance makes: the module's `prefix` |
| `converge_job` | the Cloud Run job whose executions run `converge` |
| `roots_job` | the Cloud Run job of the long-lived roots' runs ([gcp roots](gcp-roots.md#the-job)) |
| `reconcile_job` | the Cloud Run job of `sandcastle reconcile`, which a pass due at once is launched in ([passes](gcp-passes.md#the-passes-launched-at-once)) |
| `service_account`, `deployer_account`, `builder_account`, `runtime_account`, `roots_account` | the identities of PRD §11.3, by email |

The rest of the settings is as on the local adapter: `public_url` (the
service's Cloud Run URL, `https://<service>-<project number>.<region>.run.app`,
known before the service exists), `github`, `clients`,
`allow_http_client_ids` and `control`. The config holds no cloud key.

## The secrets

`serve` reads the secret files of `sandcastle-local`'s secret area
(`signing-key`, `github-app-id`, `github-app-key`,
`github-app-client-secret`, `github-webhook-secret`, and `link-password` when
the instance has one) from `cloud.gcp.secrets`.
Each is a Secret Manager secret `<prefix>-<file>` that Cloud Run mounts as a
volume of its own at `/secrets/<file>`, its one item `<file>`, mode 0400 (the
secret area takes only files its owner alone may read); the image links
`/var/lib/sandcastle/secrets/<file>` to it. [The link
password](auth.md#the-link-password) is the module's one optional secret: its
sensitive variable `link_password` is null by default, and then there is no
secret, no grant and no mount, the image's link leads to no file, and `serve`
starts without a password. Set, its secret is made, granted and mounted as the
others, for the service identity alone. Setting it, changing it (a new version,
the old one destroyed) and taking it away (the secret deleted) are each an
apply: the mount names a version, so each makes a revision of the service that
reads it at its start, and the instance needs no other restart. The module's
state and its variables file hold it in clear, as they do the App's secrets. The
settings are the secret
`<prefix>-settings`, mounted at `/secrets/settings/settings.yaml`, the
`--settings` of `serve` and of the jobs.

## The identities

The identities of PRD §11.3 are service accounts the module makes,
`<prefix>-service`, `-deployer`, `-builder`, `-runtime` (`identities.tf`) and
`-roots` ([gcp roots](gcp-roots.md)), each grant on the narrowest resource:

| Identity | Runs | Can |
|---|---|---|
| service | `serve` and the reconcile job | run the converge job with overrides (`run.jobsExecutorWithOverrides` on the job) and read and list its executions (`run.viewer` on the job: the executor role has neither `run.executions.get` nor `.list`), and the same on the roots job; invoke the reconcile job (`run.invoker` on that job alone: the Scheduler's tick calls it with this identity's token); read every instance secret, the App key among them (it mints the executions' tokens); write the whole Store bucket; read the state bucket (`unlock` reads the lock records). Metadata only (`secretmanager.viewer`) of each adopter secret in `env_secrets` and `build_secrets`, each alone (one grant for a name in both lists). Read (`storage.objectViewer`) of each `read_state` state's object alone. Nothing on Artifact Registry or Cloud Build, at the project or on a repository: images are a staging's resources (decision 7), the deployer removes them |
| deployer | the converge job | read the whole Store bucket, write it but `trust/`, `config/`, `roots/` and `replies/` (`objectAdmin` under an IAM condition excluding the four prefixes); write the state bucket; stage and remove build contexts in the source bucket; read the settings secret and the adopter's `env_secrets` (each alone), never the App key's; look up the metadata of each adopter secret in `build_secrets` (`secretmanager.viewer`, each alone); read each `read_state` state's object alone (`storage.objectViewer`); add and destroy versions of the token secret (`secretmanager.secretVersionManager` on it alone); mint access tokens of the builder (`iam.serviceAccountTokenCreator` on the builder account alone, through `iamcredentials`); submit and list builds (`cloudbuild.builds.editor`); deploy Cloud Run services (`run.admin` under an IAM condition: never on the instance's own service and jobs, below) and read every Cloud Run resource (`run.viewer`); act as builder and runtime; push to the images repository, read it and remove from it (`artifactregistry.repoAdmin` on that repository alone: tags and versions, asset bundles among them) |
| builder | Cloud Build | push to the images repository (images, and asset bundles from the asset publishing step); read the build source bucket; write logs; read the values of the adopter's `build_secrets` (each alone) and of the token secret (`secretmanager.secretAccessor`) |
| runtime | the stagings' services | nothing yet |

The deployer also reads migration jobs' output from Cloud Logging, through one
view and nothing else: the module makes the log view `<prefix>-jobs` of the
project's `_Default` bucket (global; `bootstrap/gcp/logs.tf`), filtered to
`resource.type="cloud_run_job"`, its description the module's labels (log
views take none), and grants the deployer `roles/logging.viewAccessor` under
the IAM condition `resource.name == "projects/<project>/locations/global/buckets/_Default/views/<prefix>-jobs"`.
It holds no other `roles/logging.*` role; the adapter lists the entries with
`entries:list` naming that view in `resourceNames`.

The deployer is deliberately powerful (it runs only approved code): its limits
are the trust area, the roots, the App key and the instance's own Cloud Run resources.
Its `run.admin` holds under the condition that the resource does not carry the
instance's tag (`!resource.matchTagId(<key>, <value>)`): the module makes the
project's tag key `<prefix>-instance` with the value `own` and binds it to
`<prefix>-serve`, `-converge`, `-reconcile` and `-roots` in their region
(`bootstrap/gcp/tags.tf`, `local.own_run`). IAM conditions tell Cloud Run's
services and jobs apart by their tags, which both take; `resource.name` lists
no Cloud Run type. So it cannot update them, delete them, run them with
overrides (the reconcile job runs with the App key, PRD §11.3) or change their
IAM, nor take the binding off (that needs the tagged resource's permissions
and `tagUser` on the value), while its project-wide `run.viewer` keeps it
reading them and their executions, and the stagings' services, which carry no
tag, stay its own. Whoever applies the module makes the tag key and its
bindings: `roles/resourcemanager.tagAdmin` and `tagUser` on the project, which
an owner holds. The Store bucket has uniform bucket-level access, which IAM
conditions need; it names the paths `projects/_/buckets/<bucket>/objects/trust/` and so on.

## The bootstrap module

`bootstrap/gcp` (OpenTofu, `google` and `random` providers, their lock
kept) makes an instance in a project, in two steps of its variable `image`:

1. `image` null: the APIs it uses (enabled and left enabled on destroy,
   `logging.googleapis.com` and `iamcredentials.googleapis.com` among them),
   the identities and their grants, the log view `<prefix>-jobs`, the buckets,
   the Artifact Registry repositories (`<prefix>-images` for the stagings'
   images and asset bundles, `<prefix>-instance` for Sandcastle's own image),
   the secrets and the settings. The image is then
   copied by its digest into `<prefix>-instance` from
   `ghcr.io/umum-ai/sandcastle`, which Cloud Run cannot pull from: the
   `linux/amd64` image of a [release](release.md#what-a-release-is), or a
   stand's. Both are built by GitHub Actions from one recipe
   (`bootstrap/gcp/Dockerfile`: the static release binary, its dependencies a
   layer of their own, the pinned `tofu`, the skills, the secret links); a
   stand's is that image with the stand's repositories added
   (`.github/workflows/image.yml`, decision 20), tagged by its inputs
   (`scripts/image-tag.sh`: the product's code, the manifests and the lock
   file, the skills, the stand's repositories, the recipe and its workflow,
   not the tests and examples of the crates), the same for every stand.
2. `image` by digest (`…@sha256:…`, the variable refuses another form):
   `serve`'s Cloud Run service (from zero to one instance, CPU only during
   requests: it runs no reconciler of its own on `gcp`; public with the
   invoker check off rather than an `allUsers` binding, health `GET
   /v1/health`), the converge and [roots](gcp-roots.md#the-job) jobs (one task, no retries), the reconcile
   job (`sandcastle reconcile --settings …` as the service identity with
   `serve`'s secrets, one task retried once, 180 s) and the Cloud
   Scheduler job `<prefix>-tick` (enabling `cloudscheduler.googleapis.com`),
   which every 5 minutes POSTs the Run API's `…/jobs/<prefix>-reconcile:run`
   with an OAuth token of the service identity, retrying a refused run ([recovery](gcp-recovery.md#the-tick-and-its-retries)),
   its description the module's labels (Scheduler jobs take none), all of that digest.

Every bucket (the Store's, the state's, the build source) has soft delete
off from its creation, uniform access and public access prevented. The
module assembles the instance settings from the names it creates and the
service's URL, stores them as the secret `<prefix>-settings`, and repeats
each key of `cloud.gcp` (and `public_url`) as an output. Its variables are
the project, region, prefix, labels (every resource that takes labels; a
service account's description holds them), the image, the settings' GitHub
part and the control repository, the approvers (`serve`'s
`SANDCASTLE_APPROVERS`) and the App's secrets.

The variables `env_secrets` and `build_secrets` (secret ids of the adopter's
secrets that a config may name) and `read_state` (the shared states it may
read) grant what [gcp secrets](gcp-secrets.md#in-bootstrapgcp) says, `root_states` what [gcp roots](gcp-roots.md#the-variable-root_states) does.

The sizes are variables too, each with the default of milestone 48 (a CPU as
Cloud Run takes it, `1` or `1000m`, a memory `512Mi` or `1Gi`): `serve_cpu` /
`serve_memory` (1 / 512Mi), `reconcile_cpu` / `reconcile_memory` (1 / 512Mi),
`converge_cpu` / `converge_memory` (1 / 1Gi) and `roots_cpu` / `roots_memory`
(null: the converge job's); each is an output of the same name, beside `reconcile_job` (`<prefix>-reconcile`, the Cloud Run job of
`sandcastle reconcile`) and `scheduler_job` (`<prefix>-tick`, the Cloud
Scheduler job that runs it every 5 minutes). The stand overrides a size from
`SANDCASTLE_GCP_<SIZE>`, the roots job's always (1 / 512Mi), and prints what it deployed ([the
stand](../demo/gcp.md#what-it-prints)).

The stand's fake GitHub is no part of the module: `gcp-up.sh` deploys it beside
it, one instance with CPU always allocated. Cloud Run replaces an instance at
will (48's first walk saw it twice in ten minutes) and a replacement starts
empty, possibly while the old instance still serves. So the fake keeps what it
records (PRs, issues, pins, comments, commit statuses, each commit pushed,
merged or created with its tree, the branches moved, the [slow
apply](../demo/gcp-roots.md#the-slow-apply) and the ids seen, the tokens and their requests, the App's delivery log) in one record of a Store: a directory's
(`fake-github --state-dir`), here an object of a bucket of the stand,
`<prefix>-github-state-<number>` (`fake-github --state-bucket`, through Cloud
Storage's JSON API with the metadata server's token), which only the fake's own
account reads and writes and `gcp-down.sh` removes and counts with the other
buckets. Each change (a request answered, a delivery attempt logged) is a
transaction: the fake reads the record, makes the change, and writes it only
over the generation it read (`ifGenerationMatch`, as the Store's every write);
when another instance wrote it meanwhile, the change is made again on that
state, and only then answered and its deliveries sent: no acknowledged change is
lost, and each comment's, token's and delivery's id is given once. A read or
write Cloud Storage fails (it answers 429 to more than about one write a second
of one object) is tried again five times, after waits from half a second,
doubled each time; then the request is answered 503.
