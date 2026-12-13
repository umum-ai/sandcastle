# Run Sandcastle on one Docker host

Use a dedicated Linux host for a trial or a trusted team. The service, builds
and infrastructure runs share one account with access to Docker and the
instance's credentials. The example stack publishes container ports on the
host. Restrict network access to the host before you start. Read the
[security model](../concepts/security.md) before you let others deploy.

This setup uses real GitHub repositories. It needs no Google Cloud project
or cloud bootstrap. If you only need to use someone else's instance,
[create a staging](../tutorials/first-staging.md) instead.

## Prepare the host

[Install the CLI and unpack the archive](../introduction/install.md) on the host.
Run the commands below as the service account from the extracted directory.
You need a mounted `/proc`, a local Docker daemon, the standalone `buildx`
executable, OpenTofu, `openssl`, `curl` and a browser that can reach the
CLI's loopback listener. Check the tools under the account that will run
the service.

```sh
docker version
buildx version
tofu version
```

Check for both client and server versions in the first response. If only
`docker buildx` works, put the standalone executable on `PATH` as `buildx`.
The example uses Buildx 0.39.1 and OpenTofu 1.13.11. Keep the CLI, builder
and OpenTofu provider on the same Docker daemon.

## Prepare the repositories

If you have a [Docker stack](stack.md) and a [config](../reference/configuration.md),
use your own repository names and inputs throughout. Otherwise create four
GitHub repositories under one owner. Replace `acme` with that owner's login.
Keep the checkouts beside the extracted archive as `../infra`, `../hello`,
`../site` and `../web`.

| Repository | Contents in the archive | Purpose |
|---|---|---|
| `acme/infra` | [demo/repos/demo/infra/main](../../demo/repos/demo/infra/main) | Docker stack, local module and provider lock file |
| `acme/hello` | [demo/repos/demo/hello/main](../../demo/repos/demo/hello/main) | Service and migration |
| `acme/site` | [demo/repos/demo/site/main](../../demo/repos/demo/site/main) | Static files |
| `acme/web` | [demo/repos/demo/hello/main](../../demo/repos/demo/hello/main) plus [demo/repos/demo/web/main/deploy](../../demo/repos/demo/web/main/deploy) | Second service with its own infrastructure module |

For each empty checkout, copy the contents shown, including hidden files.
For `web`, use the same service code as `hello` and add the `deploy` directory
at the repository root. This keeps the trial independent of a private package
server.

```sh
cp -R demo/repos/demo/infra/main/. ../infra/
cp -R demo/repos/demo/hello/main/. ../hello/
cp -R demo/repos/demo/site/main/. ../site/
cp -R demo/repos/demo/hello/main/. ../web/
cp -R demo/repos/demo/web/main/deploy ../web/
```

Commit and push each checkout to its default branch. Verify that GitHub
shows `stack/.terraform.lock.hcl` in `infra` and `deploy/main.tf` in `web`.

## Create and install the GitHub App

Choose a private directory outside your repositories. Here the service
account owns `/srv/sandcastle` and can write there. Keep the data directory
across restarts and upgrades.

For this example the CLI and browser run on the host. The instance URL
`http://127.0.0.1:8080` works for local access. GitHub cannot deliver
webhooks to that address. For commands by comment, pull request events
or remote access, set up an HTTPS reverse proxy to the same listener and
use its public URL throughout, including when creating the App. Also use
the proxy if GitHub rejects the loopback webhook address.

```sh
umask 077
mkdir -m 700 /srv/sandcastle/data
export SANDCASTLE_URL=http://127.0.0.1:8080
sandcastle create-app --url "$SANDCASTLE_URL" --name acme-local-sandcastle --org acme --data /srv/sandcastle/data
```

Review the requested permissions before confirming. The App can write
contents, issues and commit statuses, and read pull requests.

Choose a unique App name and omit `--org acme` for a personal account.
Open the printed local URL, confirm creation on GitHub and install the App
on all four repositories using the installation link. Save the printed
`github` settings. Leave the four credential files in the data directory,
readable only by the owner. If creation failed after GitHub issued the
credentials, follow the CLI's recovery instructions before trying again.

## Choose approvers and configure the instance

Choose people who may approve configs and infrastructure. Use their GitHub
logins for `SANDCASTLE_APPROVERS` when you start the service. To run the
trial yourself, include your login there and in the config's `allow` list.
Keep agents out of the approver list.

The example needs an OCI registry for static files. Use a dedicated
container and volume. Enable deletion so Sandcastle can remove assets
after a staging ends.

