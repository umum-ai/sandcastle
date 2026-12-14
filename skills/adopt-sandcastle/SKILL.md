---
name: adopt-sandcastle
description: Connect a project to Sandcastle. Use this skill to prepare an OpenTofu or Terraform stack, Dockerfiles, service modules and config, validate the edited files offline, open pull requests and guide the operator through installation and approvals.
---

# Connect a project to Sandcastle

Prepare the repositories while the human operator sets up the instance.
Start with the existing code and fill in project names, accounts and secret
**names** as the operator supplies them. Keep credentials, installation,
infrastructure grants and approvals with the operator. Never read the App's
private files, request secret values or approve anything on someone's behalf.

For an existing instance, use the settings the operator already chose.
For a new one, follow the six human steps below in order. You can do the
repository work independently until you need those answers.

## Map the project

Identify the control repository and config path, the stack's repository and
directory, and each service's repository, Dockerfile, deploy module and health
endpoint. Find migrations and any shared infrastructure outputs. Decide which
services produce runnable images and which publish static files.

Use the repositories' default branches for the initial deployment. A staging
can later select a different commit per service. Its deploy module comes from
that same commit. The stack always comes from its own default branch.

## Write the staging stack

Put an OpenTofu or Terraform root module in a directory such as
`stacks/staging`. Leave out the backend. Sandcastle manages state separately
for each staging.

Declare these four inputs and the `sandcastle` output in the entry directory.
This fragment assumes your API module exports its URL and migration job name
and your web module exports its URL. Adapt the references to your resources.

```hcl
variable "name"   { type = string }
variable "images" { type = map(string) }
variable "assets" { type = map(string) }
variable "refs"   { type = map(string) }

output "sandcastle" {
  value = {
    urls    = { api = module.api.url, web = module.web.url }
    migrate = [module.api.migration_job]
    probes = [
      {
        url      = "${module.api.url}/health"
        status   = [200]
        contains = var.refs.api
        timeout  = "60s"
      },
      { url = module.web.url, status = [200] }
    ]
  }
}
```

- Derive resource names from `var.name` and the instance identifier. Isolate
  each staging's database, storage and DNS. Wire service URLs at runtime.
  Label resources wherever supported with `sandcastle = var.name` and
  `"sandcastle-instance"` set to the local instance key or Google Cloud prefix.
  Sandcastle uses both labels to find leftovers.
- Deploy images from `var.images` by digest. Google Cloud receives a complete
  repository reference with the digest. Local Docker receives the image
  digest. Pass the selected commit from `var.refs` at runtime. To verify a
  deployment, have the service return the SHA at the URL checked by its probe.
- List migration jobs in execution order or omit `migrate` if there are none.
  Sandcastle starts them after every apply, before probes. Protect repeat
  runs with a migration history and lock. On Docker, give the container name
  and set `start = false` and `must_run = false`. On Google Cloud, give the
  short name of a `google_cloud_run_v2_job` in the instance's project and
  region. Include both labels, disable deletion protection on jobs and
  services, and set `max_retries = 0` if a failure should stop at one attempt.
- Keep probes specific to each service. They default to HTTP 200 within 60
  seconds. If you set `contains`, the body must include that text too.

