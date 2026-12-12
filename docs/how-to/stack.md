# Write a staging stack

A stack is the OpenTofu or Terraform root module that deploys one staging.
For each deployment, Sandcastle supplies the staging name, build results
and commit SHAs.

Start with a checkout of the repository that will hold your stack, a
[project config](../reference/configuration.md) and a Dockerfile for
each service. For a complete example, open the
[Cloud Run stack](../../demo/repos/demo/infra-gcp/main/stack/main.tf)
and its [local module](../../demo/repos/demo/infra-gcp/main/modules/run/main.tf),
or the [local Docker stack](../../demo/repos/demo/infra/main/stack/main.tf).

The Google Cloud example deploys two public services. One displays the first
12 hexadecimal digits of a secret's SHA-256 digest and, if configured, a
shared state's `greeting` output. Use a disposable random secret and public
test data. Remove these pages and their probes before adapting the example
to real data. The example passes each site file through a separate Cloud Run
environment variable. Use it for small test files only.

## 1. Connect the stack to the services

In your config, set `stack.repo` to the repository and `stack.path` to
the directory that contains the root module. List every repository in
`repos`. This fragment uses a service called `hello` and a static `site`.

```yaml
repos: [acme/infra, acme/hello, acme/site]
stack: {repo: acme/infra, path: stack}
services:
  hello: {repo: acme/hello, build: {}}
  site:
    repo: acme/site
    build: {target: assets, output: assets, args: {STAGING: "{name}"}}
```

For a static site, export a stage that contains only the files to serve.
For example, if the `build` stage writes the site to `/out`, end the
[Dockerfile](../../demo/repos/demo/site/main/Dockerfile) with this stage.

```dockerfile
FROM scratch AS assets
COPY --from=build /out/ /
```