```sh
docker run -d --name sandcastle-registry \
  -e REGISTRY_STORAGE_DELETE_ENABLED=true \
  -v sandcastle-registry:/var/lib/registry \
  -p 127.0.0.1:5000:5000 registry:3.0.0
curl -fsS http://127.0.0.1:5000/v2/
```

Expect HTTP 200. If the registry doesn't answer, check
`docker logs sandcastle-registry` and the host port. Keep this unauthenticated
registry on loopback. The `registry_container` setting lets Sandcastle
stop it briefly to reclaim disk space.

Create a random disposable secret. The example site exposes the first
12 hexadecimal digits of its SHA-256 hash on `/proof.html`.

```sh
printf 'demo-secret=%s\n' "$(openssl rand -hex 16)" > /srv/sandcastle/secrets.env
```

This trial explicitly selects local Buildx. To use the product default,
[configure GitHub Actions](image-builders.md) instead.

Write `/srv/sandcastle/settings.yaml`. Replace the entire `github` section
with the one the CLI printed and adjust `public_url` and `control.repo`.
The relative `env_file` path starts at the directory containing this file.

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
    env_file: secrets.env
public_url: http://127.0.0.1:8080
github:
  url: https://api.github.com
  web: https://github.com
  client_id: Iv23liExample
  bot: acme-local-sandcastle[bot]
control: {repo: acme/infra, path: sandcastle.yaml}
```

## Prepare the project config

Save this example as `../infra/sandcastle.yaml`. Replace the login and
repository owner. Keep `TF_VAR_instance` identical to `cloud.local.instance`
so Sandcastle can identify this instance's containers.

```yaml
version: 1
allow: [alice]
repos: [acme/infra, acme/hello, acme/web, acme/site]
stack: {repo: acme/infra, path: stack}
env: {TF_VAR_instance: acme, TF_VAR_host: 127.0.0.1}
env_secrets: {TF_VAR_demo_secret: demo-secret}
services:
  hello: {repo: acme/hello, build: {}}
  web: {repo: acme/web, module: deploy, build: {}}
  site:
    repo: acme/site
    build: {target: assets, output: assets, args: {STAGING: "{name}"}}
```

Validate the edited file against both repositories that contain infrastructure
code. Change the names after `--checkout` to match your config.

```sh
sandcastle validate --config ../infra/sandcastle.yaml --checkout acme/infra=../infra --checkout acme/web=../web
```

A successful check reports the stack and the web module, then `no problems`.
If either checkout is missing, point to its repository root. Resolve every
problem before merging `sandcastle.yaml` to the default branch of `infra`.
Validation runs offline. The service checks access to `demo-secret` later.

## Start the service and approve the config

Substitute your approvers' logins and start one service for this data directory.

```sh
export SANDCASTLE_APPROVERS="alice bob"
export SANDCASTLE_SKILLS_DIR="$PWD/skills"
sandcastle serve --settings /srv/sandcastle/settings.yaml --listen 127.0.0.1:8080
```

Leave it running. The skills directory lets [MCP clients](../reference/mcp.md)
read the two bundled skills at the instance's `/mcp` endpoint. If startup fails, check
the settings path, App files and permissions. A service manager that stops
the entire process group can also interrupt active deployments.

In a second terminal on the host, use the same URL and sign in as an
approver. Follow the browser link printed by `login`.

```sh
export SANDCASTLE_URL=http://127.0.0.1:8080
curl -fsS "$SANDCASTLE_URL/v1/health"
sandcastle login
sandcastle config
```

Health should report `ok` and your version. The service reads the control
repository at startup, then every five minutes by default. If `pending` stays
empty, check the server output, App installation and `control` settings.
Read the linked config at the reported commit. Check `allow`, repositories,
secret names and build instructions. Resolve every entry in `pending.problems`
before approving. Replace `<id>` with `pending.id`.

```sh
sandcastle approve-config "<id>"
sandcastle config
```

Check that `current.id` matches before creating a staging.

## Approve the first infrastructure change

As a user in `allow`, [create your first staging](../tutorials/first-staging.md).
On a new instance, `sandcastle wait` exits **1** at `awaiting_approval`.
An approver should review each directory at the commit in its comparison
link, even if the comparison is empty. Include `stack`, `modules/notice` and
the web service's `deploy` directory. If you trust the code, substitute the
staging's `approval.id` for `<id>`.

```sh
sandcastle approve "<id>"
```

Continue the tutorial with the same request. At `ready`, open the URLs on
the Docker host. Expect the service pages to show their commit SHAs and
the site to show your staging name. Destroy the staging when you finish.
For a failed run, inspect the [result and logs](../reference/results.md)
before retrying. See [operations](operations.md) to remove the instance.
