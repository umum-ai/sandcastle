# Configuration reference

Two files configure an instance, both YAML:

- the **config**, in your control repository: who may create stagings, the
  repositories, the stack, its services. It takes effect once an approver
  approves it, and each later change again ([approval](../trust.md#config-approval)).
- the **instance settings**, beside the service: its address, its GitHub App,
  its cloud. On Google Cloud `bootstrap/gcp` writes them from its variables; on
  the local adapter you write them.

In the tables `<name>` stands for a name of yours and `[]` for each entry of a
list. A default `none` means that the key may be left out and nothing is set. A
key the tables do not hold is ignored, so check the spelling; only under `roots`
and `cloud.gcp` is it refused.

## The config

A whole one, for the example stack: [sandcastle.yaml](sandcastle.yaml).
`sandcastle validate` checks a config offline.

| Key | Default | Example | What it is |
|---|---|---|---|
| `version` | required | `1` | the form of this file |
| `iac` | none | `{binary: tofu, version: 1.13.11}` | what runs the stack; without it, the `tofu` the instance ships |
| `iac.binary` | required | `terraform` | `tofu` or `terraform`, required under `iac` |
| `iac.version` | required | `1.14.0` | a release's full version, downloaded and verified once; required under `iac` |
| `allow` | required | `[alice, acme-agent]` | GitHub accounts that may create, read and destroy stagings |
| `repos` | `[]` | `[acme/infra, acme/api, acme/web]` | every repository Sandcastle may read: the stack's, each service's, each remote module's, each root's |
| `env` | `{}` | `{TF_VAR_region: europe-west1}` | variables of the stack, each `TF_VAR_<variable>`; visible to every account in `allow` |
| `env_secrets` | `{}` | `{TF_VAR_db_password: db-password}` | the same, or a provider's credential, from a secret given by name; the instance must reach it |
| `build_secrets` | `{}` | `{npm: npm-token, pkg: builder-access-token}` | an id for each secret a build may mount: a secret's name or, on Google Cloud, `builder-access-token` |
| `read_state` | `[]` | `[gs://acme-state/network]` | long-lived states whose outputs the stack reads: `gs://<bucket>/<prefix>`, or a file's absolute path on the local adapter; the settings must list each |
| `stack` | required | `{repo: acme/infra, path: stacks/staging}` | the infrastructure code of a staging ([writing a stack](stack.md)) |
| `stack.repo` | required | `acme/infra` | its repository, `owner/name` |
| `stack.path` | required | `stacks/staging` | its directory there |
| `services` | required | `{api: {repo: acme/api, build: {}}}` | the services by name; a name is what `svc=ref` overrides and the key of `var.images`, `var.assets` and `var.refs` |
| `services.<name>.repo` | required | `acme/web` | its repository |
| `services.<name>.module` | none | `deploy/terraform` | its own OpenTofu module, a directory of its repository, which the stack calls as `../svc/<name>` |
| `services.<name>.build` | required | `{dockerfile: Dockerfile}` | how it is built, the repository's root being the context; `{}` for the defaults |
| `services.<name>.build.dockerfile` | `Dockerfile` | `docker/web.Dockerfile` | the Dockerfile's path |
| `services.<name>.build.target` | none | `assets` | the stage to build; required with `output: assets` |
| `services.<name>.build.args` | `{}` | `{PUBLIC_URL: "https://{name}.staging.acme.dev"}` | build arguments; `{name}` becomes the staging's name |
| `services.<name>.build.output` | `image` | `assets` | `image`, or `assets`: the files of the stage `target`, for a static site |
| `services.<name>.build.secrets` | `[]` | `[npm]` | the ids of `build_secrets` this build mounts (`RUN --mount=type=secret,id=npm`) |
| `limits` | `{}` | `{stagings: 6, ttl: 72h}` | the limits below |
| `limits.ttl` | `72h` | `24h` | how long a staging lives after its last create or update; written `90s`, `5m`, `72h` |
| `limits.expiry_interval` | `5m` | `1m` | how often `sandcastle serve` looks for expired stagings on the local adapter; on Google Cloud a pass runs every 5 minutes |
| `limits.stagings` | `6` | `10` | how many stagings may be live at once, failed ones included |
| `roots` | `[]` | `[{name: network, repo: acme/infra, path: roots/network}, {name: app, repo: acme/infra, path: roots/app}]` | the [long-lived roots](../roots.md) Sandcastle plans and applies from pull requests |
| `roots[].name` | required | `app` | its name: letters, digits, `-` and `_` |
| `roots[].repo` | required | `acme/infra` | its repository, one of `repos` |
| `roots[].path` | required | `roots/app` | its directory there |
| `roots[].include` | `[]` | `['modules/shared/**']` | globs of other paths that count as its code, from the repository's root |
| `roots[].depends_on` | `[]` | `[network]` | the roots applied before it |

## The instance settings

On Google Cloud you never write this file: `bootstrap/gcp` makes it from its
variables, and every key below is a name it created or a variable you gave. To
change one, change the variable and apply again. On the local adapter it is the
file of `sandcastle serve --settings <file>`:

```yaml
version: 1
cloud:
  adapter: local
  local:
    instance: acme
    data: /srv/sandcastle/data
    registry: 127.0.0.1:5000
public_url: https://sandcastle.acme.dev
github:
  url: https://api.github.com
  web: https://github.com
  client_id: Iv23liExample
  bot: acme-sandcastle[bot]
control: {repo: acme/infra, path: sandcastle.yaml}
```

| Key | Default | Example | What it is |
|---|---|---|---|
| `version` | required | `1` | the form of this file |
| `public_url` | required | `https://sandcastle.acme.dev` | where the instance is reached; its tokens are for this address alone |
| `github` | required | `{url: https://api.github.com}` | GitHub and the App |
| `github.url` | required | `https://api.github.com` | GitHub's REST API |
| `github.web` | none | `https://github.com` | GitHub's pages; without it, `github.url` |
| `github.client_id` | none | `Iv23liExample` | the App's client id; without it nobody signs in by browser |
| `github.bot` | none | `acme-sandcastle[bot]` | the App's bot account; `sandcastle serve` and `sandcastle reconcile` do not start without it |
| `control` | required | `{repo: acme/infra, path: sandcastle.yaml}` | where the config is |
| `control.repo` | required | `acme/infra` | the control repository |
| `control.path` | required | `sandcastle.yaml` | the config's path on its default branch |
| `clients` | `[]` | `[{id: portal, name: Acme portal, redirect_uris: ["https://portal.acme.dev/callback"]}]` | OAuth clients registered beforehand; the CLI and clients that publish a metadata document need no entry |
| `clients[].id` | required | `portal` | the client id |
| `clients[].name` | required | `Acme portal` | the name the consent page shows |
| `clients[].redirect_uris` | required | `["https://portal.acme.dev/callback"]` | the addresses it may return to, matched exactly |
| `allow_http_client_ids` | `false` | `true` | accept a client's metadata document over plain `http`; for trials only |
| `iac_releases` | `https://github.com/opentofu/opentofu/releases/download` | `https://mirror.acme.dev/opentofu` | where OpenTofu is downloaded from |
| `terraform_releases` | `https://releases.hashicorp.com/terraform` | `https://mirror.acme.dev/terraform` | where Terraform is downloaded from |
| `cloud` | required | `{adapter: local}` | the adapter and its part, `local` or `gcp` |
| `cloud.adapter` | required | `local` | `local` or `gcp` |

### The local adapter

| Key | Default | Example | What it is |
|---|---|---|---|
| `cloud.local` | none | `{instance: acme, data: /srv/sandcastle/data}` | required with `adapter: local` |
| `cloud.local.instance` | required | `acme` | the instance's name; each container and image it makes is labelled `sandcastle-instance=<name>` |
| `cloud.local.data` | required | `/srv/sandcastle/data` | the directory of its records, states and secrets; its own account's alone |
| `cloud.local.registry` | none | `127.0.0.1:5000` | a registry on this host for asset bundles, over plain HTTP; without it no service may have `output: assets` |
| `cloud.local.registry_container` | none | `sandcastle-registry` | that registry's container, which Sandcastle stops for a moment to free the space of removed bundles; without it the space is not freed |
| `cloud.local.env_file` | none | `secrets.env` | the file of `NAME=value` lines that `env_secrets` and `build_secrets` name; a relative path is beside the settings |
| `cloud.local.read_state` | `[]` | `[/srv/states/network.tfstate]` | the state files a config's `read_state` may name, by absolute path; the instance's account must not be able to write them |

### Google Cloud

The bootstrap's variable is named where it differs from the key.

| Key | Default | Example | What it is |
|---|---|---|---|
| `cloud.gcp` | none | `{project: acme-staging, region: europe-west1}` | required with `adapter: gcp` |
| `cloud.gcp.project` | required | `acme-staging` | the project |
| `cloud.gcp.region` | required | `europe-west1` | the region of everything the instance makes |
| `cloud.gcp.instance` | required | `sandcastle` | the variable `prefix`: the value of the label `sandcastle-instance` |
| `cloud.gcp.secrets` | required | `/var/lib/sandcastle/secrets` | the directory of the App's secrets in the image |
| `cloud.gcp.store_bucket` | required | `sandcastle-store-123456789012` | the bucket of the instance's records |
| `cloud.gcp.state_bucket` | required | `sandcastle-state-123456789012` | the bucket of the stagings' states |
| `cloud.gcp.source_bucket` | required | `sandcastle-source-123456789012` | the bucket builds read their sources from |
| `cloud.gcp.images_repository` | required | `europe-west1-docker.pkg.dev/acme-staging/sandcastle-images` | the repository of the stagings' images and asset bundles |
| `cloud.gcp.converge_job` | required | `sandcastle-converge` | the Cloud Run job that deploys and destroys stagings |
| `cloud.gcp.roots_job` | required | `sandcastle-roots` | the job that plans and applies long-lived roots |
| `cloud.gcp.reconcile_job` | required | `sandcastle-reconcile` | the job of the periodic pass |
| `cloud.gcp.service_account` | required | `sandcastle-service@acme-staging.iam.gserviceaccount.com` | the identity of the service and of the pass |
| `cloud.gcp.deployer_account` | required | `sandcastle-deployer@acme-staging.iam.gserviceaccount.com` | the identity that applies stacks |
| `cloud.gcp.builder_account` | required | `sandcastle-builder@acme-staging.iam.gserviceaccount.com` | the identity of builds |
| `cloud.gcp.runtime_account` | required | `sandcastle-runtime@acme-staging.iam.gserviceaccount.com` | the identity the stagings' services may run as |
| `cloud.gcp.roots_account` | required | `sandcastle-roots@acme-staging.iam.gserviceaccount.com` | the identity of long-lived roots |
| `cloud.gcp.env_secrets` | `[]` | `[db-password]` | the secrets of Secret Manager a config's `env_secrets` may name |
| `cloud.gcp.build_secrets` | `[]` | `[npm-token]` | those its `build_secrets` may name |
| `cloud.gcp.build_token_secret` | none | `sandcastle-build-token` | the secret that carries `builder-access-token` to a build; the bootstrap makes it |
| `cloud.gcp.read_state` | `[]` | `[gs://acme-state/network]` | the states its `read_state` may name |

The bootstrap has variables that are no setting: `labels`, `image`, `approvers`,
`root_states` (the states of the long-lived roots), the App's secrets,
`link_password` and the sizes of the service and its jobs.
`bootstrap/gcp/variables.tf` describes each. `link_password` is optional (null):
the password that links to full output ask for. An apply sets, changes or
removes it on the running service; the variables file and the state hold it in
clear ([how](security.md#the-link-password)). The local adapter takes it from the
file `link-password` of its data directory instead.

## Environment variables

Of the service, set by whoever runs it (on Google Cloud the bootstrap and the
image set them):

| Variable | Default | Example | What it is |
|---|---|---|---|
| `SANDCASTLE_APPROVERS` | none | `alice bob` | the approvers' GitHub logins, separated by spaces or commas; without it nobody can approve. The bootstrap's variable `approvers` |
| `SANDCASTLE_SKILLS_DIR` | none | `/srv/sandcastle/skills` | the directory of the skills MCP serves; the image sets it, a downloaded binary serves none without it |

Of the command line:

| Variable | Default | Example | What it is |
|---|---|---|---|
| `SANDCASTLE_URL` | none | `https://sandcastle.acme.dev` | the instance, instead of `--url` on each command |
| `SANDCASTLE_TOKEN` | none | `eyJhbGciOi…` | a Sandcastle token to use instead of the one `sandcastle login` kept |
| `SANDCASTLE_TOKEN_DIR` | `$HOME/.config/sandcastle/tokens` | `/run/user/1000/sandcastle` | where `sandcastle login` keeps tokens; `$XDG_CONFIG_HOME` is honoured |
| `SANDCASTLE_LOGIN` | none | `./login.sh` | the command the CLI tells its user to run instead of `sandcastle login`, for a wrapper of yours |
| `GOOGLE_OAUTH_ACCESS_TOKEN` | none | `ya29.…` | an access token for `sandcastle import` on Google Cloud ([recovery](../gcp-recovery.md)) |
| `GOOGLE_APPLICATION_CREDENTIALS` | none | `adc.json` | instead of that token: the file `gcloud auth application-default login` writes |

Sandcastle itself sets `SANDCASTLE_GITHUB_TOKEN`, `SANDCASTLE_GITHUB_TOKENS`,
`SANDCASTLE_GITHUB_REPOS` and `CLOUD_RUN_EXECUTION` for the runs it starts:
leave them alone.
