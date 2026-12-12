# Choose a service image builder

Set `builder` in the **instance settings**. Changing it leaves the host,
the staging stack and its OpenTofu or Terraform provider unchanged.
The choice applies to staging service images. Asset exports still use
Buildx locally and Cloud Build on Google Cloud. Sandcastle's own images,
CI and releases have separate workflows.

| Image builder | Publication | What the stack receives |
|---|---|---|
| GitHub Actions (default) | A dedicated organization package on GHCR | `ghcr.io/acme/previews@sha256:…` |
| Google Cloud Build | A dedicated Artifact Registry repository | `europe-west1-docker.pkg.dev/builds-project/images/build@sha256:…` |
| Docker Buildx | The local Docker daemon | The local Docker image ID |

Cloud builds target `linux/amd64`. A Docker host pulls the exact published
reference before applying the stack. Configure Docker authentication for
the account running Sandcastle if the registry requires it. The stack's
runtime must also be able to pull the image. For example, grant a
cross-project Cloud Run service agent read access to the build repository.
[Cloud Run can pull public GHCR images directly](https://docs.cloud.google.com/run/docs/deploying#images).
This integration supports private GHCR packages on Docker hosts only.
For private services on Cloud Run, select Cloud Build.

## Set up GitHub Actions

Choose one key under `builder` to select the executor and configure it.
If you omit `builder`, Sandcastle selects GitHub Actions and reports
the missing `github_actions` settings. It never switches to a paid build.
For public services use a public workflow repository, standard hosted
runners and a public package. **Keep private source, inputs and images
private.** Use a separate private workflow repository and private package
for private builds. Never put a secret in a build argument.

1. Create a dedicated repository under your organization's control.
   Keep service authors out of its writers. Copy
   [the workflow](../../bootstrap/github/sandcastle-image.yml) into
   `.github/workflows/sandcastle-image.yml` on its default branch.
   Review it, protect the branch and create a protected tag on the reviewed
   commit. Prevent updates and deletion of the tag. Use a unique name
   that no branch can share. Record its full commit SHA.
2. Create a dedicated GHCR container package under the same organization
   by pushing a harmless seed image. Set its visibility explicitly.
   Leave the seed tag in place. Grant only the workflow repository write
   access under **Manage Actions access**. Set its repository variable
   `SANDCASTLE_PACKAGE` to the lowercase package name, such as `previews`.
3. Set the workflow repository variable `SANDCASTLE_SOURCES` to a JSON
   object mapping each service repository to the build secret sources
   it may read. For example, use `{"acme/hello":[],"acme/web":["npm-token"]}`.
   For a private workflow, set the repository secret `SANDCASTLE_SOURCE_READ`
   to a token with Contents read access on just those service repositories.
   Public builds fetch the archive anonymously.
4. If services need BuildKit secrets, store a JSON object mapping the
   permitted source names to values in the repository secret
   `SANDCASTLE_BUILD_SECRETS`. Also list the names in
   `builder.github_actions.build_secrets`. Any Dockerfile in a permitted
   repository can disclose its mounted values. Keep operator credentials
   out of this object. Actions does not mint `builder-access-token`.
5. Give Sandcastle two separate credentials. Use a fine-grained token
   limited to the workflow repository with Actions write and Contents
   read for [dispatch and run lookup](https://docs.github.com/en/rest/actions/workflows).
   Use a dedicated account with admin access to just the package and
   a classic token with `read:packages` and `delete:packages` for
   [version lookup and removal](https://docs.github.com/en/rest/packages/packages).
   Keep both separate from the GitHub App.

On a Docker host, save each token in a separate file owned by the
Sandcastle account with mode `0600`. Each file contains just the token
on one line. Leave out the `Bearer` prefix, variable names and quotes.
Sandcastle reads these files directly and does not use your GitHub CLI login.

| Setting | File contents | Used by Sandcastle to |
|---|---|---|
| `dispatch_token_file` | Fine-grained personal access token for the workflow repository | Check the workflow pin, start the build and read its status |
| `ghcr_token_file` | Classic personal access token for the GHCR package | Find the published digest and delete unused versions |

Put only the absolute paths in YAML. The runner receives neither token.
It publishes with its own workflow token. Replace the example pin with
your own.

```yaml
builder:
  github_actions:
    repository: acme/image-workflows
    tag: trusted-v1
    commit: "0123456789abcdef0123456789abcdef01234567"
    package: previews
    dispatch_token_file: /srv/sandcastle/secrets/dispatch.token
    ghcr_token_file: /srv/sandcastle/secrets/ghcr.token
    build_secrets: [npm-token]
```

Add `private: true` under `github_actions` for private builds.

With the Google Cloud bootstrap, create Secret Manager secrets
`<prefix>-actions-dispatch` for the fine-grained token and
`<prefix>-actions-packages` for the classic token before applying.
Enable their latest versions. The bootstrap mounts them only on the
converge job, which also runs removal, and writes both paths into
the settings. Set the following in your private variables file.

```hcl
github_actions = {
  repository = "acme/image-workflows"
  tag        = "trusted-v1"
  commit     = "0123456789abcdef0123456789abcdef01234567"
  package    = "previews"
}
```

## Select Google Cloud Build

With the bootstrap, set `gcp_cloud_build = {}`. The module
supplies its build account, source bucket and repository. No Actions
credentials are required for a fresh installation.

For an independent build project, configure the connection directly
in the instance settings. For example, on a Docker host keep
`cloud.adapter: local` and add the following block.

```yaml
builder:
  gcp_cloud_build:
    project: builds-project
    region: europe-west1
    source_bucket: acme-build-contexts
    images_repository: europe-west1-docker.pkg.dev/builds-project/images
    builder_account: build@builds-project.iam.gserviceaccount.com
```

Enable Cloud Build, Cloud Storage, Logging and Artifact Registry.
The caller needs permission to submit and inspect builds, act as the
build account, stage and delete source objects and inspect and remove
image tags and versions. The build account needs source object read,
repository write and log write. For build secrets, grant the caller
metadata access and the builder read access on just the listed secrets.
Use a dedicated Secret Manager secret for minted tokens and grant
token creation on just the build account if you enable that feature.
See [the example grants](../../bootstrap/gcp/identities.tf).

To use separate credentials, set `credentials_file` under `gcp_cloud_build`
to the absolute path of an owner-only authorized user ADC file. Otherwise
the client uses `GOOGLE_OAUTH_ACCESS_TOKEN`, an authorized user file
named by `GOOGLE_APPLICATION_CREDENTIALS`, or the metadata server.
Configure Docker's credential helper for the same registry hostname.
The builder needs no Cloud Run jobs or staging state bucket.

## Use local Buildx

On a host with Docker and standalone Buildx installed, use
`builder: {buildx: {}}`. This path needs neither Actions nor
Google credentials. Follow the [local example](install-local.md).

## Verify a change and recover

Create a staging and check the service's `builds` entry. Open `link`,
compare `reference` with the image in the deployment and verify the
service reports the expected commit. Local Buildx supplies only `digest`.
A change of executor or publication repository starts a new build.

Keep the old settings block as an item of `builder.previous` while any
old build, bundle or cleanup still needs it. For example, when moving
to Buildx, put the old `github_actions` mapping under the first list item.
Keep its credentials and protected tag available. The Google Cloud module
accepts earlier Actions configurations in `previous_actions`. When switching
to Cloud Build, move the old `github_actions` value into that list.

- A missing connection error names the settings to restore. Check the
  protected tag, workflow and package visibility and both token grants.
- For an unconfirmed dispatch, search Actions for `sandcastle-<attempt>`.
  Keep the run history. Restore read access and update the staging.
  Sandcastle retains an uncertain claim. Never redispatch or rerun it
  by hand. A failed run cannot supply an image even if it pushed a tag.
- If Docker cannot pull the digest, check registry login and platform on
  the host running the execution. Changing the registry prefix cannot
  move an image.
- If cleanup reports other GHCR tags, check their owners. Sandcastle
  retains the version because deleting it would remove all its tags.
  Keep the package dedicated to the instance.
