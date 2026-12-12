# Operate a Sandcastle instance

Use this guide to diagnose a stalled staging, recover its state, upgrade
the instance or remove it. For a pull request that manages permanent
infrastructure, follow [the root recovery procedure](roots.md#recover-a-failed-or-interrupted-apply).
A root apply needs a different response from a staging apply.

## Check the instance and the affected run

Replace placeholders such as `<name>` before running a command.
Set `SANDCASTLE_URL` to the instance URL. Anyone who can reach the instance
can check its version. To inspect stagings, [log in](../reference/commands.md)
with a GitHub account in the approved config's `allow` list.

```sh
curl -fsS "$SANDCASTLE_URL/v1/health"
sandcastle list
sandcastle status <name>
sandcastle logs <name>
```

The first command returns the server version. If that works but the list
fails, check your login and run `sandcastle config`. An approver can log in
even before the first config takes effect. On Google Cloud, all repositories
in `repos` must belong to a single GitHub App installation. Split installations
cause `approve-config` to fail with `config_problems`.

Find the staging's sequence number (`seq`) and `status`. Each update or new
teardown takes a new number. If the staging has changed since the failure,
use `sandcastle logs <name> --seq 3` with the failed command's number.
Events show each execution start and link to the full output. Treat those
[links as credentials](../concepts/security.md).

| Status | Action |
|---|---|
| `converging` | Run `sandcastle wait <name> --seq 3` with your sequence number. A timeout exits 1 and leaves the work running. Check the events before sending a new command. |
| `superseded` in a wait result | Follow the newer sequence in `superseded_by`. |
| `awaiting_approval` | `wait` exits 1. An approver must review the components and their `diff_url` links before running `sandcastle approve <id>` with `approval.id`. Wait again on the same sequence. |
| `failed` | Read `step`, `message`, `excerpt` and `links` in the [error block](../reference/results.md). Follow [the retry procedure](#retry-a-failed-command). |
| `needs_attention` | [Inspect the state](#recover-a-staging-in-needs_attention) before taking action. |
| `ready` or `destroyed` | `wait` exits 0. Check the URLs for a create or confirm the staging is absent from the list after a destroy. |

If the request itself was refused, look up the [error code](../reference/errors.md).
If the connection dropped before you got an answer, check status first.
For commands that accept `--request-id`, retry the identical request with
the same ID if you supplied one. A new ID can start new work. The
[REST reference](../reference/rest.md) covers retries from other clients.

## Run the reconciler now

Run only **one** `serve` per Store, the persistent storage for the instance's
records. Sandcastle does not enforce this limit. Keep the Cloud Run service
at a maximum of one instance. You can run a reconciler pass alongside it.

A pass checks the control repository, resumes stalled work, requests
redelivery of failed GitHub events, publishes pending replies, queues
expired stagings for destruction and cleans up build artifacts. It can
change resources. The processes or jobs it starts can outlive the pass.

**Local host.** Use the same account, working directory, settings file and
environment as [the local service](install-local.md), including its
approvers. `serve` runs a pass on startup and then uses
`limits.expiry_interval` (default 5 minutes). To run an extra pass, use

```sh
sandcastle reconcile --settings <file>
```

Read the reported actions and errors. If the command cannot start, check
the settings path, data directory permissions and GitHub App credentials.

**Google Cloud.** Cloud Scheduler starts the reconcile job every 5 minutes.
Root operations can trigger extra passes. To start one and inspect recent
executions and service logs, run these commands from the directory
containing [the bootstrap](install-gcp.md).

```sh
PROJECT=$(tofu -chdir=bootstrap/gcp output -raw project)
REGION=$(tofu -chdir=bootstrap/gcp output -raw region)
PREFIX=$(tofu -chdir=bootstrap/gcp output -raw instance)
gcloud run jobs execute "$PREFIX-reconcile" --region "$REGION" --project "$PROJECT" --wait
gcloud run jobs executions list --job "$PREFIX-reconcile" --region "$REGION" --project "$PROJECT"
gcloud run services logs read "$PREFIX-serve" --region "$REGION" --project "$PROJECT"
```

If an execution failed, inspect that execution's logs in Cloud Run. A pass
can complete even if an individual action failed. Recheck the staging or
pull request for the outcome.

## Retry a failed command

A failed create can leave running resources. It still counts toward
`limits.stagings` and remains subject to expiry. A staging waiting for
approval can also expire. Sandcastle queues one automatic destroy per
create, on expiry or when its bound issue or pull request closes. If that
destroy fails, take action yourself.

- **Build, apply, migration or probe failure.** Fix the reported problem
  in the service, [stack](stack.md), permissions or config. Send the create
  again with the same name and the intended refs and basis. A bare
  `sandcastle create <name>` selects the default branches, which may differ
  from the failed run. A new create resets the TTL.
- **Destroy failure.** Read what remains, restore access and retry
  `sandcastle destroy <name>`. Use the new receipt's sequence number in
  `sandcastle wait <name> --seq 3` and check for `destroyed`.
  The sweeper cannot remove a service or job left by a failed
  infrastructure destroy.
- **Missing inputs during replay or destruction.** Sandcastle uses the
  stored stack, modules, inputs and exact infrastructure binary from each
  apply. It fetches assets by digest and reads the recorded secret names and
  shared state sources again, using their **current** values. Restore
  access to those versions, artifacts and sources. Editing the current
  config alone cannot repair an older bundle.

### Know when to wait

| Event | What to expect |
|---|---|
| `serve` restarts, upgrades or scales to zero | The Store retains commands, approvals and replies. MCP sessions live in memory. Reconnect the client and check the existing sequence. |
| GitHub is unavailable | Later passes retry deliveries and publish outstanding replies. Check the App installation if the problem persists. |
| A run loses a response or reads HTTP 408, 429 or 5xx | Sandcastle retries transient reads of GitHub, the registry, Google APIs and binary downloads with a three-minute retry budget per read. This policy does not repeat writes. If the step fails, restore access to the named dependency before retrying the command. |
| A staging execution dies or loses access to the Store mid-step | The staging stays `converging`. A pass restarts it, up to three starts in total. Restore access to the Store bucket or local directory. After the third failed start, inspect `error.step: start` and the events, then issue a new create or destroy. |
| An execution dies during a staging apply | Its successor releases the dead execution's lock and replays the pending bundle. Migrations can run again. On Google Cloud the successor waits for outstanding executions of the same migration job first. |

On both local hosts and Cloud Run, check the [staging timeouts](../reference/configuration.md#staging-limits)
before retrying a slow deployment. Both timers include build time.

- At `limits.soft_timeout` (50 minutes by default), Sandcastle starts no
  new apply or destroy in that execution. If one is running, including
  its `init` step, Sandcastle sends the tool one `SIGINT` and keeps the
  state lock while it waits for the tool to exit. An apply that exits
  with an error fails. A destroy can still succeed if the state is empty
  and no labelled resources remain.
- At `limits.hard_timeout` (1 hour by default), the entire execution
  ends. On a local host this stops the `converge` process and its
  infrastructure tool. On Cloud Run, Sandcastle overrides the job's
  task timeout at each staging launch. The same recovery checks apply
  as after a crash.
  Check for partially created resources if recovery stops at
  `needs_attention`.

On the local host, stopping the whole process group with Ctrl-C or a
service manager can also kill deployments. The next pass resumes staging
work. An interrupted [root apply](roots.md#recover-a-failed-or-interrupted-apply)
requires an approver.

## Recover a staging in needs_attention

Sandcastle stops when it cannot safely proceed. It leaves the disputed
resources alone. It will neither retry nor expire this staging, which
still counts toward the staging limit. Run `sandcastle status <name>` and
read `attention.cause`.

An approver can run `unlock` without being in `allow`. To read staging
status or send a create or destroy, the account needs `allow` too. While
the staging needs attention, a create or destroy requires **both** roles.

### Another writer holds the lock

For `cause: lock`, identify the holder and ID in `attention.lock`. Contact
the owner of the process or script. Never run OpenTofu or Terraform by hand
against a staging while it converges. The tool can take a separate native
lock that Sandcastle does not see on Google Cloud.

- If the writer is active, let it finish and release its lock. An approver
  then issues a new create or destroy, which checks the lock again.
- If you verified that the writer is gone and left the lock behind, an
  approver can release that specific lock and resume the **same sequence**.

```sh
sandcastle unlock <name> <id>
```

The reply names the staging, sequence and lock approved for release.
In the event log, `unlocked` records that approval. The execution checks
the lock generation again before removal and records `lock_released`
when it removes the lock.
Use the returned sequence number in `sandcastle wait <name> --seq 3`.
If `needs_attention` returns, inspect the latest cause and holder.
For `wrong_lock`, compare the ID with the recorded one. For
`stale_lock`, the lock changed or disappeared. Even a replacement with
the same ID has a different generation. Have an approver issue the
intended create or destroy to check again, then inspect any new attention
record.

### Resources are missing from the state

For `cause: outside_state`, assign one operator to the staging. Pause
creates and destroys for that name and make sure no other process is
writing to its state. Handle one resource at a time. Before each action,
check `status` again. Stop if the sequence or cause changed. Compare the
entry in `attention.resources` with Docker or Cloud Run. Verify ownership,
the ID and both [staging labels](stack.md#3-make-resources-safe-to-remove).

- **Keep the resource under stack management.** Run its printed `import`
  command with `<address>` replaced by its resource address in the stack.
  Use a new empty private directory for each import. Sandcastle writes the
  recorded stack, assets and state outputs under `./sandcastle-import`.
  Check that initialization and import succeed and verify the resource
  at that address in state. If a command fails, inspect state before retrying.
- **Remove an unwanted resource.** After confirming it is safe to delete,
  recheck the ID just before using the entry's `delete` command. It targets
  a Cloud Run service or job by name, which a replacement can reuse. Locally,
  remove the Docker container by its full ID.

For local imports, work on the instance host with its settings and access
to its registry, environment file and shared states. On Google Cloud, use
the instance settings from the `<prefix>-settings` secret. Adjust the
printed `--settings` path to your copy. Set `GOOGLE_OAUTH_ACCESS_TOKEN` to
an operator token that can read the Store, read and update staging state,
create, read and delete its lock object, list Cloud Run services and jobs
in the region, and access the affected resources. The bundle may also require
read access to shared states, the images repository and each secret named
in `env_secrets`. Protect the working directory and clear the token from
your environment when done.

On Google Cloud, `sandcastle import` takes the same staging lock as
apply and destroy. It checks the resource's labels and UID against the
current report and state. A manual OpenTofu or Terraform command can
bypass this lock. Keep other writers out until you finish.

If an import stops or reports a lock release error, check state before
doing anything else. A successful import can leave a lock behind.
Confirm the import process and its tools have stopped. If a new staging
request reports a lock held by `sandcastle import`, follow the
[lock procedure](#another-writer-holds-the-lock). Check the new report
before handling any remaining resources.

Once you have resolved **every** entry, an approver in `allow` must issue a
new create or destroy. Use its receipt's `seq` with `wait --seq` to check
the result. The `unlock` command only handles locks.

## Upgrade one release at a time

Check the server version and [verify the next release's downloads](install-cli.md).
Each release can read the previous release's records and destroy its
stagings with their original infrastructure binaries. Skipping releases
and downgrading are unsupported.

Before restarting, [configure the image builder](image-builders.md).
To keep existing behavior, select `buildx` on Docker hosts or set
`image_builder = "gcp_cloud_build"` in the bootstrap. Leave the original
repository in place for old bundles containing only digests. Keep previous
connections through cleanup. For dispatch errors or a retained tag,
[check the run and package](image-builders.md#verify-a-change-and-recover).

### Google Cloud

Keep the original bootstrap directory, private variables and state. The
state contains the signing key. Back it up securely. You can leave running
jobs alone. Each finishes on the image it started with.

1. Unpack the new archive separately. Update the module's `*.tf` files and
   `.terraform.lock.hcl` in your existing `bootstrap/gcp` directory. Preserve
   your own backend configuration and variables.
2. Install the new CLI on your workstation. From the parent of
   `bootstrap/`, copy the new Linux AMD64 image by digest.

   ```sh
   VERSION=$(sandcastle --version | awk '{print $2}')
   REGION=$(tofu -chdir=bootstrap/gcp output -raw region)
   gcloud auth configure-docker "$REGION-docker.pkg.dev"
   REPOSITORY=$(tofu -chdir=bootstrap/gcp output -raw instance_repository)
   SOURCE=ghcr.io/umum-ai/sandcastle
   DIGEST=$(crane digest --platform linux/amd64 "$SOURCE:$VERSION")
   crane copy "$SOURCE@$DIGEST" "$REPOSITORY/sandcastle:$VERSION"
   crane digest "$REPOSITORY/sandcastle:$VERSION"
   echo "$DIGEST"
   ```

3. Check that the last two lines show the same digest. Stop if they
   differ. If you followed the installation guide, the next command
   replaces the file that holds only the `image` assignment. If your
   variables are organized differently, edit that assignment in place.
   Review the plan before applying it. Stop if it proposes to replace
   your storage or signing key.

   ```sh
   printf 'image = "%s/sandcastle@%s"\n' "$REPOSITORY" "$DIGEST" > bootstrap/gcp/image.auto.tfvars
   tofu -chdir=bootstrap/gcp init
   tofu -chdir=bootstrap/gcp plan
   tofu -chdir=bootstrap/gcp apply
   ```

### Local host

If your local deployments previously ran without a time limit, check
whether they fit the new [staging timeouts](../reference/configuration.md#staging-limits).
Adjust the config and get approval before starting longer runs.

Pause new requests. Wait for staging executions and root runs to finish.
Stop `serve`, replace the binary and update the skills directory named by
`SANDCASTLE_SKILLS_DIR`. Restart with the same settings, data directory,
environment and service account.

### Verify the upgrade

```sh
curl -fsS "$SANDCASTLE_URL/v1/health"
sandcastle --version
sandcastle config
sandcastle list
```

Check that the server and updated CLI report the new version and that
your approvals, active config and stagings persist. Existing tokens keep
their normal lifetimes. Update other CLI installations and reconnect MCP
clients. If the version is wrong, check the deployed image digest or the
service's executable path before accepting new work.

## Control costs

Set a project budget alert yourself. Sandcastle does not set one. Lower
[`limits.ttl` and `limits.stagings`](../reference/configuration.md) and
design idle staging services to scale to zero.

| Google Cloud resource | What drives usage |
|---|---|
| `serve` | Active requests, including open MCP streams. The service scales between zero and one instance. |
| Reconcile job | Scheduled runs every 5 minutes and additional passes for root operations. |
| Converge and roots jobs | Execution time. Each staging task can run up to `limits.hard_timeout` (1 hour by default). Longer limits can increase costs. Cleanup also uses the converge job. Each roots task can run up to 6 hours. |
| Cloud Build | Asset exports and explicitly selected service image builds. |
| Your stack | Services, databases and traffic until successful destruction. Check failed and blocked stagings first. |
| Artifact Registry | Staging images and assets, plus instance images. Remove obsolete instance images from `<prefix>-instance` after upgrading and draining old jobs. |
| Buckets | States, records, logs and saved plans. Staging states go with their stagings. Records and logs can accumulate. |
| Other services | Secret Manager, the Scheduler job and Cloud Logging. |

For public projects, use standard GitHub-hosted runners and public GHCR
packages. Private workflow minutes, package storage and transfer can
consume your GitHub allowance. Check the organization's billing settings.
A hosting job still runs while it waits for an external build.

Cleanup starts by the next reconciler pass after destruction. A live
staging's unused artifacts become eligible after more than twice the
configured TTL without a reference. On a local host, monitor disk usage.
BuildKit's shared layer cache, logs and records remain. To reclaim registry
storage, configure `cloud.local.registry_container` for a dedicated registry
that Sandcastle can stop briefly.

## Remove an instance

**Keep the Store and state until all staging resources are gone.** Losing
them first can leave billable resources that Sandcastle can no longer
destroy.

1. Stop new requests. Let open root pull requests merge or close them,
   resolve [remaining holds](roots.md#recover-a-failed-or-interrupted-apply)
   and let running jobs finish.
2. List the stagings. For each, run the following one command at a time.
   Replace `3` with the sequence number from the destroy receipt. Check for
   `destroyed`. Resolve failures and `needs_attention` before continuing.

   ```sh
   sandcastle list
   sandcastle destroy <name>
   sandcastle wait <name> --seq 3
   ```

3. Confirm `sandcastle list` is empty. This checks deployments only.
   [Check background cleanup](#check-background-cleanup) before removing
   the instance.
   - **Google Cloud.** Run `tofu -chdir=bootstrap/gcp destroy` with the
     original state and variables. Inspect the proposed deletions before
     confirming. This deletes even nonempty instance buckets, including
     approvals, history and logs, plus the image repositories and instance
     secrets.
   - **Local host.** Stop `serve`. If you used the local example's
     dedicated registry, run `docker rm -f -v sandcastle-registry`, then
     `docker volume rm sandcastle-registry` to remove its named volume.
     Adjust the names if you changed them. Finally remove the private data
     directory, including the App key, and retire the trial secrets file.
4. In the owner's GitHub settings, open **Developer settings → GitHub Apps**
   and delete the App. This also uninstalls it from the repositories.

Your enabled project APIs, external secrets and state buckets, long-lived
roots and their resources, GitHub comments and drift issues remain.
The bootstrap removes its access grants. Revoke any additional grants you
made to the roots account yourself.

### Check background cleanup

After the last destroy, check the next [reconciler pass](#run-the-reconciler-now).
Keep the Store until you can account for the staging artifacts. A pass
can succeed while an individual deletion fails or a previous job still runs.

- **Local host.** Check the service or reconciler logs for removals and
  errors from the sweeper and registry. For a dedicated registry, let
  any collection finish and check that the registry answers again.
  Compare the remaining Docker image tags and registry artifacts with
  the staging builds. Shared image layers and the BuildKit cache can remain.
- **Google Cloud.** In the reconcile job logs, look for
  `removal is owed: launched the remover as execution` followed by an ID.
  Follow that execution of the converge job in Cloud Run. Check for
  earlier removals still running too. Read each execution's logs for
  failed deletions and check the `<prefix>-images` repository for
  remaining staging images and assets.

If a removal failed or artifacts remain, restore access, check the next
pass and verify the inventory again before deleting the instance.
