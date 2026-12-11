---
name: adopt-sandcastle
description: Connect a project to Sandcastle (throwaway staging environments from chosen refs of several repositories). Use when asked to adopt, set up or onboard a repository or stack for Sandcastle - writing the OpenTofu stack and its output contract, asset stages in Dockerfiles, resource labels and the config, validating it, opening the pull requests, and asking a human for what only a human can do.
---

# Adopting Sandcastle

Connecting a project has two kinds of work. **You** do the repository work and
prove it with `sandcastle validate`. A **human** does what needs an account, a
credential or an approval right: the six steps of section 3, and nothing else.
Ask the human for exactly those, in that order, one at a time and each with
what it needs from them. The two go side by side: start the repository work at
once (steps 1-3 of section 1 need nothing from the human), and fill in what
depends on a human's answer (the cloud's names in the config, the instance URL,
the accounts of `allow`) when that answer comes. Never do a human step yourself,
never approve anything yourself, and never ask for more than is listed.

## 1. What you do

1. **Learn the repositories.** The stack lives in an infrastructure repository;
   each service has its own repository. Note each service's name, repository,
   Dockerfile and where its deploy module would live.

2. **Write the stack**: an OpenTofu (or Terraform) root module in the
   infrastructure repository (for example `stacks/staging`).
   - It declares the variables `name` (the staging's name), `images` (map
     service to image digest), `assets` (map service to a local directory of
     built files) and `refs` (map service to commit SHA).
   - It calls a service's module by the literal relative path `../svc/<name>`.
     The service's repository holds that module in a directory named in the
     config (`module:`); Sandcastle puts it at `svc/<name>`.
   - It outputs `sandcastle`, the output contract:
     ```hcl
     output "sandcastle" {
       value = {
         urls    = { web = "https://...", api = "https://..." }
         migrate = ["api-migrate-job"]    # migration jobs, in order
         probes  = [{ url = "https://.../health", status = [200],
                      contains = var.refs.api, timeout = "10s" }]
       }
     }
     ```
     Each service declares its own probes. Migrations run on every apply, so
     they must be replay-safe (their own history table and lock). On Google
     Cloud a migration is a Cloud Run job the stack declares
     (`google_cloud_run_v2_job`), given in `migrate` by its short name (its
     `name`, not the full resource path), in the instance's project and
     region; it carries both labels, `sandcastle = var.name` and
     `"sandcastle-instance" = <the instance's prefix>` (Sandcastle refuses a
     job that lacks them when it checks it), and `deletion_protection = false`,
     so the destroy can remove it. The example stack also sets
     `max_retries = 0`, so a failing migration runs once: its choice, not a
     rule.
   - Relations between services (URLs, environment wiring, a database per
     staging, DNS) live in the stack, derived from `var.name`, so every staging
     has its own.
   - **Label** every resource it creates with `sandcastle = var.name` where the
     provider supports labels: teardown verification finds leftovers by it.
   - Trust rules (a human approves this code, so keep it simple and
     reviewable): module sources are local (`./`, `../`) inside the same
     repository, or remote modules from a repository listed in the config's
     `repos`, pinned to a full commit SHA. No expression or template in a
     `source`; nothing leaves the repository; no symbolic links. Environment
     reaches the IaC run only as `TF_VAR_*` and a closed list of provider
     credentials.

