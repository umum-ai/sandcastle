# Install Sandcastle on Google Cloud

Use this guide to run Sandcastle in a Google Cloud project you administer.
You will install a GitHub App, deploy the service and authorize a test staging.
If your team already runs an instance, [create a staging](../tutorials/first-staging.md)
instead.

## Before you start

[Install the CLI and unpack the archive](install-cli.md). Work from the
extracted directory in one shell. You also need `gcloud`, OpenTofu 1.13 or
later (`tofu`), `crane`, `openssl`, `curl` and a browser on the same machine.
A human operator handles the six steps below. An agent can prepare the
stack, config and pull requests while you set up the instance.

For a trial, create three GitHub repositories in one organization or personal
account. Replace `acme` throughout with its login. Push each directory's
**contents**, including hidden lock files, to the root of the corresponding
default branch. Keep a checkout of `acme/infra` in `../infra` beside the
extracted directory.

| Repository | Contents in the archive | Purpose |
|---|---|---|
| `acme/infra` | [demo/repos/demo/infra-gcp/main](../../demo/repos/demo/infra-gcp/main) | The stack and its module. You will add the config here. |
| `acme/hello` | [demo/repos/demo/hello/main](../../demo/repos/demo/hello/main) | A service image and its migration |
| `acme/site` | [demo/repos/demo/site/main](../../demo/repos/demo/site/main) | A static site built from files |

**The example makes both services public.** The site displays part of a
secret's hash at `/proof.html` and the first shared state's `greeting` at
`/shared.html` if you add a shared state. Use a fresh random demo secret and
leave shared states out of the trial. For your own repositories, review the
[stack contract](stack.md) and [security model](../concepts/security.md)
before you grant access.

## 1. Set up cloud billing

Choose a project with billing enabled where you have owner access. The
bootstrap creates billable resources. Choose a unique prefix of 2–21 lowercase
letters, digits or hyphens, starting with a letter. Keep these values for the
bootstrap and the config.

```sh
PROJECT=acme-staging
REGION=europe-west1
PREFIX=sandcastle
gcloud auth login
gcloud auth application-default login
NUMBER=$(gcloud projects describe "$PROJECT" --format='value(projectNumber)')
echo "$NUMBER"
```

Stop if the last line is empty. Check your project ID and signed-in account.
The project **number**, region and prefix determine the service URL in advance.

```sh
export SANDCASTLE_URL="https://${PREFIX}-serve-${NUMBER}.${REGION}.run.app"
echo "$SANDCASTLE_URL"
```

## 2. Create and install the GitHub App

The App requests write access to contents, issues and commit statuses,
and read access to pull requests. Limit installation to the repositories
you want Sandcastle to manage.

Choose a unique App name. Replace `acme` with your organization or omit
`--org acme` if you own the repositories personally.

```sh
sandcastle create-app --url "$SANDCASTLE_URL" --name acme-staging-sandcastle --org acme --bootstrap bootstrap/gcp
```

Open the local URL the command prints, sign in as the owner and confirm the
App on GitHub. The CLI saves the private key and other credentials in
`bootstrap/gcp/github-app.auto.tfvars.json`. Keep it private and out of Git.
If GitHub created the App but the command failed to save its credentials,
follow the error message to delete that incomplete App before retrying.

Follow the installation link in the terminal. Give the App access to the
control repository and all repositories in the config. For this example,
select all three above. Google Cloud needs one installation covering all the
repositories in `repos`.

## 3. Choose approvers

Choose at least one person you trust to approve configs and infrastructure
code. Put their GitHub logins in `approvers` below. Separately choose who
can create, read and destroy stagings. Those logins belong in `allow` in
the config. To complete the trial alone, put your login in both lists.

## 4. Apply the bootstrap

The bootstrap grants access to existing secrets. Create the example's
`demo-secret` before the first apply. Its **latest** version must be enabled.
If that name already exists, change it in the command, bootstrap and config.

```sh
gcloud services enable secretmanager.googleapis.com --project="$PROJECT"
openssl rand -hex 16 |
  gcloud secrets create demo-secret --project="$PROJECT" --replication-policy=automatic --data-file=-
```

[Configure GitHub Actions](image-builders.md) for public service images.
Use an organization for the workflow and GHCR package. Set the workflow
variable `SANDCASTLE_SOURCES` to `{"acme/hello":[]}` for the example.
Add the guide's `github_actions` block to your variables file. For a
private service or a trial without Actions, explicitly add
`image_builder = "gcp_cloud_build"` instead. Cloud Build can incur charges.
The example site's asset export uses Cloud Build in either case.

Write `bootstrap/gcp/instance.auto.tfvars` with your values from steps 1–3.

```hcl
project      = "acme-staging"
region       = "europe-west1"
prefix       = "sandcastle"
control_repo = "acme/infra"
control_path = "sandcastle.yaml"
approvers    = "alice bob"
env_secrets  = ["demo-secret"]
```

