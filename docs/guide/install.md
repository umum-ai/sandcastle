# Install guide

How a person installs Sandcastle on Google Cloud and gets a first staging.
Six steps, in this order: each takes what the one before gave. An agent can do
the repository work beside you
([skills/adopt-sandcastle](../../skills/adopt-sandcastle/SKILL.md)); these six
are yours. To run everything on one machine instead, see [the
end](#on-one-machine).

You need `gcloud`, OpenTofu 1.13 or later (`tofu`), `crane`, and from the
[release](https://github.com/umum-ai/sandcastle/releases) you install:

- the `sandcastle` binary for your machine: `sandcastle-aarch64-apple-darwin`
  for macOS, `sandcastle-x86_64-unknown-linux-musl` or
  `sandcastle-aarch64-unknown-linux-musl` for Linux;
- `sandcastle-docs.tar.gz`: these documents, `bootstrap/gcp` and the example
  stack;
- `SHA256SUMS`, the checksums of the others.

Check what you downloaded, put the binary, made executable, on your `PATH` as
`sandcastle` (here in `~/.local/bin`) and unpack the archive. On macOS,
`shasum -a 256` does what `sha256sum` does here. Replace what stands in `<…>`,
here and below:

```sh
sha256sum --ignore-missing -c SHA256SUMS
chmod +x <binary>
mkdir -p ~/.local/bin
mv <binary> ~/.local/bin/sandcastle
export PATH="$HOME/.local/bin:$PATH"
tar -xzf sandcastle-docs.tar.gz
cd sandcastle-<version>
sandcastle --version
```

The `export` holds for this terminal: put the same line in your shell's profile
if a new one does not find `sandcastle`.

Keep the unpacked directory: the commands below run in it, and you apply
`bootstrap/gcp` from it.

You also need the repositories a staging is made of, on GitHub, before the App
is installed on them. For your own project they are there already: write its
[stack](stack.md) and its [config](configuration.md). To try Sandcastle first
with the example this guide goes through, make three repositories in one account
or organisation, `acme` below, and push each directory's contents, hidden files
too, to the root of the default branch:

| Repository | Contents | What it is |
|---|---|---|
| `acme/infra` | [demo/repos/demo/infra-gcp/main](../../demo/repos/demo/infra-gcp/main) | the stack; the config joins it in step 5 |
| `acme/hello` | [demo/repos/demo/hello/main](../../demo/repos/demo/hello/main) | a service built as an image |
| `acme/site` | [demo/repos/demo/site/main](../../demo/repos/demo/site/main) | a static site |

## 1. Cloud account and billing

Choose a project with billing on, in which you are an owner, a region and a
prefix: 2 to 21 characters of `a-z`, `0-9` and `-`, starting with a letter. Every
name the install creates starts with the prefix.

```sh
gcloud auth login
gcloud auth application-default login
gcloud projects describe <project> --format='value(projectNumber)'
```

The last command prints the project's number. With it you know the address of
your instance before it exists:

```text
https://<prefix>-serve-<project number>.<region>.run.app
```

```sh
export SANDCASTLE_URL=https://<prefix>-serve-<project number>.<region>.run.app
```

## 2. Create and install the GitHub App

Sandcastle acts on GitHub as an App of your own. This command creates it and
keeps its keys:

```sh
sandcastle create-app --url "$SANDCASTLE_URL" --name <name> --org <login> --bootstrap bootstrap/gcp
```

`--org` is the organisation that owns your repositories; leave it out when they
are your own account's. Open the address the command prints, go on to GitHub and
confirm. The command then writes `bootstrap/gcp/github-app.auto.tfvars.json`,
which only you can read: it holds the App's private key, so never commit or send
it. Nothing has to be copied by hand.

Open the installation page the command names at its end and install the App on
every repository Sandcastle is to read and on the control repository, the one
that will hold the [config](configuration.md): for the example `acme/infra`,
which is both, `acme/hello` and `acme/site`. All of them belong to the one
account or organisation: an instance on Google Cloud uses one installation.

If the command ends with an error it says what to do; a half-made App is deleted
on GitHub and the command run again.

## 3. Choose approvers

Approvers are GitHub accounts that allow infrastructure code and configs to run
([security model](security.md)). Choose at least one person. An approver needs
no other right in Sandcastle. Choose also who may create stagings: that list is
`allow` in the config, step 5.

## 4. Apply the bootstrap

`bootstrap/gcp` creates the instance in your project, in two applies with the
image copied between them.

It gives the instance access to the secrets your stack and builds need, but
makes none: each must exist in Secret Manager, with an enabled version, before
the first apply. The example's stack needs one, `demo-secret`, of any value:

```sh
gcloud services enable secretmanager.googleapis.com --project=<project>
printf '%s' "$(openssl rand -hex 16)" |
  gcloud secrets create demo-secret --project=<project> --replication-policy=automatic --data-file=-
```

Write `bootstrap/gcp/instance.auto.tfvars`:

```hcl
project      = "acme-staging"
region       = "europe-west1"
prefix       = "sandcastle"
control_repo = "acme/infra"        # holds the config
control_path = "sandcastle.yaml"   # the config's path in it
approvers    = "alice bob"
env_secrets  = ["demo-secret"]     # the secrets the config's env_secrets names
```

A secret the config names and this file does not list makes the config
impossible to approve. Leave `env_secrets` out when your stack needs none; add
`build_secrets`, `read_state` and `root_states` when it needs them:
`bootstrap/gcp/variables.tf` describes each. tofu keeps its
state, the App's key in it, in this directory unless you add a backend: keep it
as private as the key, and do not lose it.

The first apply makes everything but the service:

```sh
tofu -chdir=bootstrap/gcp init
tofu -chdir=bootstrap/gcp apply
```

Cloud Run takes an image only from your own registry, so copy the released one
there by its digest:

```sh
gcloud auth configure-docker <region>-docker.pkg.dev
REPOSITORY=$(tofu -chdir=bootstrap/gcp output -raw instance_repository)
DIGEST=$(crane digest --platform linux/amd64 ghcr.io/umum-ai/sandcastle:<version>)
crane copy "ghcr.io/umum-ai/sandcastle@$DIGEST" "$REPOSITORY/sandcastle:<version>"
```

The second apply starts the service. Put the image in a file, so that every
later apply keeps it:

```sh
echo "image = \"$REPOSITORY/sandcastle@$DIGEST\"" > bootstrap/gcp/image.auto.tfvars
tofu -chdir=bootstrap/gcp apply
curl -fsS "$SANDCASTLE_URL/v1/health"
```

The last command answers with the version you installed. When
`tofu -chdir=bootstrap/gcp output -raw public_url` differs from
`SANDCASTLE_URL`, the App was made for another address: delete it on GitHub,
remove `github-app.auto.tfvars.json` and go back to step 2.

## 5. Approve the first config

The config says who may create stagings, which repositories take part and where
your stack is. Start from [sandcastle.yaml](sandcastle.yaml), the config of the
[example stack](../../demo/repos/demo/infra-gcp/main/README.md), or write your
own ([configuration reference](configuration.md), [writing a
stack](stack.md)). In the example put your own accounts in `allow`, your
repositories' names, and under `env` the project, the region, the prefix (as
`TF_VAR_instance`) and, as `TF_VAR_service_account`, what this prints:

```sh
tofu -chdir=bootstrap/gcp output -raw runtime_account
```

Check it without an instance, giving a checkout of the stack's repository (and
of each service's that has a `module`):

```sh
sandcastle validate --config docs/guide/sandcastle.yaml --checkout acme/infra=demo/repos/demo/infra-gcp/main
```

Merge it to the default branch of the control repository, at the path you gave
as `control_path`. Sandcastle looks every
5 minutes; then, as an approver:

```sh
sandcastle login
sandcastle config
sandcastle approve-config <id>
```

`sandcastle config` shows the new config as `pending`, with its `id`, a link to
read it and its `problems`, which must be empty. Until it is approved, every
staging is refused with `no_config`.

## 6. Approve the first IaC

Create a smoke staging, as an account of `allow`:

```sh
sandcastle create smoke
sandcastle wait smoke
```

It stops at `awaiting_approval`: Sandcastle runs no infrastructure code a person
has not approved. The answer holds `approval.id` and, for each component, a link
to the code. Read it, then, as an approver:

```sh
sandcastle approve <id>
sandcastle wait smoke
```

The staging goes on and ends `ready`, with its addresses in `urls`. Open them,
then remove the staging:

```sh
sandcastle destroy smoke
sandcastle wait smoke
```

Your instance works. Next: [commands and results](commands.md),
[operations](operations.md). Agents connect over MCP at `<url>/mcp`.

## On one machine

The local adapter runs the same product on a host with Docker: stagings are
containers there, with the rights of the account that runs `sandcastle serve`.
It suits a trial or a trusted team's own host. The example above is for Google
Cloud alone; here the [stack](stack.md) deploys containers. The steps are the
same, and the fourth one is this:

1. Start a registry for asset bundles:

   ```sh
   docker run -d --name sandcastle-registry -p 127.0.0.1:5000:5000 registry:3.0.0
   ```

2. In step 2, write the App's files into the instance's data directory instead,
   which must exist, be yours and not be shared:

   ```sh
   mkdir -m 700 data
   sandcastle create-app --url <url> --name <name> --data data
   ```

   `<url>` is where the instance is reached: `https`, through a proxy of yours,
   for GitHub to deliver comments to it, or `http://127.0.0.1:8080` without
   commands by comment. The command prints the `github` lines of the settings.

3. Write the instance settings, `settings.yaml`
   ([reference](configuration.md#the-instance-settings)), with those lines, and
   start the service with `tofu` and `docker` on its `PATH`:

   ```sh
   export SANDCASTLE_APPROVERS="alice bob"
   export SANDCASTLE_SKILLS_DIR="$PWD/skills"
   sandcastle serve --settings settings.yaml --listen 127.0.0.1:8080
   ```

   Its running deploys are processes beside it: a service manager that stops
   the whole process group stops them too ([operations](operations.md)).