3. **Add asset stages to Dockerfiles** for services that ship static files: a
   Dockerfile stage (for example `FROM scratch AS assets`) holding only the files
   to publish. The config builds it with `target` and `output: assets`; the stack
   receives its files at `var.assets["<service>"]`. Images are built from the
   Dockerfile and given to the stack by digest in `var.images`. Build arguments
   may use `{name}` (the staging's name), such as
   `PUBLIC_URL: "https://{name}.staging.example.dev"`. The commit SHA never
   reaches a build, only `var.refs` at runtime.

4. **Write the config** (`sandcastle.yaml`, in the control repository the
   instance names; it only takes effect once a human approves it):
   ```yaml
   version: 1
   iac: {binary: tofu, version: 1.13.11}   # tofu (default) or terraform
   allow: [alice, acme-agent]              # accounts that may create/destroy/read stagings
   limits: {stagings: 6, ttl: 72h}
   repos: [acme/infra, acme/api, acme/web] # every repository Sandcastle may fetch
   env: {TF_VAR_example: "value"}          # only TF_VAR_* reach the IaC run
   env_secrets: {TF_VAR_db_password: db-password}  # variable: name of a secret, never a value
   stack: {repo: acme/infra, path: stacks/staging}
   services:
     api: {repo: acme/api, module: deploy/terraform,
           build: {dockerfile: Dockerfile}}
     web: {repo: acme/web, module: deploy/terraform,
           build: {dockerfile: Dockerfile, target: assets, output: assets,
                   args: {PUBLIC_URL: "https://{name}.staging.example.dev"}}}
   ```
   `repos` must list the stack's repository and each service's (and each remote
   module's); a config with problems is not approved. Put in `allow` the account
   you run as (yours to know; the accounts of people who should run stagings
   come with the human's answer to step 3 of section 3). Approvers are not in the
   config: they are set at install. Every key with its default:
   [configuration](https://github.com/umum-ai/sandcastle/blob/v0.1.2/docs/guide/configuration.md). Fill what depends on the
   cloud (the project and the accounts in `env`, `env_secrets`, `build_secrets`,
   `read_state`) from the human's answers to steps 1 and 4; until then write the
   rest and leave it out.

   A secret a stack needs goes in `env_secrets`, by name: the variable is
   `TF_VAR_<name>` (`<name>` the stack's variable: letters, digits, `_`
   and `-`, not starting with a digit or `-`) or one of the
   provider credentials (`AWS_ACCESS_KEY_ID`,
   `GITHUB_TOKEN`, …; `sandcastle validate` names the rest), and the config
   never holds a value. Each run reads the secret again and gives its value
   to the IaC process alone; the instance reaches only the secrets its owner
   listed (below). A name the instance does not reach makes the pending
   config show a problem `env_secrets.<VAR>: <why>`, and it is not approved
   while it stands: ask the human for the secret and its listing.

   A stack that reads the outputs of a long-lived state (a foundation's
   network, say) lists it in `read_state: [<source>]`, a
   `gs://<bucket>/<prefix>` on Google Cloud or an absolute path on the local
   adapter, which the instance's settings must list too. The stack never names
   the source: it declares `variable "read_state" { type = list(string),
   default = [] }`, and each run gives it there the paths of local copies,
   outputs only, in the config's order; it reads one with `data
   "terraform_remote_state" "<x>" { backend = "local", config = { path =
   var.read_state[<i>] } }` and `data.terraform_remote_state.<x>.outputs.<o>`.
   Nothing a staging runs can change a listed state or its lock. A source the
   instance does not list, one inside the stagings' own state or writable by
   a run, or one that does not exist makes the pending config show a problem
   `read_state: <why>`. On Google Cloud the state of a long-lived root
   ([below](#long-lived-roots)) is never a source: the instance's module
   refuses one.

   A secret a service's build needs (a package registry's token) goes in
   `build_secrets: {<id>: <source>}` and the service's `build: {secrets:
   [<id>]}`; its Dockerfile mounts it (`RUN --mount=type=secret,id=<id>`),
   never as a build argument. The source is a secret's name, as above; on
   `gcp`, `builder-access-token` is a read-only token of the builder minted
   for each build and needs no secret. A source the instance does not reach
   is a problem `build_secrets.<id>: <why>`.

5. **Validate offline**, with local checkouts of the stack's repository and of
   each service repository that has a `module`:
   ```sh
   sandcastle validate --config sandcastle.yaml \
     --checkout acme/infra=../infra --checkout acme/api=../api --checkout acme/web=../web
   ```
   It checks the config, the trust rules on the stack's and each module's
   closure, and the stack contract (variables `name`, `images`, `assets`, `refs`
   and output `sandcastle`), reporting every problem in one run. Exit 0 and `no
   problems` is the goal; fix and rerun until then. It needs no instance, token
   or network. It does not run anything: it cannot say that a build or a probe
   will pass.

6. **Open the pull requests**: one in each repository you changed (the stack, the
   Dockerfile and module changes of each service, the config in the control
   repository). In each description say what the human must do next and link the
   validate output. The repositories' own rules say who merges them; merging
   is no Sandcastle step and nothing you ask for under section 3. Merging the
   config does not put it in effect: that takes a human's approval (step 5),
   of the config at the head of the control repository's default branch.

### Long-lived roots

Long-lived infrastructure roots (Sandcastle's second job) are listed in the
config's `roots`, each an entry of `name` (letters, digits, `-`, `_`, one root
only), `repo` (one of `repos`), `path` (the root's directory in the
repository), `include` (optional globs of paths that count as the root's code
too, such as a shared module; `**` spans parts) and `depends_on` (optional
names of the roots it follows):
```yaml
roots:
  - {name: network, repo: acme/infra, path: roots/network,
     include: ['modules/shared/**']}
  - {name: app, repo: acme/infra, path: roots/app, depends_on: [network]}
```
`sandcastle validate` judges them (a malformed entry, a repo not in `repos`, a
`depends_on` naming no root, a cycle); like the rest of the config they take
effect only when an approver approves the config.

A run of roots is given only a token that reads the contents of the PR's
repository. It plans the root's directory on Sandcastle's merge commit with
the config's binary (OpenTofu or Terraform) and the backend the root's own
code declares; nothing overrides it. What that backend and the root's
providers need, the run must reach by itself:

- on the local adapter it is a process on the instance's host, with `serve`'s
  environment less Sandcastle's own secrets (the App's key, the write token,
  the secrets that sign or check its tokens, links and deliveries): the
  backend's place and credentials (a state file's directory, a bucket and its
  credentials) must be reachable from that host and environment. The root is
  planned in a fresh copy of the commit, so a `local` backend names its state
  file by an absolute path, never a relative one;
- on Google Cloud it is a Cloud Run execution under an identity of its own,
  the roots identity, with no secret of yours and no disk that outlives it.
  Each root keeps its state in a `gcs` backend, whose `bucket` and `prefix` a
  human lists for the instance as `gs://<bucket>/<prefix>` and which no
  `read_state` source may be; and a human grants that identity what the roots
  manage (both in section 2). Give them the list and the roles the roots need.
  A root's directory holds no local state (`terraform.tfstate`): its `init`
  would ask to migrate it and fail. The lock a killed run of Sandcastle left
  on a `gcs` state is released by the next run of the root, after an
  approver's `unlock-root` if it was an apply; a lock of anyone else (a
  person's `tofu`) fails the plan with the message naming it, and whoever took
  it releases it.

A root whose upstream roots are selected waits for their apply. Once every
root a PR selects is applied, Sandcastle merges the PR itself: it moves the
base branch to its merge commit, fast-forward only, with the App's `contents:
write` on the roots' repositories; a branch protection of the base must let
the App push there (no required review or check it cannot satisfy), else the
move is refused and the PR stays unmerged. Nobody else merges such a PR: a
base moved first leaves the applied roots `applied_unmerged` and asks for a
new approval.

## 2. What only a human can do

- A cloud account and its billing (the adapter's project, such as a GCP project).
- Creating each secret and its value, never through you: on the local
  adapter a line `NAME=value` in the instance's env file (its settings'
  `cloud.local.env_file`); on `gcp` a Secret Manager secret in the instance's
  project, listed in the variable `env_secrets` (or, for a build,
  `build_secrets`) of `bootstrap/gcp`, which grants it and creates none. Nobody gives you a value and you ask for none.
- Listing the shared states a config may read: on the local adapter the
  settings' `cloud.local.read_state`, the state files made read-only by mode
  for the instance's account; on `gcp` the variable `read_state` of
  `bootstrap/gcp`, which grants read on those objects alone.
- On `gcp`, letting the long-lived roots run: the variable `root_states` of
  `bootstrap/gcp` lists each root's state, `gs://<bucket>/<prefix>` as its
  `gcs` backend names them (no `/` at the end; the bucket not one of the
  instance's own, with uniform access), and the module refuses a `read_state`
  source under any of them. Outside the module they grant what the roots
  manage to the account its output `roots_account` names.
- Creating the GitHub App (`sandcastle create-app`, GitHub's manifest flow,
  confirmed in their browser; its output holds no secret, the files it writes
  do: never read them) and installing it on the
  repositories of `repos`.
- Choosing the approvers: the accounts of the instance's `SANDCASTLE_APPROVERS`,
  set at install, not in the config.
- Applying the bootstrap module of the adapter (`bootstrap/gcp`): it deploys the
  Sandcastle instance into their cloud. Sandcastle never manages its own
  infrastructure.
- Approving the first config (`sandcastle approve-config <id>`).
- Approving the first IaC (`sandcastle approve <id>`): code that deploys with
  deployer rights runs only after a human approved that content.

An approver may be an account outside `allow`. MCP has no approval tool: an
agent holding a human's token must not approve by any route.

## 3. Ask the human, in this order

Ask for the next step only when the one before is done, and say what you need
back. Each step's answer is the input of the next.

1. **Cloud account and billing**: ask for the project (name, number, region),
   for confirmation that billing is on, and for the instance's prefix (2 to 21
   characters of `a-z`, `0-9`, `-`). They give the instance's URL before it
   exists: `https://<prefix>-serve-<project number>.<region>.run.app`.
2. **Create and install the GitHub App**: ask them to run, in the directory
   that holds `bootstrap/gcp`,
   `sandcastle create-app --url <url> --name <name> --bootstrap bootstrap/gcp`
   (with `--org <login>` when an organisation owns the repositories), which
   hands GitHub the App's manifest, and to install the App on every repository
   in `repos` and on the control repository. It writes the variables `github_*`
   of `bootstrap/gcp`, which the bootstrap reads by itself; `--data <dir>`
   writes the local adapter's secret area instead. The App's repository
   permissions: `contents: write` (the merge of a PR whose roots are applied),
   `issues: write` (its replies, and the issue that lists the drift of the
   roots, opened, edited and pinned), `pull_requests: read` and
   `statuses: write` (the drift status on a commit).
3. **Choose approvers**: ask them to choose the GitHub accounts that approve:
   the bootstrap's variable `approvers`, the instance's `SANDCASTLE_APPROVERS`;
   ask which accounts besides yours belong in `allow`.
4. **Apply the bootstrap**: ask them to apply `bootstrap/gcp` (or the
   adapter's) in its two steps, with the released image copied between them
   (the [install guide](https://github.com/umum-ai/sandcastle/blob/v0.1.2/docs/guide/install.md) has the commands), giving
   it the project, region and prefix, the control repository and the config's
   path in it, the approvers, the ids of the secrets the stacks need as
   `env_secrets`, those the builds need as `build_secrets` (each made by them
   before the first apply, with an enabled version), the shared states
   the stacks read as `read_state` and the long-lived roots' states as
   `root_states`; to grant its output `roots_account` what those roots manage;
   then to give you the outputs `public_url`, which must be the URL of step 1,
   and `runtime_account`.
5. **Approve the first config**: once the config is on the control
   repository's default branch, a reconciler pass (every 5 minutes, or on
   demand) shows it as pending. Read it with `sandcastle config` (it works while
   no config is approved; its `problems` must be empty), give the approver its
   `id` and `link`, and ask them to run `sandcastle approve-config <id>`. Until
   then every staging command is refused `no_config`.
6. **Approve the first IaC**: create a smoke staging
   (`create_staging` with no overrides, or `sandcastle create smoke`) and wait.
   It ends `awaiting_approval` with `approval: {id, components}`: give the
   approver the id and each component's `diff_url`, and ask them to run
   `sandcastle approve <id>` (or comment `sandcastle approve <id>`). The same
   seq then goes on: wait for it again until `ready`, test the `urls`, then
   `destroy_staging smoke`. After this, any later change of the stack or a
   module needs one more approval; service code does not.

Failures at the smoke staging are yours to fix: read `error.step` and its
excerpt (the `use-sandcastle` skill lists each kind), push the fix, create again.
