# Who can run code and see its output

A developer can try a different service branch without asking someone to
approve each build. That branch controls the Dockerfile and the application,
so it can use any credentials you give the build or the running service.
Give both as little access as possible.

Infrastructure code can create and delete resources. Sandcastle asks a human
to approve the code that deploys a staging. A service that supplies an
infrastructure module crosses this boundary. Changing the module can stop a
staging for review even when changing the application alone would let it run.

## GitHub accounts and permissions

Sandcastle uses two independent lists of GitHub logins. The current
[project config](../reference/configuration.md) sets `allow`. The operator
sets `SANDCASTLE_APPROVERS` in the environment of `serve` at startup. Anyone
who controls that environment can appoint an approver.

| Action | Who can do it |
|---|---|
| Create, update, destroy, list and inspect stagings, including other users' stagings | An account in `allow` |
| Read the current and pending configs, inspect a pull request's roots or start a drift plan | An account in `allow` or an approver |
| Read the full output of a drift plan | An account in `allow` |
| Approve a config, staging infrastructure or a pull request's roots, apply saved plans or unlock a staging or root | An approver |
| Update or destroy a staging in `needs_attention` | An approver who is also in `allow` |

Before the first config approval, only approvers can sign in. Staging
requests return `no_config`. After approval, an approver outside `allow` can
still approve changes and release locks, but cannot use the staging tools.

For [commands in comments](../reference/commands.md), Sandcastle verifies
the webhook signature and checks the author's write access to the repository.
It ignores edits, bot comments and deliveries where the sender differs from
the author. It refuses commands on pull requests from forks. A writer without
either role cannot run commands, though an `unlock-root` request can get a
reply explaining that it requires an approver.

**Give agents their own accounts outside the approver list.** [MCP](../reference/mcp.md)
offers no approval, apply or unlock tools. An agent with an approver's
credentials can still act as that person through [REST](../reference/rest.md),
the CLI or a comment.

The GitHub App itself needs write access to contents, issues and commit
statuses, plus read access to pull requests. Limit its installation to the
repositories the instance needs. Sandcastle requests narrower installation
tokens for each task. Only the service and reconciler request a contents
write token, limited to repositories with roots on that installation, to
create the merge commit and advance the base branch.

## What an approval authorizes

**Project config.** A merge to the control repository makes a changed file
eligible for review. The reconciler reads the default branch. The old config
stays in effect until an approver reviews the pending file and runs
`sandcastle approve-config <id>`. Review access lists, repository names,
build secrets, environment variables and shared states together. A change to
the config can give existing code access to new data.

**Staging infrastructure.** The [stack](../how-to/stack.md) and each
service's infrastructure module are separate components. Each component's
digest covers its role, file paths and contents, provider lock file and the
module calls that connect its directories. This includes the modules those
modules call. Local paths stay in the repository. Remote modules must come
from repositories in `repos` at full commit SHAs. A service module comes from
the service commit selected for the staging.

At `awaiting_approval`, follow each `diff_url` and review the code with the
deployer's permissions in mind. The approval ID identifies the pending
manifest. `sandcastle approve <id>` trusts its components and resumes every
staging whose components are now trusted, on the same sequence number.
If the ID is stale, read the latest result before approving anything.

A change to covered content needs approval even on the default branch.
A change outside the component leaves its digest alone. **Trust persists
indefinitely.** An older approved version can run again after an upgrade,
a restart or a staging's destruction. To limit what old code can do, reduce
the deployer's grants or withdraw its access to secrets.

**Long-lived roots.** A [root approval](../how-to/roots.md) authorizes
planning the selected roots of a pull request on its merge commit. A
separate `apply` authorizes a specific set of saved plans. A new head
requires review. A change to the base normally voids approval. When a root
lock delays work or an approver releases it, approval can carry forward if
the head is unchanged and the selection adds no roots. Review the new plans
before applying. Protect the default branch too. Drift plans run the root
code there daily and on request, without a pull request approval.

## What the host can do

The [Google Cloud bootstrap](../how-to/install-gcp.md) creates five service
accounts. The public `serve` endpoint checks callers itself. Keep the
following grants in mind when choosing a project and adding permissions.

| Account | Access under the bootstrap |
|---|---|
| Service | Runs `serve` and reconciliation, acts as the GitHub App, launches jobs and writes every Store record. It can read staging state but cannot directly deploy staging resources. |
| Deployer | Manages staging resources and state, submits builds, acts as builder and runtime, mints builder tokens and reads listed environment secrets. It can read the whole Store, including saved root plans. It cannot write trust, config, replies or root records, read the App key, modify the instance's own service and jobs, or access root state. |
| Builder | Reads staged sources, designated build secrets and build token versions, publishes artifacts and writes logs. |
| Runtime | Runs applications and migrations. The bootstrap gives it no project permissions. |
| Roots | Plans, applies and checks drift. It can read the Store, write its run records, and manage state and backend locks under the listed `root_states` prefixes. It cannot change approvals or Sandcastle's root locks, read the App key or access staging state. |

Grant extra rights for staging resources to the deployer and rights for
long-lived infrastructure to the roots account. Review what the identities
can do together. For example, the deployer can mint a builder token and so
can exercise the builder's access.

On a [local installation](../how-to/install-local.md), the same host account
runs `serve`, staging infrastructure and root operations. Builds, migrations
and applications use that host's Docker daemon. Sandcastle does not pass its
own secrets to a root run, but the process can read that user's files,
including the instance's secrets. Use a dedicated machine and restrict
access to people you trust with it.