For your own stack, omit `env_secrets` if unused. Grant only the
`build_secrets`, `read_state` and `root_states` you need. See
`bootstrap/gcp/variables.tf` for their formats. Unless you configure a
backend, OpenTofu saves state here too. It contains the App's private key.
Restrict access and keep a secure backup for upgrades and removal.

Start with no `image` set. Review the plan before confirming each apply.

```sh
tofu -chdir=bootstrap/gcp init
tofu -chdir=bootstrap/gcp apply
tofu -chdir=bootstrap/gcp output -raw public_url
```

The first apply creates the registry, buckets, identities and secrets.
The service and jobs come later. If the URL differs from `SANDCASTLE_URL`,
stop and check the project, region and prefix. If you created the App for
the wrong URL, delete that App, move its credentials file aside securely and
repeat step 2 with the correct URL. Apply the corrected variables again.

Copy the Linux amd64 image for your release into Artifact Registry. Use
the version printed by the CLI without the tag's `v` prefix.

```sh
VERSION=$(sandcastle --version | awk '{print $2}')
gcloud auth configure-docker "$REGION-docker.pkg.dev"
REPOSITORY=$(tofu -chdir=bootstrap/gcp output -raw instance_repository)
SOURCE=ghcr.io/umum-ai/sandcastle
DIGEST=$(crane digest --platform linux/amd64 "$SOURCE:$VERSION")
crane copy "$SOURCE@$DIGEST" "$REPOSITORY/sandcastle:$VERSION"
crane digest "$REPOSITORY/sandcastle:$VERSION"
echo "$DIGEST"
```

The last two commands should print the same `sha256:` digest. If they
differ or the copy fails, check the version and registry credentials before
continuing. Save the digest so later applies keep the same image.

```sh
printf 'image = "%s/sandcastle@%s"\n' "$REPOSITORY" "$DIGEST" > bootstrap/gcp/image.auto.tfvars
tofu -chdir=bootstrap/gcp apply
curl -fsS "$SANDCASTLE_URL/v1/health"
```

Expect JSON with `"status":"ok"` and the installed version. If the service
doesn't answer, check the apply output and the Cloud Run revision logs
before you try to log in.

## 5. Approve the first config

For the example, copy [sandcastle.yaml](../reference/sandcastle.yaml) to
the checkout of the control repository. Keep an existing config if you
already have one.

```sh
cp -i docs/reference/sandcastle.yaml ../infra/sandcastle.yaml
tofu -chdir=bootstrap/gcp output -raw runtime_account
```

Edit **`../infra/sandcastle.yaml`**. Set `allow`, replace every `acme/`
repository name and set `TF_VAR_project`, `TF_VAR_region` and
`TF_VAR_instance` to your project ID, region and prefix. Set
`TF_VAR_service_account` to the email you just printed. Check the edited
file against the actual checkout, using the same repository name as
`stack.repo`.

```sh
sandcastle validate --config ../infra/sandcastle.yaml --checkout acme/infra=../infra
```

Expect `no problems` and exit code 0. Fix every reported problem first.
If a service has a `module`, add a `--checkout` for its repository too.
This offline check cannot verify GitHub installations or cloud access.

Merge the edited config at `control_path` on the control repository's
default branch. Sign in as an approver and open the URL printed by
`login` in your browser.

```sh
sandcastle login
sandcastle config
```

Sandcastle checks the branch every five minutes. If `pending` stays
empty, check the App installation, repository and path. Follow the link
in `pending` and verify the exact commit, permissions and [config
values](../reference/configuration.md). Resolve any `problems` before
you continue. For an inaccessible secret, check its name, the state of its
latest version and the bootstrap grant.

Replace `<id>` with `pending.id`.

```sh
sandcastle approve-config "<id>"
sandcastle config
```

Check that `current.id` matches. If approval fails despite an empty problem
list, verify that one App installation covers every repository in `repos`.
Until approval, staging requests return `no_config`.

## 6. Approve the first infrastructure change

As a user in `allow`, follow [Create your first staging](../tutorials/first-staging.md).
On a fresh installation, expect `sandcastle wait` to exit **1** with
`awaiting_approval`. Check the status before acting on a nonzero exit code.

As an approver, inspect every directory in `approval.components`, including
the stack's `modules/run`. A first comparison against the default branch can
be empty. Open the actual files at the commit in the link. Only if you trust
the code, use the staging's `approval.id` in place of `<id>`.

```sh
sandcastle approve "<id>"
```

The same request resumes. Finish the tutorial to check both URLs and destroy
the staging. If it fails, use the [result and logs](../reference/results.md)
to identify the step. Destroying a staging leaves the instance running.
See [operations](operations.md) for costs and removal.
