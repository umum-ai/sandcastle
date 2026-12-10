# Google Cloud: the adopter's secrets

How the `gcp` adapter ([gcp](gcp.md)) reaches the secrets a staging's IaC run
holds in its environment: the config's `env_secrets` (PRD §12), a map of an
environment variable to the name of a secret; and those a service's build
gets, the config's `build_secrets` ([below](#build-secrets)). They are no
instance secret (those are [the secrets](gcp.md#the-secrets) `serve`
mounts).

## Secret Manager as `Secrets`

The `Secrets` trait (`sandcastle-core`'s `providers/secrets.rs`) is
implemented by `SecretManager` (`secrets.rs`). The secrets are those of
Secret Manager in the instance's project, and the settings'
`cloud.gcp.env_secrets` lists the ids that `bootstrap/gcp` granted:

- `reach(name)` is judged without a value: the name is in that list, then
  `versions.get` of `latest` answers the state `ENABLED` (404: the secret does
  not exist or has no version; 403: denied). Google not answering is a
  problem too, never a reach taken for granted.
- `read(name)` is `versions/latest:access` with the process's own token.

`serve` and the reconcile job run as the service identity, which holds only
`roles/secretmanager.viewer` on each listed secret (metadata: `versions.get`),
so no pass and no approval reads a value ([trust](trust.md#config-approval)).
The converge job runs as the deployer, which holds
`roles/secretmanager.secretAccessor` on each: every execution reads each
secret of its bundle's mapping again ([bundles](bundles.md#the-env-secrets)) and
gives the value to the IaC process alone. `sandcastle import` reads them with
the operator's own credential, which needs `secretAccessor` on those secrets
([recovery](gcp-recovery.md#remnants)).

## In `bootstrap/gcp`

The variable `env_secrets` (list of secret ids, default `[]`; each 1-255 of
letters, digits, `_` and `-`) names the adopter's secrets in `var.project`
that a staging's `env_secrets` may name. The module makes no secret nor
version of them. It grants the deployer `secretAccessor` on each alone
(beside its grant on the settings secret) and the service identity `viewer` on
each alone; no other identity gets anything on them. The plan fails (a
`precondition` of the deployer's grant, `deployer_env_secrets`) for a name that
is one of the instance's own secrets (`local.own_secrets`): `<prefix>-<file>`
of every key of `local.own_files`, the settings, the App key and the link
password among them (the last also while the instance has none), and the token
secret `<prefix>-build-token`. The settings list them as
`cloud.gcp.env_secrets`, an output too.

## Build secrets

A config's `build_secrets` maps an id to a source: a secret of
`cloud.gcp.build_secrets`, or `builder-access-token`. The reach of a source
is judged as an env secret's, from metadata alone (`reach_build`:
`builder-access-token` always in reach, any other granted the builder and
its `latest` `ENABLED`), on every pass and at `approve-config`. Sandcastle
never reads a build secret's value on Google Cloud: the builder does, in
the build.

- **The pre-flight.** Before `builds.create` the execution (the deployer,
  `viewer` on each build secret) judges each source but
  `builder-access-token` again with `versions.get` of `latest`: one refused
  or missing fails the step `build`, naming it, no build submitted.
- **The fetch steps** (`crates/sandcastle-gcp/src/build/secrets.rs`). The
  build gets, before its `docker build` step, one step per distinct source,
  `id` `sandcastle-fetch-<source>`, image `gcr.io/cloud-builders/gcloud`,
  running as the build's identity (the builder): `gcloud secrets versions
  access <version> --secret=<secret> --project=<project>
  --out-file=/sandcastle-secrets/<source>`, into the volume
  `sandcastle-secrets` at `/sandcastle-secrets`, local to the build (Cloud
  Build discards it when the build ends). The `docker build` step gets the
  same volume and `--secret id=<id>,src=/sandcastle-secrets/<source>` per
  build secret (two ids of one source share its file). The image build and
  the asset build alike. The request holds names, versions and steps, never
  a value. A fetch step whose `steps[].status` is `FAILURE` fails `build`
  naming its source ("the build secret <source> could not be fetched"),
  the output as for any failed build (status detail, log link).
- **`builder-access-token`** (`build/token.rs`). Right before
  `builds.create`, the execution mints an access token of the builder with
  IAM Credentials' `generateAccessToken`: caller the deployer (the
  process's credentials, `iam.serviceAccountTokenCreator` on the builder
  alone), target the builder, the one scope
  `https://www.googleapis.com/auth/devstorage.read_only`, lifetime 3600 s
  (Cloud Build's default build timeout, 60 minutes: the body sets none;
  the most `generateAccessToken` gives without the organisation policy that
  extends it). It adds the token as a version of the token secret
  (`cloud.gcp.build_token_secret`, `secretVersionManager` on it alone) with
  `addVersion`, and the fetch step reads that version by its number, never
  `latest`. When the build ends (success or failure, as its poll reads it)
  the execution destroys that version, and so when Cloud Build refuses the create with a client error (no build exists). An error that leaves the build's end
  unknown (a create whose answer was lost, a poll that failed) keeps it, as
  the build may still be queued and need it: the `find` that later sees the
  build ended (an execution that takes the claim over, or a pass) destroys
  the version its fetch step names, else the next mint an hour on. Each mint first lists the
  secret's `ENABLED` versions (`filter=state:ENABLED`, every page before the
  first destroy) and destroys those created more than 3600 s ago by the
  clock: a version a dead execution left dies with the next build. A
  refused mint or version add fails `build` naming `builder-access-token`;
  no message holds a token. A build that hits the index mints nothing, nor
  does an approval (it runs no build).

The scope is Cloud Storage's read only. Google documents
`cloud-platform.read-only` as the same for Cloud Storage and as accepted by
Artifact Registry's REST reads, but not for a registry pull with the token
(`docker login -u oauth2accesstoken`); `devstorage.read_only` is the scope
Artifact Registry's pulls are documented with ("ensure the read-only access
scope is set for Cloud Storage") and reads the stand's private object. It
gives no Secret Manager access (every Secret Manager method needs
`cloud-platform`), no push (uploads need a scope with write access to
storage) and cannot call `generateAccessToken` (it needs `iam` or
`cloud-platform`). The references:
[Cloud Storage's scopes](https://cloud.google.com/storage/docs/oauth-scopes),
[Artifact Registry with Compute Engine](https://cloud.google.com/artifact-registry/docs/integrate-compute),
[Artifact Registry's access control](https://cloud.google.com/artifact-registry/docs/access-control),
[`versions.access`](https://cloud.google.com/secret-manager/docs/reference/rest/v1/projects.secrets.versions/access),
[`generateAccessToken`](https://cloud.google.com/iam/docs/reference/credentials/rest/v1/projects.serviceAccounts/generateAccessToken),
[Cloud Build's `timeout` and `queueTtl`](https://cloud.google.com/build/docs/build-config-file-schema).

A build reading another build's token version gets nothing new: it is the
builder's own token, read only, and that scope cannot read Secret Manager.
The documented limit: the token lives an hour from its mint, and a build
waits in the queue up to an hour (`queueTtl`) before its timeout starts;
a build that runs past its token's lifetime fails where it uses the token
(a package fetch), not at the fetch step, which reads the version alone.

## Shared states in `bootstrap/gcp`

The variable `read_state` (list of `gs://<bucket>/<prefix>`, default `[]`;
a bucket's name, then `/`-separated segments, none empty, `.` or `..`, with
no `"` nor `\`) names the shared states a config's `read_state` may name
(PRD §12). On each it grants `roles/storage.objectViewer` to the service
identity (`serve` and the reconcile job, which judge) and to the deployer
(the converge job, which runs), a bucket IAM binding under a condition on
the one object `projects/_/buckets/<bucket>/objects/<prefix>/default.tfstate`
(`read_state.tf`): no write, nothing on the bucket's other objects, no list.
The bucket needs uniform access (IAM conditions), and whoever applies the
module the right to set its IAM policy, in whatever project it is. The plan
fails (a `precondition` of the deployer's grant, `deployer_read_state`) for
a bucket that is the stagings' state bucket, the Store's or the build
source's: their names derive from the prefix and the project's number,
which no variable's validation sees. The settings list them as
`cloud.gcp.read_state`, an output too.