Sandcastle builds the selected stage and stores its files as an OCI
artifact. A local instance needs a [registry](../reference/configuration.md#the-local-adapter)
to use this feature.

## 2. Declare all four inputs

Add these variables in the stack directory, even when the project only
builds images. Keep the declarations in ordinary module files. The offline
check ignores declarations in tests and override files.

```hcl
variable "name"   { type = string }
variable "images" { type = map(string) }
variable "refs"   { type = map(string) }
variable "assets" {
  type    = map(string)
  default = {}
}
```

- `var.name` identifies this staging. Names start with a lowercase letter
  and contain 2–29 lowercase ASCII letters, digits or hyphens.
- `var.images.hello` is the complete registry reference by digest for
  [remote builds](image-builders.md) or the Docker image ID for Buildx.
- `var.refs.hello` is the resolved commit SHA. The map includes **every**
  service. Pass the SHA to the service at runtime so that it can report
  which revision is running. Sandcastle does not inject it into the build.
- `var.assets.site` is a temporary directory containing the extracted site.
  Read it during the apply. Copy the files to a staging bucket or package
  them for the web server, as the Cloud Run example does. A deployed service
  cannot rely on the directory surviving the run.

Supply any additional variables through the config. For example, this
fragment gives the stack a Google Cloud project, region, instance prefix,
runtime account and a secret.

```yaml
env:
  TF_VAR_instance: sandcastle
  TF_VAR_project: acme-staging
  TF_VAR_region: europe-west1
  TF_VAR_service_account: sandcastle-runtime@acme-staging.iam.gserviceaccount.com
env_secrets:
  TF_VAR_demo_secret: demo-secret
```

Declare the corresponding variables in the module, including
`variable "instance" { type = string }`. Get the actual service account
from the `runtime_account` bootstrap output. Mark secret inputs
`sensitive = true` and give only their secret names in `env_secrets`.
Keep `env` free of credentials. See the
[allowed secret keys](../reference/configuration.md#variables-secrets-and-shared-state).

### Read shared outputs if needed

Add a source such as `read_state: ["gs://acme-tf-state/foundation"]` to
the config and allow it in the instance settings. Sandcastle reads these
states in list order and gives the stack a local snapshot of each one's
outputs. The stack can use an output such as a network ID without managing
the network itself.

```hcl
variable "read_state" {
  type    = list(string)
  default = []
}

data "terraform_remote_state" "foundation" {
  count   = length(var.read_state) > 0 ? 1 : 0
  backend = "local"
  config  = { path = var.read_state[0] }
}
```

Here the first source supplies
`data.terraform_remote_state.foundation[0].outputs`. Guard references to
that value too if the list can be empty.

## 3. Make resources safe to remove

Give each staging its own resources, including databases, buckets and DNS
records. Include the staging name in each resource name. Include the
instance name as well when instances share a project or Docker host. For
example, set these attributes on a Cloud Run service.

```hcl
name                = "${var.instance}-${var.name}-hello"
labels              = { sandcastle = var.name, "sandcastle-instance" = var.instance }
deletion_protection = false
```

Use the same two labels wherever the provider supports them. Set
`var.instance` to the bootstrap prefix or `cloud.local.instance`.
Sandcastle uses both labels to find Cloud Run services and jobs or Docker
containers after an interruption or destroy. They also help you locate
other leftover resources yourself. For disposable buckets, set
`force_destroy = true` so contents cannot block cleanup.

Leave out the stack backend. Sandcastle manages a separate state for each
staging. Wire one service's URL into another's runtime environment in the
stack so updates follow the deployed resources.

On Google Cloud the bootstrap's `deployer_account` can manage Cloud Run
services and jobs and assign the `runtime_account`. If the stack also
provisions a database or DNS record, grant the deployer the extra
permissions it needs for creation, updates and deletion.

### Choose module sources

Use a literal string for each module's `source`. Expressions and template
sequences are invalid. Choose one of these forms.

- **Same repository.** Use a relative path such as `../modules/run`.
  Every directory traversed must exist inside the repository. Keep symbolic
  links out of the directories and their contents.
- **Service repository.** Set `module: deploy` on a service named `web`
  and call `source = "../svc/web"` directly from the stack directory.
  Sandcastle puts the service's `deploy` directory there at the service's
  selected commit. Reserve that path for the service. Its name must be a
  single path component.
- **Other GitHub repository.** Add the repository to `repos` and pin a
  commit, for example
  `git::https://github.com/acme/modules.git//db?ref=<40 hex digits>`.
  The shorthand `github.com/acme/modules//db?ref=<40 hex digits>` also
  works. Omit `//db` for the repository root. Use only the full commit
  SHA as the `ref` and omit other query parameters. Module sources inside
  test runs must be local.

Keep files that the stack reads inside the stack or its module directories.
Sandcastle packages those directories and follows module calls recursively.
Files elsewhere in the repository may be missing at apply time.
[Infrastructure approval](../concepts/security.md) covers the selected
files and module calls, including pinned remote code. A module change
can require fresh approval even if the stack file stays the same.
A service code change outside those directories keeps the existing trust.

## 4. Report URLs and check readiness

Declare an output named `sandcastle`. This excerpt uses the `hello` module
and migration job from the Cloud Run example.

```hcl
output "sandcastle" {
  value = {
    urls    = { hello = module.hello.uri }
    migrate = [google_cloud_run_v2_job.hello_migrate.name]
    probes = [{
      url      = "${module.hello.uri}/"
      status   = [200]
      contains = var.refs.hello
      timeout  = "60s"
    }]
  }
}
```

- `urls` maps names to addresses for the caller.
- `migrate` lists job names in execution order. Sandcastle runs the jobs
  after the apply and stops at the first failure. Omit it for no migrations.
- `probes` lists HTTP checks in execution order after migrations. Provide
  at least one probe if you need to establish readiness. Omitting this list
  skips the checks.

Each probe needs a string `url`. The GET response must match a status in
`status` (default `[200]`) and include the optional `contains` substring
in its body. Matching the commit SHA prevents an old revision from passing
the check. Sandcastle records response bodies, so keep secrets out of
probe endpoints.

The default deadline is `60s` per probe. Each request gets at most ten
seconds or the remaining time, whichever is shorter. After a failed
attempt Sandcastle waits up to one second before trying again.
If a probe times out, check its last status and body in the
[staging result](../reference/results.md).

### Add a migration job if needed

Have the stack create the job and leave it stopped. Set both staging
labels. Sandcastle refuses to run a job without them. Make the migration
safe to repeat because it runs after every successful apply and may run
again during recovery. Use a migration history table to skip completed
changes and a lock to prevent concurrent writers.

- On Docker, use a `docker_container` with `start = false` and
  `must_run = false`. Return its name.
- On Google Cloud, use a `google_cloud_run_v2_job` in the instance's
  project and region. Return its short name. Set `max_retries = 0` to
  prevent Cloud Run from retrying a failed task.

If the job exits unsuccessfully, look for its output link at `migrate`.
On Google Cloud, avoid editing a job during deployment. Sandcastle checks
the job again just before starting it and refuses a changed job. A change
at the instant of launch can still take effect. If the check immediately
after launch detects a change or cannot read the job, Sandcastle waits
for that execution to finish and fails the staging at `migrate` without
its output. Check who else manages the job before retrying.

## 5. Check the edited config and stack together

Run this from the root of your `acme/infra` checkout with the **edited**
`sandcastle.yaml` beside `stack/`. Substitute your exact `stack.repo`
value. If a service has a `module`, add another `--checkout` for that
repository, for example `--checkout acme/web=../web`.

```sh
sandcastle validate --config ./sandcastle.yaml --checkout acme/infra=.
```

Expect exit code 0 and a final line of `no problems`. On exit 1, fix the
reported file, checkout path or module source and rerun the command.
Validation checks config values, local module paths, remote source syntax
and the names of the four variables and output. It runs offline. It cannot
confirm that a remote commit exists, test access to secrets or shared
states, or prove that the stack applies.

After review, merge the files and have an approver check the pending
config. [Create a staging](../tutorials/first-staging.md) to verify the
deployment, then destroy it to verify cleanup.