### Two Google Cloud risks

- **Execution details contain credentials.** Anyone who can read Cloud Run
  executions, including the deployer and therefore approved stacks, can
  read the GitHub tokens in their environment. These tokens last an hour
  and grant read-only access to repository contents. A staging run can
  read the configured repositories. A root run reads the pull request's
  repository. Drift uses a separate token for each repository with roots.
- **A migration job can change as it starts.** Sandcastle checks the
  staging and instance labels, job UID and generation before and after
  launch. Cloud Run can still run a replacement once if someone with job
  write access, including the deployer, changes it between checks. If the
  second check fails, Sandcastle waits for the run to finish, fails the
  migration and withholds its output. A label change undone before that
  check can go undetected and expose output. If the staging execution dies
  before recording the failure, recovery can check and run the job again.

## Where secrets and output go

Keep secret values out of the config. Reference them by name and grant
the instance access only to the sources it needs.

- `env_secrets` supplies the infrastructure process with fresh values in
  its environment on each run. Sandcastle records names in bundles and
  keeps the values out of its own records and responses. The stack can
  still save them in state or print them. Mark secret variables
  `sensitive = true` and inspect what tools log.
- `build_secrets` supplies BuildKit secret mounts. A Dockerfile can copy
  the data into an image or print it. Buildx removes literal secret values
  from build output. Cloud Build keeps its own logs and can mint
  `builder-access-token`. Never rely on masking.
- [GitHub Actions](../how-to/image-builders.md) runs a protected workflow
  outside the service repository. It verifies the pinned archive and
  builds without registry login. A later step publishes with the workflow
  token. Approved infrastructure runs with the host's privileges and can
  access the separate dispatch and package credentials. Protect those
  credentials and limit who can edit the workflow and its variables.
- `read_state` supplies local copies of outputs, including sensitive ones.
  On Google Cloud the service and deployer can read the complete listed
  state objects. Consider all their contents when granting access.
- Treat plain `env` values and infrastructure output as visible to everyone
  in `allow`. Failure excerpts, events and logs can disclose secrets.
  Everyone who can read a root pull request can see the end of each plan
  and apply in its reply.

The App private key, client secret, webhook secret and token signing key live
in owner-only files in the local data directory or in Secret Manager on
Google Cloud. **Protect the bootstrap state and variable files as secrets.**
They contain the App credentials and any link password in cleartext. The
state also contains the signing key.

### Protect links to full output

Each Sandcastle `/logs/…` URL contains a random ID and opens one output.
By default, anyone with the URL can read it without signing in. One optional
password protects **all** these links, including previously shared links.
Use a long random password. Sandcastle does not limit guesses.

| Installation | Set or rotate the password | Remove protection |
|---|---|---|
| Google Cloud | Set `link_password` in `bootstrap/gcp/instance.auto.tfvars` and run `tofu -chdir=bootstrap/gcp apply`. Keep the setting on subsequent applies. | Remove the setting and apply again. |
| Local | Write the password to `link-password` in the data directory with mode `0600`. Restart `serve`. | Remove the file and restart `serve`. |

An empty password is invalid. After the new revision starts, open an old
link in a private browser window. With protection enabled it should prompt
for HTTP Basic credentials. Use any username and the shared password. Scripts
and agents need that password too. Drift output uses a separate authenticated
REST route, even when the link password is off.

## Signing in and withdrawing access

Interactive clients use OAuth 2.1 authorization codes with PKCE. For headless
use, `sandcastle login --github-token` exchanges a GitHub token once to
identify the account. Sandcastle discards it. Authenticated REST and MCP
requests require an access token issued by that instance. Each token is
an HS256-signed JWT valid for one hour, with the instance URL as issuer
and audience. The signing key has no automatic rotation. There are no
per-token scopes or individual revocations.

Anyone who can reach `/authorize` can ask the service to fetch a client
metadata URL, including one on a private network. The request uses HTTPS,
or HTTP if `allow_http_client_ids` permits it. It follows no redirects and
reads at most 64 KiB in five seconds. Restrict outbound access, especially
to internal endpoints that change state on GET.

Interactive login also issues a single-use refresh token valid for 30 days.
Each successful refresh gives a new pair with fresh lifetimes. Reusing an
old token fails but leaves its successors valid. If a thief refreshes first,
the owner's next refresh fails and the thief can keep refreshing.

### Respond to a leak

For a compromised account or token, first remove access through **both**
lists. Restore access only after securing the GitHub account and replacing
any leaked GitHub credentials.

1. Remove the login from the approvers. Keep at least one trusted approver.
   On Google Cloud, update `approvers` and apply the bootstrap. Locally,
   update `SANDCASTLE_APPROVERS` and restart `serve`.
2. Remove it from `allow` and ask a different approver to approve the
   changed config. The next request checks the new list.
3. For a leaked access token, keep the account out for at least an hour.
   If a refresh token may have leaked, keep it out for 30 days from
   exclusion. A refused refresh can work again if access returns before
   expiry. Changing the signing key alone leaves refresh tokens valid.

| Other exposure | Immediate response |
|---|---|
| Signing key | Replace the key and restart or redeploy `serve` to invalidate all existing access tokens. |
| App private key | Generate a replacement in the GitHub App settings, install it, delete the old key on GitHub, then restart or redeploy `serve`. |
| Full output URL or link password | [Set or rotate the link password](#protect-links-to-full-output). Confirm the leaked URL now prompts for the new password. |
| Environment or build secret | Replace it at its source. The next run or new build reads the replacement. Check logs, state and existing artifacts for copies. |
