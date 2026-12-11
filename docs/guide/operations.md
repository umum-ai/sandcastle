# Operations

Running an instance: upgrades, failures, what costs money, removal, and the
limits to know. Installing one is [install](install.md); who may do what is
[security](security.md).

A staging is worked on by **executions**, processes or Cloud Run jobs of their
own, never by `serve` itself. A **pass** of the reconciler, every 5 minutes,
picks up whatever stopped half-way, expires old stagings and removes what they
leave. To run a pass now:

```sh
# Google Cloud
gcloud run jobs execute <prefix>-reconcile --region <region> --project <project>
# the local adapter, on the instance's host
sandcastle reconcile --settings <file>
```

Which version runs: `curl <url>/v1/health`, no token needed. What lives:
`sandcastle list`. What one staging did: `sandcastle logs <name>`.

## Upgrade to the next release

Go one release at a time. A version reads what the release before it left,
and destroys the stagings that release made, each with the `tofu` or
`terraform` version it was applied with ([upgrades](../upgrades.md)). Skipping
a release, or going back to an older one, is not supported.

On Google Cloud, with the directory where you applied `bootstrap/gcp`, its
state and its variables at hand:

1. Unpack the release's `sandcastle-docs.tar.gz`. Copy the new
   `bootstrap/gcp/*.tf` and `.terraform.lock.hcl` over yours. Keep your
   variables files and the state: it holds the instance's signing key.
2. Copy the new image into the instance's repository and note its digest:

   ```sh
   gcloud auth print-access-token |
     crane auth login <region>-docker.pkg.dev -u oauth2accesstoken --password-stdin
   crane copy --platform linux/amd64 ghcr.io/umum-ai/sandcastle:<version> \
     <region>-docker.pkg.dev/<project>/<prefix>-instance/sandcastle:<version>
   crane digest --platform linux/amd64 ghcr.io/umum-ai/sandcastle:<version>
   ```

3. Set the variable `image` to that repository's image by its digest
   (`…/sandcastle@sha256:…`), then run `tofu init`, read `tofu plan`, and
   `tofu apply`.
4. `curl <url>/v1/health` names the new version. Update the CLI on your
   machines too.

Nothing has to be stopped first: an execution under way finishes on the image
it started with, the next one runs the new one.

On the local adapter, wait until nothing converges and no root is being
applied, stop `serve`, replace the binary, start `serve` with the same
settings file and data directory.

Tokens, approvals, the config and the stagings outlive both. MCP clients have
to connect again.

## Restarts and failures

| What happened | What Sandcastle does | What you do |
|---|---|---|
| `serve` restarts | nothing is lost: commands, executions and replies are in the Store | reconnect MCP clients; repeat a command that got no answer with the same request id |
| An execution dies | the next pass starts another, which goes on from the start of the command; a lock it left is released, an unfinished apply is repeated | nothing |
| It dies three times | the command ends `failed` at step `start` | read `sandcastle logs <name>`, then create or destroy again |
| A service a staging's run reads from (GitHub, the registry, a Google API, the publisher of OpenTofu or Terraform) does not answer for a moment, or answers 408, 429 or 5xx | the read is asked again for up to three minutes, the staging `converging` meanwhile; nothing that changes something is sent twice. A service that stays down fails the staging at the step that needed it, naming what was read, how often and the last answer | nothing; once it `failed`, see that the service answers, then `sandcastle create <name>` again |
| The same of GitHub or the publisher in a run of long-lived roots (a plan, an apply, a drift plan) | the same; a service that stays down fails the roots of that run, the reply showing that error | nothing; once they failed, see that the service answers, then plan again: push to the pull request after a plan, `sandcastle unlock-root` after an apply, `sandcastle drift-plan` after a drift plan |
| The Store (its bucket, its directory) fails in the middle of a run | the execution ends and the staging stays `converging`: the next pass starts another, which goes on, up to three starts of one command | nothing; after the third the failure at `start` names the Store's error: mend that first |
| The Store fails in the middle of a run of long-lived roots | a plan is started again, up to three starts; an apply and a drift plan ask the Store again for up to three minutes and go on. Down for longer, it leaves an apply's roots without an outcome `apply interrupted` | nothing; see that the Store answers, then go on [as below](#a-root-whose-apply-failed-or-was-interrupted), or approve the pull request's id again after a third start |
| A build, apply, migration or probe fails | the staging is `failed`, with the step, the end of the output and links to all of it | fix the cause, then `sandcastle create <name>` again |
| GitHub is down | failed deliveries are asked for again, owed replies are posted by a later pass | nothing |
| A destroy fails | it ends `failed`, naming what remains | remove the cause, `sandcastle destroy <name>` again |

