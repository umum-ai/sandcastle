# CLI and GitHub commands

Use the CLI to submit a request, follow a specific run or inspect its logs.
[GitHub comments](#github-comments) support a smaller set of commands and
keep the answer on the issue or pull request. For a complete walkthrough,
see [Create your first staging](../tutorials/first-staging.md).

## Login and instance selection

Set the instance URL once per shell. An explicit `--url` after a client
command overrides `SANDCASTLE_URL`. Include any path prefix the operator
gave you.

```sh
export SANDCASTLE_URL=https://sandcastle.example.com
sandcastle login
```

Open the printed URL in a browser on the same machine. The CLI listens for
the browser's callback on `127.0.0.1` and prints `logged in to` followed by
the instance URL on success. For a headless session, pipe a GitHub token
to the CLI on standard input.

```sh
gh auth token | sandcastle login --github-token
```

- Use HTTPS. Plain HTTP works only with a loopback IP such as `127.0.0.1`
  or `[::1]`. The hostname `localhost` fails this check. Omit credentials,
  queries and fragments. The CLI bypasses proxies and refuses redirects.
- The CLI stores Sandcastle tokens in a private file per instance URL.
  It uses `SANDCASTLE_TOKEN_DIR`, then `$XDG_CONFIG_HOME/sandcastle/tokens`,
  then `$HOME/.config/sandcastle/tokens`, in that order. A nonempty
  `SANDCASTLE_TOKEN` overrides the file for requests.
- Browser login supplies a refresh token. The CLI renews the one-hour access
  token when it has 60 seconds or less left. A GitHub token exchange stores
  only the Sandcastle access token. Log in again after it expires or if
  renewal fails. Check for a stale environment override first.

The current config's `allow` list grants staging access. Approvers can log
in, read and approve configs, approve infrastructure, manage roots and
release locks even if they lack staging access. See
[Permissions and trust](../concepts/security.md).

## Staging commands

Replace values in angle brackets with your own. Square brackets mark
optional arguments and `…` marks arguments you can repeat. Omit those
markers when you type the command.

Choose a name of 2 to 29 characters. Start with a lowercase ASCII letter and
use only lowercase ASCII letters, digits and hyphens. A second `create` for
a live name updates that staging and resets its time to live (TTL).
Check `list` before reusing a name.

| Command | Response |
|---|---|
| `sandcastle list` | A `stagings` list of every live staging, including failed and paused runs. |
| `sandcastle create [name] [service=ref …] [--basis owner/repo#N] [--request-id ID]` | A handle with `name`, `seq` and `request_id`. You can omit the name only with a basis. |
| `sandcastle status <name>` | The latest [result block](results.md), immediately. |
| `sandcastle wait <name> [--seq N] [--timeout D]` | A result block as soon as the run stops, pauses or reaches the timeout. |
| `sandcastle logs <name> [--seq N]` | The [event log](results.md#event-log) for one run, including links to tool output. |
| `sandcastle destroy <name> [--basis owner/repo#N] [--request-id ID]` | A handle that also gives `status`. Expect `converging` for a new teardown or `destroyed` if the staging was already gone. |

A handle confirms that Sandcastle accepted the command. Use the returned
sequence number (`seq`) to follow your own request. For example, if the
handle for `smoke` gives `seq: 3`, run either of these commands.

```sh
sandcastle wait smoke --seq 3 --timeout 10m
sandcastle logs smoke --seq 3
```

Without `--seq`, both commands look up the latest sequence once. A new
request can supersede an active or paused run. An older run that finished
before the new one started has no current result block. For that case
`wait` returns `not_found` and `logs --seq` still shows its history.

The default and maximum wait is `15m`. Use a duration such as `90s` or
`1m30s`. The CLI sends whole seconds to the instance. Use `0s` to check
once. A timeout leaves the work running.

## Choosing service refs

A service name comes from [the config](configuration.md). A ref can be a
branch, a full commit SHA or `#N` for a pull request in **that service's**
repository. These examples show alternative requests.

```sh
sandcastle create smoke
sandcastle create smoke hello=feature-login site=main
sandcastle create smoke 'hello=#76'
sandcastle create --basis 'acme/infra#12' site=main
```

An explicit `#76` selects the PR's head commit, even for a closed or merged
PR whose branch has been deleted. A fork PR gives `fork_pr`. A missing ref
gives `unresolved_ref`. Both refusals leave the sequence unchanged.

A **basis** is the issue or pull request you name with `--basis` or comment
on. Use `owner/repo#N` with a positive number and no leading zeros.
For each accepted `create` or `destroy` with `--basis`, Sandcastle posts
one comment there and updates it with the result. The CLI checks staging
access and requires the App to read the basis. It does not check the
caller's GitHub write permission.

The default staging name is the lowercase repository name and number joined
by a hyphen, such as `infra-12`. Supply an explicit name if the derived
name would be invalid.

Sandcastle resolves each service to a commit when it accepts the request.
It takes the first available match in this order.

1. An explicit `service=ref` override.
2. The newest open PR in the service repository that links to the basis
   with a closing keyword. For example, its body might say
   `Fixes acme/infra#12` or, in the same repository, `Closes #12`.
   Fork PRs and mentions such as `Refs #12` do not qualify.
3. For a PR basis, a branch in the service repository with the same name
   as the PR's head branch.
4. The service repository's default branch.

Without a basis, only overrides and default branches apply. The **stack**
always uses its own repository's default branch. A GitHub read failure
stops the request, even if you supplied overrides for every service.
Later pushes have no effect until another `create`.

### Binding and cleanup

Creating a new staging with a basis binds it to that issue or PR until
teardown. A different basis cannot update or destroy it (`bound_elsewhere`).
An update keeps the original binding, even if it was empty. You can omit
`--basis` to update a bound staging without posting a comment. In that case
Sandcastle resolves refs without using the binding.

When the issue closes or the PR closes or merges, a reconciler pass requests
teardown of the bound staging. Reopening the issue or PR does not restore it.
Check `status` after closure. A staging in `needs_attention` requires human
action, and a failed automatic teardown needs a manual retry.

## Retrying a request

`create`, `destroy`, `apply` and `unlock-root` accept `--request-id`.
Choose a unique ID **before** sending a request that you may have to retry.

```sh
sandcastle create smoke hello=feature-login --request-id ci-8542-create
```

Use 1 to 128 ASCII letters, digits, dots, underscores or hyphens. Start with
a letter or digit. If the connection drops, repeat the same command as the
same account with the same ID. Sandcastle can return the original answer
without starting another run. For a new request, including a change to the
basis or refs, use a new ID. The CLI sends it as the
[REST](rest.md) `Idempotency-Key`. Staging requests share IDs across
the CLI, REST, [MCP](mcp.md) and GitHub comments.

## Configuration and approvals

| Command | Who can use it | Effect |
|---|---|---|
| `sandcastle config` | Anyone logged in | Shows `current` and `pending`. Either can be null. |
| `sandcastle approve-config <id>` | Approver | Makes the reviewed pending config current. Returns its `id` and `commit`. |
| `sandcastle approve <id>` | Approver | Trusts the [components](results.md#approval) under `approval.id` and returns the runs restarted, or approves the roots of a PR by its root approval ID. |
| `sandcastle unlock <name> <id>` | Approver | Authorizes release of the lock named by `attention.lock.id` and resumes the same sequence. The execution rechecks the lock before removal. |

Before approving a config, open `pending.link`, verify the commit, check
`pending.problems` and review who gains access. Approval rechecks access
to secrets and shared state. If the ID has changed, inspect the new version.
The next call uses the approved config without a restart.

Before unlocking, verify that the lock holder has stopped writing.
Follow the [operator recovery procedure](../how-to/operations.md) for
resources outside the state or a lock that has changed.

## Long-lived roots

Use the [roots procedure](../how-to/roots.md) to review infrastructure
changes on a pull request. The approval ID and plan set ID refer to
different decisions.

| Command | Who can use it | Response |
|---|---|---|
| `sandcastle roots <owner/repo>#<number>` | Anyone logged in | The PR's selected roots, approval, holds, plan sets and merge status. |
| `sandcastle apply <id> [--request-id ID]` | Approver | Confirms a request to apply a saved plan set. Follow the PR or run `roots` to check the outcome. |
| `sandcastle unlock-root <owner/repo> <root> [--request-id ID]` | Approver | Identifies the released hold, the PR that held it and whether Sandcastle will plan the root again. |
| `sandcastle drift-plan` | Anyone logged in | Starts a plan against the default branches (`running: false`) or returns an existing run (`running: true`). Lists roots and any skipped because a PR holds them. |
| `sandcastle drift-plan <run> <root>` | Accounts in `allow` | Shows that root's commit, state and output for the named run. |

## GitHub comments

Post one command as the first line of a **new** issue or PR comment.
The App must be installed on the repository. Use plain words without shell
quoting, flags or a Markdown code fence. Each line here is a separate example.

```comment
sandcastle create
sandcastle create <name> <service>=<ref>
sandcastle create <service>=#76
sandcastle status
sandcastle status <name>
sandcastle list
sandcastle destroy
sandcastle destroy <name>
```

These commands require both `allow` and GitHub `write` or `admin` permission.
The issue or PR supplies the basis. Omitting the name for `create`, `status`
or `destroy` selects the default name, even if you previously created a
staging with a custom name. In a `create`, put the name before the overrides
and specify each service at most once.

Approvers with the same GitHub permissions can also post these commands.

```comment
sandcastle approve <id>
sandcastle approve-config <id>
sandcastle apply <id>
sandcastle unlock <name> <id>
sandcastle unlock-root <owner/repo> <root>
```

Approve a PR's roots and apply a plan set on that PR only. Post
`unlock-root` on a PR in the root's repository. A writer outside the
approvers receives `not_approver` for a valid `unlock-root` request even
if the writer is outside `allow`.

Sandcastle ignores edits, bot comments and comments without the required
access. A fork PR gets `fork_pr` even for `list`. If a command seems to
have no effect, check the author, repository permissions and App installation
before posting a new comment.

Each accepted comment gets its own reply. For `create` and `destroy`,
Sandcastle edits the reply as the run progresses. The comment ID identifies
the request, so redelivery cannot start it twice. A delayed command older
than the latest accepted one can get `superseded` without starting a run.
For comments in the same second, the higher comment ID wins.

## Installation and offline checks

`sandcastle --version` prints the binary version.
`sandcastle create-app` requires an explicit public URL. Use exactly one
destination, `--bootstrap` for [Google Cloud](../how-to/install-gcp.md) or
`--data` for [a local host](../how-to/install-local.md). Both commands
work before an instance exists.

```sh
sandcastle create-app --url https://sandcastle.example.com --name acme-staging --org acme --bootstrap bootstrap/gcp
```

Omit `--org` for a personal account. The GitHub endpoints default to
`https://api.github.com` and `https://github.com`. Set `--github-api` and
`--github-web` to override them. Open the local URL the command prints and
confirm the App on GitHub. Protect the generated files as credentials.

### Validate a project

Run this example from the root of a control repository that contains your
edited `sandcastle.yaml` and the stack for `acme/infra`. Here the `web`
service has a module in a second checkout at `../web`.

```sh
sandcastle validate --config ./sandcastle.yaml --checkout acme/infra=. --checkout acme/web=../web
```

Point `--config` at the file you intend to merge. Use the exact repository
names from that file. Supply a checkout for the stack and for every service
repository that provides a module. The command checks config values, local
infrastructure code, remote module source restrictions and the
[stack contract](../how-to/stack.md). It never contacts an instance,
fetches remote code or checks live access to secrets or shared state.

### Instance commands

`sandcastle serve --settings <file>` listens on `127.0.0.1:8080` by default.
Use `--listen` to change the address. `sandcastle reconcile --settings <file>`
runs reconciliation on demand. Both read **instance settings**. Locally,
`serve` runs regular passes. On Google Cloud, a scheduled job runs
`reconcile`. The instance starts `converge`, `remove`, `root-run`,
`root-apply` and `drift-run`
itself. Use `sandcastle import` only with the recovery instructions from
[attention](results.md#attention).

## Exit codes

Client requests print YAML on standard output. The CLI writes errors to
standard error, including [refusals](errors.md) as `<code>: <message>`.
Login, installation and validation print plain text.

| Exit | Meaning |
|---|---|
| `0` | The command succeeded. For `wait`, the status is `ready` or `destroyed`. For `validate`, the final line is `no problems`. |
| `1` | A request failed, validation found problems, or `wait` returned any other status, including `converging` at timeout. |
| `2` | The command-line parser rejected the invocation, for example because a required argument was missing. |

**`wait` exits 1 on `awaiting_approval`** and prints the result block on
standard output. In a script, handle that exit explicitly and inspect
`status` before deciding whether to retry or ask for review. A successful
`status` call exits 0 even if the staging itself failed.
