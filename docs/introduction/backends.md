# Supported backends

Check this page before you plan an instance. It lists where Sandcastle
runs, what builds the service images and where a stack can deploy.
The operator chooses the host and the builder separately in the
[instance settings](../reference/configuration.md#the-instance-settings).

| Role | Supported |
|---|---|
| Source and sign-in | GitHub, through your own GitHub App |
| Instance host | One Linux host with Docker, or Google Cloud |
| Service image builder | GitHub Actions, Google Cloud Build or local Docker Buildx |
| Deployment target | Google Cloud or Docker on the host with the instance's own identity. Other providers with credentials you supply. |
| Infrastructure tool | OpenTofu or Terraform |
| CLI | Linux on x86-64 or Arm (64-bit) and macOS on Apple silicon |

## Instance hosts

| Host | `cloud.adapter` | What it uses | Guide |
|---|---|---|---|
| One Linux host with Docker | `local` | A data directory, the Docker daemon and an optional local registry for asset bundles | [Run Sandcastle on one Docker host](../how-to/install-local.md) |
| Google Cloud | `gcp` | Cloud Run, Cloud Storage, Artifact Registry, Secret Manager and Cloud Scheduler, created by the bootstrap module | [Install Sandcastle on Google Cloud](../how-to/install-gcp.md) |

Google Cloud is the first cloud host. Other providers are on the
[roadmap](../roadmap.md). To run the instance elsewhere today,
[add a cloud adapter](../how-to/cloud-adapter.md) in the source.

## Service image builders

The builder is independent of the host and of the stack's target.
Without a `builder` setting, Sandcastle selects GitHub Actions. A missing
connection never selects another builder.

| Builder | `builder` key | Publishes to | Works with |
|---|---|---|---|
| GitHub Actions (default) | `github_actions` | A dedicated GHCR package | Both hosts. A private package needs a Docker host. |
| Google Cloud Build | `gcp_cloud_build` | An Artifact Registry repository | Both hosts |
| Docker Buildx | `buildx` | The local Docker daemon | A Docker host |

GitHub Actions and Cloud Build produce `linux/amd64` images. For private
services on Cloud Run, select Cloud Build. Asset bundles are separate.
A local instance exports them with Buildx and an instance on Google
Cloud with Cloud Build. See [Choose a service image builder](../how-to/image-builders.md)
to set one up.

## Deployment targets

Your [stack](../how-to/stack.md) decides what a staging deploys. Sandcastle
runs it with the identity of the instance and the secrets the config lists.

| Target | Credentials of the stack | Example |
|---|---|---|
| Google Cloud, from an instance on Google Cloud | The instance's deployer service account. Grant it the rights your staging resources need. | [Cloud Run stack](../../demo/repos/demo/infra-gcp/main/stack/main.tf) |
| Docker, from a local instance | The account that runs the service, with its access to the Docker daemon | [Docker stack](../../demo/repos/demo/infra/main/stack/main.tf) |
| Another provider | The provider's credentials from [`env_secrets`](../reference/configuration.md#variables-secrets-and-shared-state) | None |

Only the first two targets come with an identity, an example and an
installation guide. Read the [security model](../concepts/security.md)
before you extend the deployer's rights or add a provider credential.
