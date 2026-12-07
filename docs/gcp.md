# Google Cloud

The `gcp` adapter (PRD §8, its GCP column) and `bootstrap/gcp`, the module
that makes an instance in a Google Cloud project. Roadmap 46 builds it in
three epics; this document says what is built so far. The stand that runs
one in a project is [demo/gcp.md](../demo/gcp.md).

## What is built, what is not

Built: the instance itself. `serve` and `reconcile` start from `gcp`
settings, on the Store in Cloud Storage, acting on GitHub as the App with
the secrets Cloud Run mounts; `/v1/health`, the sign-in, MCP, REST, the
config and its approval work as on the local adapter.

Not built yet, each refusing by name (`sandcastle-gcp`'s `Missing`: "the
`<provider>` of the gcp adapter is not built yet"): the `Executor` (Cloud
Run job executions), the `Builder` (Cloud Build), the `StateBackend`
(`gcs`), `Images` and the `Registry` (Artifact Registry), `Remnants`
(labelled Cloud Run services) and `Jobs`. A create on `gcp` is admitted and
its seq ends `failed` at `start`, its error naming the `Executor`; a
reconciler pass's sweep and reclamation fail naming theirs. `sandcastle
converge` on `gcp` settings refuses to start. The executions' GitHub token
(an installation token minted by `serve`, [roadmap](roadmap.md)), the
scheduler's tick, the example stack and the contract tests come next.

## The REST clients and the credentials

`crates/sandcastle-gcp` calls the APIs' REST (JSON) endpoints through the
workspace's `reqwest` (PRD §13), never the SDK crates. Every call carries an
OAuth access token (`credentials.rs`): `GOOGLE_OAUTH_ACCESS_TOKEN` when it is
set and not empty (the stand's host: `gcloud auth print-access-token`),
else the metadata server's token of the identity the process runs as
(`GCE_METADATA_HOST`, else `metadata.google.internal`), kept until a minute
before its `expires_in` ends, by the injected clock.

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
(`double.rs`, feature `double`): the metadata server's token and Cloud
Storage's objects, scripted from the APIs' documentation, handing out
nonsequential generations and lists in pages. No test talks to Google.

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
| service | `serve` | run the converge job with overrides and read its executions (`run.jobsExecutorWithOverrides` on the job); read every instance secret, the App key among them; write the whole Store bucket |
| deployer | the converge job | read the whole Store bucket, write it but `trust/` and `config/` (`objectAdmin` under an IAM condition excluding both prefixes); write the state bucket; read the settings secret alone, never the App key's; submit builds and deploy Cloud Run services (`cloudbuild.builds.editor`, `run.admin`); act as builder and runtime; push to the images repository |
| builder | Cloud Build | push to the images and instance repositories; read the build source bucket; write logs |
| runtime | the stagings' services | nothing yet |

The deployer is deliberately powerful (it runs only approved code): its
limits are the trust area and the App key. The Store bucket has uniform
bucket-level access, which IAM conditions need; the condition names the
object paths `projects/_/buckets/<bucket>/objects/trust/` and `…/config/`.

## The bootstrap module

`bootstrap/gcp` (OpenTofu, `google` and `random` providers, their lock
kept) makes an instance in a project, in two steps of its variable `image`:

1. `image` null: the APIs it uses (enabled and left enabled on destroy), the
   identities and their grants, the buckets, the Artifact Registry
   repositories (`<prefix>-images` for the stagings, `<prefix>-instance` for
   Sandcastle's own image), the secrets and the settings. The image is then
   built on Cloud Build from the repository root
   (`bootstrap/gcp/cloudbuild.yaml`, `Dockerfile`: the release binary for
   `linux/amd64` on `E2_HIGHCPU_32`, the pinned `tofu`, the secret links),
   its source staged in the module's build source bucket
   (`--gcs-source-staging-dir`), never a shared default bucket, as the
   builder identity.
2. `image` by digest (`…@sha256:…`, the variable refuses another form):
   `serve`'s Cloud Run service (exactly one instance, CPU always allocated so
   its in-process reconciler passes run, public with the invoker check off
   rather than an `allUsers` binding, health `GET /v1/health`) and the
   converge job (one task, no retries), both of that digest.

Every bucket (the Store's, the state's, the build source) has soft delete
off from its creation, uniform access and public access prevented. The
module assembles the instance settings from the names it creates and the
service's URL, stores them as the secret `<prefix>-settings`, and repeats
each key of `cloud.gcp` (and `public_url`) as an output. Its variables are
the project, region, prefix, labels (every resource that takes labels; a
service account's description holds them), the image, the settings' GitHub
part and the control repository, the approvers (`serve`'s
`SANDCASTLE_APPROVERS`) and the App's secrets.
