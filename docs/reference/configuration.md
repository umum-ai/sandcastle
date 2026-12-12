# Configuration reference

Sandcastle reads two YAML files. Choose the file according to what you want to change.

| To change | Edit | When it takes effect |
|---|---|---|
| Staging access, services, builds, stack, limits or long-lived roots | [The config](#the-config) in the control repository | After a human approves the new config |
| Instance address, GitHub App, control repository, OAuth clients or cloud resources | [The instance settings](#the-instance-settings) on the host, or the Google Cloud bootstrap inputs | When the processes start with the new settings |

The operator sets approvers separately in the [service environment](#environment-variables).
Members of `allow` can manage stagings, inspect configs and roots, start
drift plans and read drift output. See the [permissions table](../concepts/security.md)
for actions that require an approver.

In a key, `<name>` stands for a map key you choose and `[]` means each item
in a list. A required child key is mandatory when you supply its parent.
A default of *none* means the key can be absent and has no fallback value in
the file. Check spelling carefully. The parser rejects unknown fields in
`roots` entries, `builder` and `cloud.gcp`, but ignores them elsewhere.

## The config

Start with the [Google Cloud example](sandcastle.yaml). Sandcastle reads
the file at `control.path` on the default branch of `control.repo`.
Each config ID is the first 16 hexadecimal digits of the file's SHA-256
hash. The previous config stays in effect until a human approves the
pending version. Run [`sandcastle config`](commands.md) to see the IDs,
commits and any problems Sandcastle found in the pending file.

### Access and infrastructure

| Key | Default | Example | Meaning |
|---|---|---|---|
| `version` | required | `1` | File format version. |
| `allow` | required | `[alice, acme-agent]` | GitHub logins that may create, update, read and destroy stagings. Sandcastle checks access on each call. |
| `repos` | `[]` | `[acme/infra, acme/api, acme/web]` | Repositories Sandcastle may fetch. Include the stack, all services, remote modules and long-lived roots. |
| `iac` | none | `{binary: tofu, version: 1.13.11}` | Infrastructure tool to download, verify and reuse. Omit this block to use the instance's bundled or locally installed `tofu`. |
| `iac.binary` | required | `terraform` | Either `tofu` or `terraform`. |
| `iac.version` | required | `1.14.0` | Full release version without a leading `v`. A prerelease such as `1.10.0-rc1` is valid. |
| `stack` | required | `{repo: acme/infra, path: stacks/staging}` | The [root module](../how-to/stack.md) that deploys one staging. |
| `stack.repo` | required | `acme/infra` | GitHub repository in `owner/name` form. |
| `stack.path` | required | `stacks/staging` | Directory relative to the repository root. |

Although `repos` defaults to an empty list, every valid config must at
least list the stack repository. Install the GitHub App on all the listed
repositories and the control repository. On Google Cloud, one App
installation must cover every repository in `repos`.

### Variables, secrets and shared state

| Key | Default | Example | Meaning |
|---|---|---|---|
| `env` | `{}` | `{TF_VAR_region: europe-west1}` | Plain environment values for the stack. Use `TF_VAR_<variable>` for inputs. Everyone in `allow` may see them. |
| `env_secrets` | `{}` | `{TF_VAR_db_password: db-password}` | Map a stack variable or provider credential to a secret name. Sandcastle looks up the value for each run. |
| `build_secrets` | `{}` | `{npm: npm-token, pkg: builder-access-token}` | Map a BuildKit secret ID to a secret name or the Google Cloud builder token source. |
| `read_state` | `[]` | `[gs://acme-state/network]` | Ordered list of shared states. Each source must appear in the adapter settings. The stack receives local files containing only outputs. |

Keep secret values out of the config. Secret names and build secret IDs
accept 1–255 ASCII letters, digits, underscores or hyphens. Define each
environment variable in only one of `env` and `env_secrets`.

An `env_secrets` key may be `TF_VAR_<name>`, where the name starts with
an ASCII letter or underscore and continues with ASCII letters, digits,
underscores or hyphens. Sandcastle also accepts these provider credentials
as keys.

- `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_SESSION_TOKEN`
- `ARM_CLIENT_ID`, `ARM_CLIENT_SECRET`, `ARM_SUBSCRIPTION_ID`, `ARM_TENANT_ID`
- `CLOUDFLARE_API_TOKEN`, `DATADOG_API_KEY`, `DATADOG_APP_KEY`
- `DIGITALOCEAN_TOKEN`, `GITHUB_TOKEN`, `HCLOUD_TOKEN`, `VAULT_TOKEN`

With Cloud Build, `builder-access-token` supplies a short-lived token
for the builder account. With Buildx it names an entry in the secrets
file. GitHub Actions rejects this source. Grant only the secrets each service needs. Its Dockerfile can read
them during the build.

For `read_state`, use an absolute file path locally or
`gs://<bucket>/<prefix>` on Google Cloud. The latter selects
`<prefix>/default.tfstate`. Omit the trailing slash and avoid empty,
`.` and `..` segments. Each source may appear once. Sandcastle checks
access to the configured sources and secrets before approval.

### Services and builds

A service name is the key you use in a `service=ref` override and in
the stack's `refs` map. The build output determines whether its other
entry appears in `images` or `assets`.

| Key | Default | Example | Meaning |
|---|---|---|---|
| `services` | required | `{api: {repo: acme/api, build: {}}}` | Map of service names to definitions. |
| `services.<name>.repo` | required | `acme/web` | Repository to build. The repository root is the build context. |
| `services.<name>.module` | none | `deploy/terraform` | Directory in the service repository that the stack calls as `../svc/<name>`. |
| `services.<name>.build` | required | `{dockerfile: Dockerfile}` | Build options. Use `{}` for all defaults. |
| `services.<name>.build.dockerfile` | `Dockerfile` | `docker/web.Dockerfile` | Dockerfile path relative to the repository root. |
| `services.<name>.build.target` | none | `assets` | Stage to build. Required for `output: assets`. |
| `services.<name>.build.args` | `{}` | `{PUBLIC_URL: "https://{name}.staging.acme.dev"}` | Build arguments. Sandcastle substitutes the staging name for each `{name}` in a value. |
| `services.<name>.build.output` | `image` | `assets` | Either a container `image` or the files from the target stage as an `assets` bundle. |
| `services.<name>.build.secrets` | `[]` | `[npm]` | IDs from `build_secrets` to mount in the build, for example with `RUN --mount=type=secret,id=npm`. |

The build key covers the context tree, Dockerfile, target, expanded
arguments, output kind, builder identity, repository and builder version. It excludes the commit SHA
and build secret IDs, sources and values. Rotating a secret or moving a
base image tag alone can leave an earlier build in use. Pin base images
by digest when you need a change to trigger a rebuild.

### Staging limits

Durations take whole numbers with `ms`, `s`, `m` or `h` units, including
combinations such as `1m30s`. All limits must be positive.

| Key | Default | Example | Meaning |
|---|---|---|---|
| `limits` | `{}` | `{stagings: 6, ttl: 72h}` | Limits for this instance. |
| `limits.ttl` | `72h` | `24h` | Lifetime from the latest accepted create or update. |
| `limits.expiry_interval` | `5m` | `1m` | How often the local service checks expiry. Google Cloud schedules a pass every five minutes. |
| `limits.stagings` | `6` | `10` | Maximum simultaneous stagings. A failed staging still occupies a slot until destroyed. |
| `limits.hard_timeout` | `1h` | `1h` | Maximum duration of one staging execution, up to and including `168h`. |
| `limits.soft_timeout` | `50m` | `30m` | Elapsed time at which Sandcastle asks the infrastructure tool to stop. Defaults to `hard_timeout` minus ten minutes. |

Sandcastle measures both timeouts from the start of the staging execution,
locally or on Cloud Run. Builds and other steps share that time. Switching to
a newer sequence in the same execution does not reset either timer.
The limits apply to creates, updates and destroys. They leave the staging
lifetime (`ttl`) and long-lived root runs unchanged.

Set `soft_timeout` below `hard_timeout`. If `hard_timeout` is `10m` or
less, you must supply `soft_timeout`. For example, these settings request
a stop after 30 minutes and allow another 30 minutes before the execution
ends. Add the keys to the existing `limits` block in `sandcastle.yaml`.

```yaml
limits:
  soft_timeout: 30m
  hard_timeout: 1h
```

To give a slow deployment more time, raise both values or set only
`hard_timeout: 2h` to request a stop after 1 hour and 50 minutes.
After [config approval](commands.md#configuration-and-approvals), the
change affects new launches. An execution already launched keeps its
original limits. See [what happens at each timeout](../how-to/operations.md#know-when-to-wait).

### Long-lived roots

These directories hold [infrastructure that persists across stagings](../how-to/roots.md).
A pull request selects a root when it changes files in the directory or
matches an additional pattern. An incomplete list of changed paths selects
all roots in that repository.

| Key | Default | Example | Meaning |
|---|---|---|---|
| `roots` | `[]` | `[{name: network, repo: acme/infra, path: roots/network}, {name: app, repo: acme/infra, path: roots/app}]` | Roots that Sandcastle plans and applies from pull requests. |
| `roots[].name` | required | `app` | Unique name made of ASCII letters, digits, hyphens and underscores. |
| `roots[].repo` | required | `acme/infra` | Repository in `repos`. |
| `roots[].path` | required | `roots/app` | Directory relative to the repository root. |
| `roots[].include` | `[]` | `['modules/shared/**']` | Additional globs relative to the repository root. |
| `roots[].depends_on` | `[]` | `[network]` | Names of roots that must precede this one when both are selected. |

Use paths without empty, `.` or `..` segments. In patterns, `*` and `?`
match within one segment and `**` matches zero or more segments.
Dependencies must name existing roots and form no cycles. Sandcastle
uses configuration order to break ties between eligible roots.

## The instance settings

For a [local installation](../how-to/install-local.md), pass this file to
`sandcastle serve --settings <file>`. Replace the sample GitHub details
with the values from `sandcastle create-app`. For a
[Google Cloud installation](../how-to/install-gcp.md), change the inputs
to `bootstrap/gcp` and apply again. The module generates the settings.

```yaml
version: 1
builder: {buildx: {}}
cloud:
  adapter: local
  local:
    instance: acme
    data: /srv/sandcastle/data
    registry: 127.0.0.1:5000
    registry_container: sandcastle-registry
public_url: https://sandcastle.acme.dev
github:
  url: https://api.github.com
  web: https://github.com
  client_id: Iv23liExample
  bot: acme-sandcastle[bot]
control: {repo: acme/infra, path: sandcastle.yaml}
```

### Common settings

| Key | Default | Example | Meaning |
|---|---|---|---|
| `version` | required | `1` | Settings format version. |
| `public_url` | required | `https://sandcastle.acme.dev` | Base URL for links and for the issuer and audience of access tokens. |
| `github` | required | `{url: https://api.github.com}` | GitHub connection and App identity. |
| `github.url` | required | `https://api.github.com` | GitHub REST API base URL. |
| `github.web` | none | `https://github.com` | Web base URL for browser login. Falls back to `github.url`. |
| `github.client_id` | none | `Iv23liExample` | App client ID. Required for browser login. |
| `github.bot` | none | `acme-sandcastle[bot]` | Login of the App's bot account. Both `serve` and `reconcile` require it at startup. |
| `control` | required | `{repo: acme/infra, path: sandcastle.yaml}` | Location of the config. |
| `control.repo` | required | `acme/infra` | Control repository. |
| `control.path` | required | `sandcastle.yaml` | File path on its default branch. |
| `clients` | `[]` | `[{id: portal, name: Acme portal, redirect_uris: ["https://portal.acme.dev/callback"]}]` | Preregistered OAuth clients. Omit the CLI and clients that publish a metadata document. |
| `clients[].id` | required | `portal` | Client ID. |
| `clients[].name` | required | `Acme portal` | Display name on the consent page. |
| `clients[].redirect_uris` | required | `["https://portal.acme.dev/callback"]` | Permitted redirect addresses. Each must match exactly. |
| `allow_http_client_ids` | `false` | `true` | Allow client metadata URLs over plain HTTP. Use only for trials. |
| `iac_releases` | `https://github.com/opentofu/opentofu/releases/download` | `https://mirror.acme.dev/opentofu` | OpenTofu release source. Sandcastle appends `/v<version>/<file>`. |
| `terraform_releases` | `https://releases.hashicorp.com/terraform` | `https://mirror.acme.dev/terraform` | Terraform release source. Sandcastle appends `/<version>/<file>`. |
| `cloud` | required | `{adapter: local}` | Adapter selection and the corresponding settings block. |
| `cloud.adapter` | required | `local` | Either `local` or `gcp`. |

### Service image builders

[Set up the selected builder](../how-to/image-builders.md) independently
of `cloud.adapter`. These settings affect only service images. The operator
supplies credentials outside YAML. Choose exactly one of `github_actions`,
`gcp_cloud_build` and `buildx`. Omitting the builder selects GitHub Actions,
which requires a configured workflow and access. Each entry in `previous`
uses the same single-key form. Do not nest `previous` lists.

| Key | Default | Example | Meaning |
|---|---|---|---|
| `builder` | `{}` | `{buildx: {}}` | Instance image builder settings. |
| `builder.buildx` | none | `{}` | Select Buildx on the local Docker daemon. |
| `builder.previous` | `[]` | `[{buildx: {}}]` | Connections retained for recovery and removal. |
| `builder.github_actions` | none | `{}` | Required for GitHub Actions. |
| `builder.github_actions.repository` | required | `acme/image-workflows` | Trusted workflow repository under an organization. |
| `builder.github_actions.tag` | required | `trusted-v1` | Protected workflow tag without slashes. |
| `builder.github_actions.commit` | required | `"0123456789abcdef0123456789abcdef01234567"` | Full SHA of the reviewed workflow commit. |
| `builder.github_actions.package` | required | `previews` | Dedicated lowercase GHCR package under the workflow owner. |
| `builder.github_actions.dispatch_token_file` | required | `/srv/sandcastle/secrets/dispatch.token` | Absolute path to a file with the fine-grained token for workflow dispatch and status. |
| `builder.github_actions.ghcr_token_file` | required | `/srv/sandcastle/secrets/ghcr.token` | Absolute path to a file with the classic token for GHCR version lookup and removal. |
| `builder.github_actions.private` | `false` | `true` | Require a private workflow and package. Needs a Docker consumer. |
| `builder.github_actions.build_secrets` | `[]` | `[npm-token]` | Permitted source names in the workflow's build secret map. |
| `builder.gcp_cloud_build` | none | `{}` | Required for Google Cloud Build. |
| `builder.gcp_cloud_build.credentials_file` | none | `/srv/sandcastle/build-adc.json` | Absolute path to a private authorized user ADC file for this connection only. |
| `builder.gcp_cloud_build.project` | required | `builds-project` | Build project ID. |
| `builder.gcp_cloud_build.region` | required | `europe-west1` | Build region. |
| `builder.gcp_cloud_build.builder_account` | required | `build@builds-project.iam.gserviceaccount.com` | Dedicated builder service account. |
| `builder.gcp_cloud_build.source_bucket` | required | `acme-build-contexts` | Bucket for build archives. |
| `builder.gcp_cloud_build.images_repository` | required | `europe-west1-docker.pkg.dev/builds-project/images` | Artifact Registry repository in that region and project. |
| `builder.gcp_cloud_build.build_secrets` | `[]` | `[npm-token]` | Secret Manager IDs granted to the builder. |
| `builder.gcp_cloud_build.build_token_secret` | none | `acme-build-token` | Dedicated secret for short-lived builder tokens. |

### The local adapter

| Key | Default | Example | Meaning |
|---|---|---|---|
| `cloud.local` | none | `{instance: acme, data: /srv/sandcastle/data}` | Required with `adapter: local`. |
| `cloud.local.instance` | required | `acme` | Instance name for the `sandcastle-instance` label on containers and images. |
| `cloud.local.data` | required | `/srv/sandcastle/data` | Directory for records, state and secrets. Restrict access to the service account. |
| `cloud.local.registry` | none | `127.0.0.1:5000` | Local registry for asset bundles. Required for `output: assets`. Keep it on loopback because it uses plain HTTP without authentication. |
| `cloud.local.registry_container` | none | `sandcastle-registry` | Container Sandcastle can briefly stop to reclaim storage for deleted bundles. Without it, the bytes remain on disk. |
| `cloud.local.env_file` | none | `secrets.env` | File of `NAME=value` lines for both secret maps. Relative paths start in the settings file's directory. |
| `cloud.local.read_state` | `[]` | `[/srv/states/network.tfstate]` | Allowed absolute paths to shared states. The service account must be able to read each file and unable to write it. |

### Google Cloud

The bootstrap exposes each of these values as an output with the same
name as the final part of the key. For example, use
`tofu -chdir=bootstrap/gcp output -raw runtime_account` to find the identity
for your staging services.

| Key | Default | Example | Meaning |
|---|---|---|---|
| `cloud.gcp` | none | `{project: acme-staging, region: europe-west1}` | Required with `adapter: gcp`. |
| `cloud.gcp.project` | required | `acme-staging` | Project ID. |
| `cloud.gcp.region` | required | `europe-west1` | Region for Cloud Run, storage and repositories. |
| `cloud.gcp.instance` | required | `sandcastle` | Bootstrap input `prefix`. Sets the `sandcastle-instance` label. |
| `cloud.gcp.secrets` | required | `/var/lib/sandcastle/secrets` | Directory in the image for the instance's secret files. |
| `cloud.gcp.store_bucket` | required | `sandcastle-store-123456789012` | Bucket for instance records. |
| `cloud.gcp.state_bucket` | required | `sandcastle-state-123456789012` | Bucket for staging state. |
| `cloud.gcp.source_bucket` | none | `sandcastle-source-123456789012` | Cloud Build source bucket for asset exports and earlier builds. |
| `cloud.gcp.images_repository` | required | `europe-west1-docker.pkg.dev/acme-staging/sandcastle-images` | Artifact Registry repository for images and asset bundles. |
| `cloud.gcp.converge_job` | required | `sandcastle-converge` | Cloud Run job that deploys and destroys stagings. |
| `cloud.gcp.roots_job` | required | `sandcastle-roots` | Job for long-lived root plans and applies. |
| `cloud.gcp.reconcile_job` | required | `sandcastle-reconcile` | Job for reconciliation passes. |
| `cloud.gcp.service_account` | required | `sandcastle-service@acme-staging.iam.gserviceaccount.com` | Identity for serving requests and running reconciliation. |
| `cloud.gcp.deployer_account` | required | `sandcastle-deployer@acme-staging.iam.gserviceaccount.com` | Identity for applying and destroying stacks. |
| `cloud.gcp.builder_account` | none | `sandcastle-builder@acme-staging.iam.gserviceaccount.com` | Identity for asset exports and earlier builds. |
| `cloud.gcp.runtime_account` | required | `sandcastle-runtime@acme-staging.iam.gserviceaccount.com` | Identity for staging services and jobs. |
| `cloud.gcp.roots_account` | required | `sandcastle-roots@acme-staging.iam.gserviceaccount.com` | Identity for long-lived root runs. |
| `cloud.gcp.env_secrets` | `[]` | `[db-password]` | Secret Manager IDs allowed in `env_secrets`. |
| `cloud.gcp.build_secrets` | `[]` | `[npm-token]` | Secret Manager IDs allowed in `build_secrets`. |
| `cloud.gcp.build_token_secret` | none | `sandcastle-build-token` | Bootstrap-created secret for the per-build `builder-access-token`. |
| `cloud.gcp.read_state` | `[]` | `[gs://acme-state/network]` | Shared states the stack can read. |

Other [bootstrap inputs](../../bootstrap/gcp/variables.tf) include labels,
the image digest, approvers, App credentials, CPU and memory settings,
and `root_states` for the writable backends of long-lived roots.

By default, anyone with a full-output link can open it. Set `link_password`
in the bootstrap to require a password. Apply again to change it or set
it to `null` to remove it. Protect the variables file and state because
both contain the password in clear text. Locally, the equivalent is the
`link-password` file in the data directory. See the
[security model](../concepts/security.md) for the risks of sharing links.

## Environment variables

### Service

The bootstrap and image set these on Google Cloud. For a local service,
set them before starting `serve`.

| Variable | Default | Example | Meaning |
|---|---|---|---|
| `SANDCASTLE_APPROVERS` | none | `alice bob` | GitHub logins separated by whitespace or commas. Without any, nobody can approve. Corresponds to the bootstrap input `approvers`. |
| `SANDCASTLE_SKILLS_DIR` | none | `/srv/sandcastle/skills` | Parent directory of the skills MCP serves. Set this to the unpacked `skills` directory when using a release binary. |

The server loads skills once at startup. With no explicit directory it
tries the source tree's build-time path. A missing or unreadable directory
leaves the service running with an empty skill list.

### Command line

| Variable | Default | Example | Meaning |
|---|---|---|---|
| `SANDCASTLE_URL` | none | `https://sandcastle.acme.dev` | Instance URL. An explicit `--url` takes precedence. |
| `SANDCASTLE_TOKEN` | none | `eyJhbGciOi…` | Sandcastle access token. Overrides the saved login. |
| `SANDCASTLE_TOKEN_DIR` | `$HOME/.config/sandcastle/tokens` | `/run/user/1000/sandcastle` | Per-instance token directory. With `XDG_CONFIG_HOME` set, the default is `$XDG_CONFIG_HOME/sandcastle/tokens`. |
| `SANDCASTLE_LOGIN` | none | `./login.sh` | Command shown in the login hint when using a wrapper. The CLI never runs it for you. |
| `GOOGLE_OAUTH_ACCESS_TOKEN` | none | `ya29.…` | Google access token for operations such as `sandcastle import` on Google Cloud. |
| `GOOGLE_APPLICATION_CREDENTIALS` | none | `adc.json` | Path to an `authorized_user` credentials file from `gcloud auth application-default login`. Used when no Google access token is set. |

With neither Google variable set, the Google Cloud adapter tries the
metadata server. Leave `SANDCASTLE_GITHUB_TOKEN`, `SANDCASTLE_GITHUB_TOKENS`,
`SANDCASTLE_GITHUB_REPOS` and `CLOUD_RUN_EXECUTION` to the instance and its
execution environment.
