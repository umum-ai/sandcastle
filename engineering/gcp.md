# Google Cloud adapter

Start at [`gcp.rs`](../crates/sandcastle/src/gcp.rs) to see how the binary
assembles the providers. The [bootstrap](../bootstrap/gcp/main.tf) writes
their settings and the IAM policies that constrain each process. Use the
handbook for [installation](../docs/how-to/install-gcp.md) and the
[account permissions](../docs/concepts/security.md#what-the-host-can-do).
For a lost response, cancelled execution or leftover resource, see
[recovery](gcp-recovery.md).

## Access boundaries

Review changes to object keys, job overrides and IAM conditions together.
A key rename can give the code under review permission to approve itself.

- **Store.** The service identity can write all records. The
  [deployer](../bootstrap/gcp/identities.tf) can read everything but
  cannot write under `trust/`, `config/`, `replies/` or `roots/`. The
  [roots identity](../bootstrap/gcp/roots.tf) reads everything and writes
  only under `roots/run/`. Keep saved plans, outputs and execution leases
  there. Keep approvals, admissions, holds and launch marks outside it.
- **Cloud Run.** The deployer's admin grant excludes resources carrying
  the [instance tag](../bootstrap/gcp/tags.tf). Bind it to the service
  and every instance job. Executions inherit it. Project-wide viewer
  access still exposes execution overrides, including GitHub read tokens.
  Only the service identity can launch converge and roots with overrides.
  The service and roots identities can invoke reconcile only as configured.
  Allowing overrides there would expose the App key.
- **State.** [Shared reads](../bootstrap/gcp/read_state.tf) grant the
  service and deployer access to individual `default.tfstate` objects.
  The [client](../crates/sandcastle-gcp/src/read_state.rs) refuses to read
  as an instance identity if the bucket permission check fails or reports
  write access. Operator imports use their own credentials and skip that
  check. Roots can list their state buckets and modify objects only under
  each listed prefix including its trailing slash. Bootstrap rejects shared
  objects inside root prefixes and rejects instance buckets for either use.
- **Secrets.** The [image](../bootstrap/gcp/Dockerfile) links each
  credential under `/var/lib/sandcastle/secrets` to a separate Cloud Run
  mount at `/secrets/<file>/<file>`. When password protection is off,
  the password link points to a missing file. Converge and roots mount
  only the settings. Keep the
  [secret names](../bootstrap/gcp/secrets.tf) and image links in sync.
  Bootstrap excludes instance secrets from both adopter lists.
  The service checks `latest` version metadata for an enabled secret at
  approval and reconciliation. A failed check cannot authorize access.
  Converge reads the values mapped by `env_secrets` afresh for IaC.
  Build secret values follow a [different path](#builds-and-artifacts).

## Credentials and conditional writes

The [REST clients](../crates/sandcastle-gcp/src/credentials.rs) prefer a
nonempty `GOOGLE_OAUTH_ACCESS_TOKEN`, then an `authorized_user` file named
by `GOOGLE_APPLICATION_CREDENTIALS`, then the metadata server. A different
file type fails. Clients refresh fetched tokens on demand in the last
minute before expiry.

The [Store](../crates/sandcastle-gcp/src/storage.rs) maps each key to one
Cloud Storage object. Use the opaque `x-goog-generation` from a read for
`ifGenerationMatch` on replacement or deletion. Zero creates only if absent.
The synchronous API uses `block_in_place` and needs multithreaded Tokio.
A minute without progress, including token acquisition, fails the request.
A large upload can take longer while bytes keep moving.

The [launcher](../crates/sandcastle-gcp/src/executor.rs) mints read-only
GitHub installation tokens before marking a launch. A staging's configured
repositories must share one installation. A root run reads its PR's
repository. Drift gets one token per repository at launch, so a late read
can outlive its token. Destroy, pending bundle replay and removal need none.

If minting fails, the staging fails at `start`. A 401 or 403 on a later GitHub read
[ends the execution like a crash](../crates/sandcastle/tests/it/gcp_token.rs).
The next start gets a new token. If a newer sequence needs repositories
outside the token's scope, the execution releases its lease before counting
a start for that sequence.

## Builds and artifacts

The [deployer](../crates/sandcastle-gcp/src/build.rs) stages the context at
`contexts/<attempt>.tgz` and pins its generation in the Cloud Build request.
The builder publishes for `linux/amd64`. The result links to Cloud Build's
`logUrl`. Reuse depends on the [build index](staging.md).

For [GitHub Actions images](../docs/how-to/github-actions.md), the
[adapter](../crates/sandcastle-gcp/src/build/actions.rs) prefixes the
attempt with `gha-` before claiming it. The workflow reads a pinned
`contexts/<attempt>.json` with build options, secret names and the archive
generation. The deployer sends only the attempt and JSON generation to
the dedicated workflow repository. It polls the returned run ID. After
an interrupted dispatch it looks up the workflow by its unique run name.
The workflow runs as the builder through Workload Identity Federation.
Keep the dispatch token out of both secret lists and the GitHub App.

GitHub Actions is the default for service images. The stand explicitly
selects Cloud Build because its fake GitHub serves no workflows.

**Secret delivery.** The deployer rechecks metadata before submitting.
Each [fetch step](../crates/sandcastle-gcp/src/build/secrets.rs) runs as
the builder and writes one distinct source to a build-local volume.
BuildKit mounts the file by secret ID. The request contains names and
versions. A failed step identifies the source without printing its value.

For [`builder-access-token`](../crates/sandcastle-gcp/src/build/token.rs),
the deployer mints a builder token scoped to `devstorage.read_only` and
adds a version of the token secret. Fetch that exact version. Concurrent
builds would race on `latest`. The token expires one hour after minting,
so it can expire in the queue. Each mint first lists all pages of enabled
versions, then destroys those older than an hour. Deleting while paging
would change the filtered list.

**Lost build responses.** Send `builds.create` once. A 4xx except 408
means refusal. On refusal or a known end, attempt to delete the context
and destroy the token version. An uncertain create or failed poll leaves
the claim and inputs intact because a queued build may still need them.
On takeover, search by `tags="<attempt>"`, following even empty pages.
Repeat an empty search after one poll interval to allow for visibility
lag. Wait for a running build and recover a successful build's digest
and log link. A lookup that sees completion also attempts cleanup.

| Output | How to recover the digest | How to remove it |
|---|---|---|
| [Image](../crates/sandcastle-gcp/src/images.rs) | Read `results.images` for Cloud Build or resolve `build:<attempt>` after a successful workflow. | Remove Sandcastle's tags. Delete the version without force and poll the operation. An absent version or one retained by another tag completes removal. Other errors leave work outstanding. |
| [Assets](../crates/sandcastle-gcp/src/assets.rs) | The build publishes an OCI artifact. Resolve `assets-<incarnation>:<attempt>` and verify manifest and layer digests on pull. | Only this incarnation owns the package. Force deletion of the version with its tags. |

The service has no registry grant. It [schedules removal](cleanup.md) as
a `remove` execution of the converge job under the deployer identity.
If the remover dies, the next pass can launch a replacement to finish outstanding
removals. Artifact Registry handles storage reclamation, so the adapter
reports no eligible blobs. The [contract results](contracts.md) explain
why accepting a deletion request alone cannot establish success.