Use literal module sources. A service with `module: deploy` supplies its
repository's `deploy` directory as `source = "../svc/api"` for service `api`.
Local module paths beginning with `./` or `../` must stay in the repository.
A remote module must use a listed GitHub repository and a full commit pin,
for example `git::https://github.com/acme/modules.git//db?ref=<40 hex digits>`.
Keep files needed at apply time inside the stack or its modules. Avoid
symlinks, computed sources and unpinned dependencies. Review the
[stack contract](https://github.com/umum-ai/sandcastle/blob/v0.1.2-dev.2/docs/how-to/stack.md)
before opening the PR.

## Prepare builds and config

For a static site, add a stage that contains only publishable files. This
example assumes a previous stage called `build` creates `/out`.

```dockerfile
FROM scratch AS assets
COPY --from=build /out/ /
```

Select that stage with `target: assets` and `output: assets`. The stack reads
the files from the local directory in `var.assets.web`. Build arguments can
include `{name}` for the staging name. Sandcastle does not pass the selected
commit SHA into a build.

Write the config at the path the instance reads in the control repository.
This example places `sandcastle.yaml` at the root of `acme/infra`.
Adapt every name, including the authorized accounts and secrets.

```yaml
version: 1
iac: {binary: tofu, version: 1.13.11}
allow: [alice, acme-agent]
limits: {stagings: 6, ttl: 72h}
repos: [acme/infra, acme/api, acme/web]
env: {TF_VAR_instance: acme-staging}
env_secrets: {TF_VAR_db_password: db-password}
stack: {repo: acme/infra, path: stacks/staging}
services:
  api:
    repo: acme/api
    module: deploy
    build: {dockerfile: Dockerfile}
  web:
    repo: acme/web
    module: deploy
    build:
      dockerfile: Dockerfile
      target: assets
      output: assets
      args: {PUBLIC_URL: "https://{name}.staging.example.dev"}
```

List every stack, service, remote module and long-lived root repository in
`repos`. Use the operator's approved list of GitHub logins for `allow`,
including your account if you will run the smoke test. Omitting `iac` uses
the shipped OpenTofu. To select another release, set `binary` to `tofu` or
`terraform` with the exact version. See the
[configuration reference](https://github.com/umum-ai/sandcastle/blob/v0.1.2-dev.2/docs/reference/configuration.md)
for defaults and supported provider credentials.

### Give each process only the inputs it needs

Use `env` for public values. In the example, declare stack variables
`instance` and `db_password` and mark the latter sensitive. Map each secret
variable to its source in `env_secrets` and omit it from `env`. Each run
reads the value again. For `env_secrets` keys, Sandcastle
accepts `TF_VAR_<name>` and a fixed set of provider credentials. Start the
variable name with an ASCII letter or underscore, then use letters, digits,
underscores or hyphens.

For builds, map IDs to sources in `build_secrets`, for example
`build_secrets: {packages: registry-token}`. Add `secrets: [packages]` to the
service's `build` and use `RUN --mount=type=secret,id=packages` with the
command that reads it. Keep values out of arguments and image layers. On
Google Cloud, `builder-access-token` as a source requests a token with the
Cloud Storage read-only scope minted per build. Locally it is an ordinary
secret name.

If the stack consumes shared state, list each source in `read_state` in the
order the stack expects. Use absolute file paths locally or
`gs://<bucket>/<prefix>` on Google Cloud. The operator must grant the instance
read access. Sandcastle supplies local copies containing only outputs. For
example, read `data.terraform_remote_state.network.outputs.subnet` from the
first source using these declarations.

```hcl
variable "read_state" {
  type    = list(string)
  default = []
}

data "terraform_remote_state" "network" {
  backend = "local"
  config  = { path = var.read_state[0] }
}
```

Keep shared state separate from staging state and writable root state.
An inaccessible secret or state blocks config approval. Report the source
name and the missing grant to the operator.

## Configure long-lived roots only when requested

Use `roots` for infrastructure that outlives stagings. Each entry needs a
unique name of letters, digits, hyphens or underscores, a listed repository
and a relative directory. Add `include` globs for shared code, relative to the
repository root. The pattern `**` spans directories. Use `depends_on` to
order selected roots. Missing dependencies and cycles fail validation.

```yaml
roots:
  - name: network
    repo: acme/infra
    path: roots/network
    include: ["modules/shared/**"]
  - name: app
    repo: acme/infra
    path: roots/app
    depends_on: [network]
```

Root runs plan Sandcastle's merge commit with the configured binary and
the backend declared in each root. GitHub access for the run is read-only
and limited to the PR repository.

- Locally, each run is a process on the instance's host. It inherits
  `serve`'s environment less Sandcastle's own secrets. Backend storage and
  provider credentials must be reachable from that process. Give a local
  backend an absolute state path because each checkout is temporary.
- On Google Cloud, each run uses the roots identity in Cloud Run. Give each
  root a `gcs` backend, omit local state files from the repository and supply
  its bucket, prefix and required roles to the operator. The next run can
  release a backend lock left by a dead Sandcastle run. An interrupted apply
  can also require a human to release the PR's hold. A foreign lock belongs
  to its holder.

After a human approves the selected roots and applies the plan sets,
Sandcastle fast-forwards the base branch to its merge commit. Branch rules
must permit that App push. Never merge these PRs manually. If the base
moves first, report `applied_unmerged` and the new approval ID. See
[the roots procedure](https://github.com/umum-ai/sandcastle/blob/v0.1.2-dev.2/docs/how-to/roots.md).

## Validate your changes and open pull requests

Run from the root of the **edited control checkout**. In this example it is
`infra` and the directories `api` and `web` sit beside it. Replace
`sandcastle.yaml` with the actual control path. Supply the stack checkout
and every service checkout that has a module.

```sh
sandcastle validate --config sandcastle.yaml \
  --checkout acme/infra=. --checkout acme/api=../api --checkout acme/web=../web
```

Expect exit 0 and `no problems`. On exit 1, fix the listed problems and
rerun, including after changes to the operator's inputs. Validation checks
the config, local module sources and files, remote source syntax and pins,
and the four input declarations and output name. It needs no network or
instance. It cannot inspect remote module content, verify live grants,
run the stack or prove a probe will pass.

Open a PR in each changed repository following its review rules. Include
the validation result, related PRs, deployment order and next operator
action. The config only takes effect after a human approves the version on
the control repository's default branch.

## Ask the operator for these six decisions and actions

Ask for one step at a time, in order. Skip work already complete. Give the
operator the [Google Cloud installation](https://github.com/umum-ai/sandcastle/blob/v0.1.2-dev.2/docs/how-to/install-gcp.md)
or [local installation](https://github.com/umum-ai/sandcastle/blob/v0.1.2-dev.2/docs/how-to/install-local.md)
for the commands. Ask only for confirmations and the nonsecret inputs below.

1. **Set up cloud billing**. For Google Cloud, get the project ID and number,
   region, confirmation of billing and a prefix matching
   `[a-z][a-z0-9-]{1,20}`. Derive the URL
   `https://<prefix>-serve-<project number>.<region>.run.app`. A local
   installation needs a host, instance key and public URL instead.
2. **Create and install the GitHub App**. Have the operator run
   `sandcastle create-app --url <url> --name <name> --bootstrap bootstrap/gcp`
   from the unpacked release, adding `--org <login>` for an organization.
   Locally, replace `--bootstrap bootstrap/gcp` with `--data <dir>`.
   They confirm in their browser and install on the control repository
   and all listed repositories. Google Cloud requires one installation.
   The App requests `contents: write`, `issues: write`, `pull_requests: read`
   and `statuses: write`. Its generated files stay with the operator.
3. **Choose approvers**. Ask the operator to set the approver logins in
   `approvers` on Google Cloud or `SANDCASTLE_APPROVERS` locally. Separately,
   confirm the staging users for `allow`. Approvers can approve without
   staging access.
4. **Apply the bootstrap**. Provide the control repository and path, secret
   names, shared states, root states and required roles. The operator creates
   secrets, enables the latest version of each, lists them in `env_secrets`
   and `build_secrets`, and lists shared sources in `read_state`. For roots,
   list `root_states` as `gs://<bucket>/<prefix>` without trailing slashes,
   in a bucket with uniform access outside the instance's own buckets.
   No shared source may be under a root prefix. The operator applies
   `bootstrap/gcp` twice, copying the released image by digest between
   applies, then grants the required roles to `roots_account` and any extra
   staging roles to `deployer_account`. Confirm `public_url` matches step 1
   and get `runtime_account`. Locally, the operator puts `NAME=value` lines
   in the file named by `cloud.local.env_file`, lists read-only state files
   under `cloud.local.read_state` and starts the service.
5. **Approve the first config**. Once the file reaches the default branch,
   have the approver run `sandcastle login` and `sandcastle config` after
   the next reconciliation. Only approvers can sign in before the first
   approval. Check the pending commit, `link`, `id` and empty `problems` list.
   Fix any reported problem first. The approver reviews the file and runs
   `sandcastle approve-config <id>`. Confirm the ID is now current.
6. **Approve the first infrastructure change**. Using an authorized staging
   account, choose an unused name, call `create_staging` with that name and
   no overrides, then call `wait_staging` with the returned name and seq.
   At `awaiting_approval`, CLI `sandcastle wait` exits **1**. Send the human
   `approval.id`, component repositories and paths, and the `diff_url` links
   from `directories` and `remote_modules`. Ask them to inspect the code and
   run `sandcastle approve <id>`. Wait on the **same seq** after approval.

At `ready`, verify the selected commits and test the URLs. Call
`destroy_staging` and wait on the returned seq until `destroyed`. On failure,
inspect `error.step` and the excerpt. Fix repository problems before creating
again. Report blocked runs or failed cleanup to the operator. Later stack
or module content changes require approval again. Ordinary service code
changes outside those components do not. For detailed recovery, read
`skill://use-sandcastle/SKILL.md` through MCP `resources/read`.