A `failed` staging still runs, still counts in `limits.stagings` and still
expires after `limits.ttl`. A pass that failed on Google Cloud is in the
reconcile job's executions:

```sh
gcloud run jobs executions list --job <prefix>-reconcile --region <region> --project <project>
gcloud run services logs read <prefix>-serve --region <region> --project <project>
```

On the local adapter executions are children of `serve` in its process group.
A Ctrl-C in its terminal, or a service manager that kills the whole group,
ends them too: the first pass after the start begins the stagings' work again,
but an apply of roots cut this way waits for an approver
([below](#a-root-whose-apply-failed-or-was-interrupted)).

More: [the reconciler](../architecture.md#the-reconciler), [recovery on Google
Cloud](../gcp-recovery.md).

## `needs_attention`: a playbook

Sandcastle stops a staging at `needs_attention` when going on could damage
something it did not make. It changed nothing. It never retries, expires or
destroys such a staging by itself, and the staging keeps its place in
`limits.stagings`. Only an approver clears it.

Start with `sandcastle status <name>` and read `attention.cause`.

### `lock`: someone else holds the state's lock

1. `attention.lock` gives the lock's id and holder: a person or a script that
   locked the state on purpose. (A `tofu` run by hand takes another lock, which
   on Google Cloud Sandcastle does not see: never run one on a staging that
   converges.)
2. Still at work? Let them finish and release the lock. Then an approver creates
   or destroys the staging again, which reads the lock anew.
3. Gone for good? An approver releases the lock, and the same command goes on:

   ```sh
   sandcastle unlock <name> <id>
   ```

   `stale_lock` means the lock changed since: do step 2's create or destroy
   and read the new `attention`.

### `outside_state`: something carries the staging's label but is not in its state

`attention.resources` lists each container, Cloud Run service or job, with a
command ready to run. For each one, choose:

- **keep it**: run its `import` command with `<address>` replaced by the
  resource's address in your stack. Run it on the instance's host; for Google
  Cloud, anywhere with the instance's settings file at the path the command
  names and `GOOGLE_OAUTH_ACCESS_TOKEN` set to a token that may read the
  instance's buckets and secrets;
- **drop it**: run its `delete` command on Google Cloud, or remove the
  container with docker.

Then an approver creates the staging again, or destroys it. `unlock` is for
locks only.

An approver can do all this without being in `allow`, except create and
destroy, which need it. The details: [remnants on Google
Cloud](../gcp-recovery.md#remnants), [the CLI](../cli.md#needs_attention-and-unlock).

## A root whose apply failed or was interrupted

Long-lived roots are never applied again by themselves: what a broken apply
already changed is unknown. The pull request's reply marks the root `apply
failed` (the tool's error, or a plan gone stale because someone changed the
root elsewhere) or `apply interrupted` (the run was killed, or the Store stayed
down for minutes), and shows the
command that goes on.

1. Read the error and the linked output. Repair what it names.
2. An approver comments on the pull request, or runs the same in a shell:

   ```comment
   sandcastle unlock-root <owner/repo> <root>
   ```

3. `replanned: true` means the root is planned again, with no push. Read the
   new plan in the reply, then apply it under its new id:

   ```comment
   sandcastle apply <id>
   ```

Roots already applied stay applied. The roots that follow are planned next, and
the pull request is merged once all are applied. After a push, approve the new
revision as usual; the broken root still waits for its own `unlock-root`. If
the pull request is closed, `unlock-root` only frees the root for others. A
plan that failed needs no unlock, as nothing was applied: push the fix.

Who holds a root: `sandcastle roots <owner/repo>#12`, by the pull request's
number. More: [root applies](../root-applies.md), [root
locks](../root-locks.md#unlock).

## Costs on Google Cloud

| What | Billed | Goes when |
|---|---|---|
| `serve` | while a request is open, an MCP stream included; at zero otherwise | it scales from zero to one instance |
| the reconcile job | a short run every 5 minutes, more while roots are worked on | always, as long as the instance exists |
| the converge and roots jobs | while a staging or a root is worked on, at most 1 and 6 hours a run | the run ends |
| Cloud Build | each image and asset build | the build ends |
| the stagings' own services, databases, traffic | as your stack sets them | the staging is destroyed or expires |
| images and asset bundles in Artifact Registry | storage | a pass after the staging is destroyed; for a live staging, what its updates left unused after twice `limits.ttl` |
| buckets | storage: states, records, run logs, saved plans | states go with the staging; records and logs stay and grow slowly |
| secrets, one Scheduler job, Cloud Logging | by Google's rules | the instance is removed |

To spend less: a shorter `limits.ttl`, fewer `limits.stagings`
([configuration](configuration.md)), and services in your stack that scale to
zero. The instance's old images in `<prefix>-instance` are yours to delete
after an upgrade. Sandcastle sets no budget: set a budget alert on the project.

On the local adapter you pay for the host: watch its disk. Passes remove a
destroyed staging's images and asset bundles; docker's build cache, logs and
records stay.

## Remove an instance

Order matters: without the instance's state and Store nothing can destroy a
staging any more, and its resources stay and cost.

1. Let open pull requests of roots reach their merge, or close them.
2. Destroy every staging and wait for each, until the list is empty. One in
   `needs_attention` needs an approver first.

   ```sh
   sandcastle list
   sandcastle destroy <name>
   sandcastle wait <name>
   ```

3. Remove the instance.
   - **Google Cloud**: `tofu destroy` in the directory where you applied
     `bootstrap/gcp`, with the same variables. Nothing protects the buckets:
     they go with all they hold (approvals, history, logs), and so do the
     image repositories and the instance's secrets.
   - **Local adapter**: stop `serve`, remove the registry container the
     settings name with its volume (`docker rm -f -v`), then the data
     directory, which holds the App's key.
4. Delete the GitHub App in its owner's settings, under Developer settings,
   GitHub Apps. This also uninstalls it from the repositories.

What stays: the project's enabled APIs; your own secrets and state buckets
(only Sandcastle's access to them goes); the long-lived roots, their resources
and their states; the rights you gave the roots' account yourself, which you
revoke; GitHub comments and drift issues.

## Limits

- **One `serve` per Store.** Nothing stops a second one, and two are not
  supported. On Google Cloud keep the service at one instance at most, as the
  module sets it. A pass run by hand beside it is fine.
- **MCP sessions live in `serve`'s memory.** They are lost when it restarts,
  also when Cloud Run scales it to zero or an upgrade replaces it. The client
  connects again; a staging's work goes on meanwhile.
- **Locks of roots in a backend other than `gcs`.** When a run of a root is
  killed, its lock in a `gcs` state is released by the root's next run (after
  an interrupted apply, the next one after `unlock-root`). In any other
  backend, and on the local adapter, nobody releases it: use your tool's
  `force-unlock`.
- **A foreign lock taken at the wrong moment.** If someone locks a root's
  state between Sandcastle's check and the start of the tool, that attempt
  fails with the tool's message. Once the lock is free, a failed apply goes on
  by `unlock-root`, a failed plan by a push, a drift plan by
  `sandcastle drift-plan`.
- **Drift plans and the hour.** A drift plan reads each repository with a
  GitHub token made at its start, which lives one hour and is not renewed. In a
  longer run, repositories it reaches later are reported failed.
- **The red status of a merge by hand** needs the App's permission Commit
  statuses (write). Without it the drift issue still names the pull request,
  and each pass logs the refusal. An App made by the CLI's `create-app` has
  the permission ([credentials](../app.md#the-apps-credentials)).
- **A push straight to a root's base branch** gets no red status. The daily
  drift plan finds what it changes ([root drift](../root-drift.md)).
- **One App installation per config on Google Cloud.** All of `repos` must
  belong to one account or organisation where the App is installed, else
  `approve-config` refuses the config with `config_problems`.
