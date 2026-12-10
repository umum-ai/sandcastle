# Writing a stack

A stack is the OpenTofu or Terraform root module that deploys one staging of
your project. It lives in a directory of one of your repositories; Sandcastle
builds the services, gives the stack what it built, applies it, runs the
migrations it names and probes the URLs it declares. You write it once, and
every staging is an apply of it under another `name`.

The complete example for Google Cloud is
[demo/repos/demo/infra-gcp/main](../../demo/repos/demo/infra-gcp/main/README.md):
one service from an image, one from static files, a migration, a secret and a
shared state. Start from its
[stack/main.tf](../../demo/repos/demo/infra-gcp/main/stack/main.tf).

## What the stack must declare

Four variables and one output, under exactly these names:

```hcl
variable "name"   { type = string }       # the staging's name
variable "images" { type = map(string) }  # service -> its built image, by digest
variable "assets" {                       # service -> a local directory of built files
  type    = map(string)
  default = {}
}
variable "refs"   { type = map(string) }  # service -> the commit SHA it was built from

output "sandcastle" {
  value = {
    urls    = { hello = google_cloud_run_v2_service.hello.uri }
    migrate = [google_cloud_run_v2_job.migrate.name]
    probes = [{
      url      = "${google_cloud_run_v2_service.hello.uri}/health"
      status   = [200]
      contains = var.refs.hello
      timeout  = "60s"
    }]
  }
}
```

- `urls` is what the caller gets back: service name to URL.
- `migrate` lists migration jobs by name, run in this order after every apply
  and before the probes. Leave it out when there are none.
- `probes` decide whether the staging is ready. Each URL is asked every second
  until it answers one of `status` (default `[200]`) with `contains` in its
  body (optional), within `timeout` (default `60s`). A service that serves its
  own commit, probed with `contains = var.refs.<service>`, proves that the new
  version answers, not the old one.

On Google Cloud `images` holds complete references
(`<repository>@sha256:…`), ready for a Cloud Run `image`; on the local adapter
the image's digest.

## Rules for the resources

- **Derive every name from `var.name`**, and from the instance's prefix when
  the project holds more than one instance. Stagings run side by side and share
  nothing: a database, a bucket or a DNS record belongs to one staging. A
  staging's name is 2 to 29 lowercase letters, digits and `-`, a letter first.
- **Label everything** the provider lets you label `sandcastle = var.name` and
  `"sandcastle-instance" = <the instance's prefix>`. By both labels
  Sandcastle finds the Cloud Run services and jobs (locally the containers) a
  broken run or a destroy left, and a migration job that lacks them when it is
  checked is refused; your other resources you find by them yourself.
- **Make it destroyable**: `deletion_protection = false` on Cloud Run services
  and jobs, `force_destroy` on buckets.
- **Declare no backend.** Sandcastle keeps each staging's state itself.
- **Wire services in the stack**, not in their images: one service's URL goes
  into another's environment here. The commit SHA is given at run time, through
  `refs`, never to a build.

What one staging runs on Google Cloud is applied by the instance's deployer
account (the output `deployer_account` of `bootstrap/gcp`). It may manage Cloud
Run services and jobs and act as the stagings' runtime account
(`runtime_account`). A stack that makes anything else (a database, a DNS
record) needs roles you grant that account yourself.

## Migrations

A migration is a job the stack declares and does not start:

- on Google Cloud a `google_cloud_run_v2_job` in the instance's project and
  region, given by its short `name`, with both labels. `max_retries = 0` makes
  a failing one run once;
- on the local adapter a `docker_container` with `start = false` and
  `must_run = false`, given by its name, with both labels.

It runs on every apply, so it must be safe to run again. A failing migration
fails the staging, with its output behind a link.

On Google Cloud leave the job alone while a staging is being made. Sandcastle
checks it right before its start and refuses one that was changed since it was
first read. It cannot stop a change in the very moment of the start: Cloud Run
then runs the job as it is. Sandcastle looks again right after the start, and
if the job changed, or cannot be read, it waits for that run to end and fails
the staging at `migrate`, without the run's output. Create the staging again
once nobody else changes the job.

## Static files

A service that ships files instead of a server is built as an asset bundle: a
Dockerfile stage that holds only the files,

```dockerfile
FROM scratch AS assets
COPY --from=build /out/ /
```

and `target: assets, output: assets` in its `build`
([configuration](configuration.md)). The stack then reads the directory
`var.assets["<service>"]`. The example passes the files to a small web server
on Cloud Run; a bucket works as well.

## Values from the config

The config gives the stack its remaining variables:

```yaml
env:
  TF_VAR_instance: sc-acme
  TF_VAR_project: acme-staging
  TF_VAR_region: europe-west1
  TF_VAR_service_account: sc-acme-runtime@acme-staging.iam.gserviceaccount.com
env_secrets:
  TF_VAR_demo_secret: demo-secret
read_state: ["gs://acme-tf-state/foundation"]
```

- `env` is visible to everyone who may use the instance. Never put a secret
  there.
- `env_secrets` maps a variable to the *name* of a secret the instance
  reaches. Declare the variable `sensitive = true`.
- `read_state` lists long-lived states whose outputs the stack may read, such
  as a shared network's. Declare `variable "read_state"` (a `list(string)`,
  default `[]`) and read the local copy Sandcastle makes of the outputs:

  ```hcl
  data "terraform_remote_state" "foundation" {
    backend = "local"
    config  = { path = var.read_state[0] }
  }
  ```

Only `TF_VAR_*` and a closed list of provider credentials reach the run
([configuration](configuration.md)).

## Modules

The stack may call modules of its own repository by a relative path
(`../modules/run`). Two more kinds are accepted:

- a service's own module: set `module: deploy` on the service in the config and
  call it as `source = "../svc/<service>"`. It comes from the service's
  repository, at the commit the staging uses;
- a module of another GitHub repository listed in `repos`, pinned to a full
  commit:
  `git::https://github.com/acme/modules.git//db?ref=<40 hex digits>`.

A `source` is a plain string, never an expression, and nothing in a module may
be a symbolic link. The stack sees only its own directory and the modules it
calls: a file read from elsewhere in the repository is missing at the apply.
The full rules are in [trust](../trust.md#what-the-check-refuses).

An approver approves the exact content of the stack with its modules once; any
change of it waits for a new approval, a change of service code does not
([security](security.md)).

## Check it before you push

```sh
sandcastle validate --config sandcastle.yaml --checkout acme/infra=../infra
```

Give `--checkout` again for each repository of a service that has a `module`.
It needs no instance and no network, and reports every problem of the config,
the modules and the four variables and the output. It runs nothing: whether
the stack applies shows at the first [smoke staging](install.md).

On failures of a real staging, see [commands and the result
format](commands.md).
