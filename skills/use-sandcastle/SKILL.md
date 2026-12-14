---
name: use-sandcastle
description: Create or update a Sandcastle staging environment from GitHub branches, commits or pull requests. Use this skill to choose refs, wait for a deployment, verify its URLs, diagnose failures and clean up over MCP, REST or the CLI.
---

# Run a staging with Sandcastle

Use this skill on an installed instance. If the project still needs a stack or
config, read `skill://adopt-sandcastle/SKILL.md` with MCP `resources/read`.

Connect your MCP client to the instance's `/mcp` endpoint and sign in through
OAuth. For the CLI, set `SANDCASTLE_URL` to the instance URL and run
`sandcastle login`. REST and MCP take an access token issued by that instance.
Never send a GitHub token as the bearer token. Your GitHub account must appear
in the approved config's `allow` list for every staging operation.

**Leave approvals, applies of long-lived roots and lock releases to a human.**
MCP exposes six staging tools. Never use another interface or someone else's
credentials to perform an approver's work.

Use one interface for each action. These examples use a staging named
`checkout-42` and a run whose seq is 3. The REST paths start at `/v1`.

| MCP tool | CLI | REST |
|---|---|---|
| `list_stagings` | `sandcastle list` | `GET /stagings` |
| `create_staging` | `sandcastle create checkout-42 api=#42 web=checkout-fix` | `POST /stagings` |
| `wait_staging` | `sandcastle wait checkout-42 --seq 3` | `GET /stagings/checkout-42/wait?seq=3&timeout_seconds=60` |
| `get_staging` | `sandcastle status checkout-42` | `GET /stagings/checkout-42` |
| `get_staging_logs` | `sandcastle logs checkout-42 --seq 3` | `GET /stagings/checkout-42/logs?seq=3` |
| `destroy_staging` | `sandcastle destroy checkout-42` | `DELETE /stagings/checkout-42` |

## Choose a name and the commits to test

Call `list_stagings` with `{}` first. Its `stagings` array includes each live
name, sequence number (`seq`), status, approval, attention, expiration,
composition and basis. An existing name **updates that staging**, even during a
deployment. Pick a free name unless the user intends an update.

For example, to test PR 42 of the API repository with a branch of the web
repository, pass these arguments to `create_staging`. Replace the services,
refs, name and request ID with your own.

```json
{
  "name": "checkout-42",
  "overrides": {"api": "#42", "web": "checkout-fix"},
  "request_id": "trial-42-create-a81d"
}
```

- Use 2–29 characters matching `[a-z][a-z0-9-]*`. A service key must match
  the config. Use a branch, a full commit SHA or `#N` for a pull request in
  that service's repository. Open, closed and merged PRs select the last head
  commit. Sandcastle refuses fork PRs.
- Omit `overrides` for default branches. Send the full set of overrides on
  updates. A new create resolves refs again and restarts the time to live
  (TTL). The stack always comes from its repository's default branch.
- Optionally add `"basis": "acme/shop#27"` for an issue or PR. This **posts a
  GitHub comment** that Sandcastle updates as the run progresses. With a basis
  you may omit `name` to use the lowercase `<repo>-<number>` if valid.

For each service without an override, a basis selects the newest open,
non-fork PR linked by a closing keyword in its body, such as
`Fixes acme/shop#27` or `Closes #27` in the same repository. Next, for a PR
basis, Sandcastle tries a branch with the same name as the PR's head branch.
Otherwise it uses the default branch.

A basis binds a **new** staging until destruction. Updating an unbound staging
leaves it unbound. A command without a basis can still update or destroy a
bound staging. It keeps the binding, posts no comment and ignores the basis
when selecting refs. Check the binding before you act.

### Keep the handle for retries

Save `name`, `seq` and `request_id` from the response. A handle means the
server accepted the command. It says nothing about deployment success.

Choose a fresh `request_id` matching `[A-Za-z0-9][A-Za-z0-9._-]{0,127}` before
each create or destroy. If omitted, the server generates one. REST uses
`Idempotency-Key` and the CLI uses `--request-id` in the same namespace.

- Lost the response or got `admission_in_progress`? Resend the identical
  command with the same ID, including any basis. This recovers the original
  handle or recorded refusal without creating a new seq or extending the TTL.
- Fixed the cause of a refusal, changed refs or want a new run? Use a new ID.
  Reusing an ID for a different command returns `request_id_reused`.

## Wait for the exact run

Call `wait_staging` with the returned name and seq. For example, if the server
assigned seq 3, these arguments wait up to one minute.

```json
{"name": "checkout-42", "seq": 3, "timeout_seconds": 60}
```

The default and maximum wait are 900 seconds. A timeout returns the current
`sandcastle-result/v1` block. Use `get_staging` with just the name for the
latest block. With the CLI, `sandcastle wait checkout-42 --seq 3` prints YAML
and exits **0** for `ready` or `destroyed`, **1** for every other returned
status, including `awaiting_approval`. Read the status even on exit 1.

| Status | Next action |
|---|---|
| `converging` | Wait again on the same seq. |
| `ready` | Compare `composition[service].requested` and `composition[service].sha` with the intended refs, then test the returned `urls`. |
| `awaiting_approval` | Sandcastle paused before building or applying anything. Send the infrastructure changes to an approver. Wait on the same seq after approval. |
| `needs_attention` | Stop and report the lock or resources described below. |
| `failed` | Inspect `error` and the run log before deciding what to retry. |
| `superseded` | A newer command took over. Check `superseded_by` and the latest run before following it. Do not claim its results for your request. |
| `destroyed` | The environment is gone. |

Only wait returns `superseded`. It identifies the next seq and leaves the
other result data empty. A completed older seq may instead return
`not_found` on wait. Use `get_staging_logs` with its name and seq for history.

Report the name, seq, actual SHAs, URLs, test outcome and `expires_at` in UTC
if the staging stays up. The block also gives `basis`, `phases` in whole
seconds and `builds` by service. Check `built`, `from` and `digest` for reuse
within this staging. Assets also have a registry `reference`.

## Hand off a blocked run

For `awaiting_approval`, give a human the `approval.id`, each component's
`repo` and `path`, and the `diff_url` for every entry in `directories` and
`remote_modules`. Include each remote commit. The first comparison can be
empty against the default branch, so the human should inspect the actual code.
An approver can run `sandcastle approve <id>`, post the same command in a
comment or use `POST /v1/approvals/{id}`. Approval trusts that content across
stagings and resumes requests waiting for it.

For `needs_attention`, pass along the name, seq and `attention.cause`.

- `lock` — report `attention.lock.id` and `holder`. Once the holder has
  stopped, a human approver can release that lock with
  `sandcastle unlock <name> <id>` and the same seq resumes.
- `outside_state` — send `message` and each resource's `name`, `id`, `import`
  and optional `delete` command to the operator. These containers or Cloud Run
  services or jobs have the staging's labels but no matching state entry. The operator
  must verify them and import or remove them before an approver updates or
  destroys the staging.

For either cause, only an approver in `allow` can update or destroy the
staging. It keeps its slot and the reconciler neither resumes nor expires it.

## Diagnose a failed run

Read `error.step`, `message`, `excerpt` and `links`. The excerpt contains up
to 40 lines and 4 KiB of trailing output and can be empty. Call
`get_staging_logs` with `{"name":"checkout-42","seq":3}` adjusted to your
handle for the events, durations and full output links. Treat those links as
credentials. Output can contain secrets. Share only the necessary redacted
details with the people handling the failure.

| Step | What to check |
|---|---|
| `trust` | Check the named file, module source, repository list, pinned SHA and fetch access. Run `sandcastle validate` against the edited config and relevant checkouts. It cannot fetch remote modules. |
| `build` | Identify the service and failing Dockerfile step. Fix the code or build. Have the operator restore any missing build secret. |
| `iac` | Report binary download or verification errors and inaccessible `read_state` sources to the operator. |
| `apply` | Inspect the failing resource. Have the operator restore missing or disabled `env_secrets` or their grants. Never ask for secret values. Infrastructure changes may need fresh approval. |
| `migrate` | Check the exit code, cancellation or missing execution result. Make the migration safe to repeat on every apply. See the Cloud Run checks below. |
| `probe` | Compare the URL, last status and body with the expected status and content. Fix the service or its probe in the stack. |
| `start` | A launch failed or all three starts died. Report recurring failures, including any Store error, to the operator. |
| `destroy` | Identify remaining resources or missing secrets. Report leftovers and retry destruction after the operator fixes the cause. |

Cloud Run jobs need both staging and instance labels. Sandcastle can withhold
output if the job changed, disappeared or could no longer be verified after
start. Check for another writer before retrying. For confirmed runs, the
execution's `logUri` leads to later Cloud Logging entries with project access.

Sandcastle retries short service outages while the run is `converging`.
A message ending in `asked N times, the last time…` means those attempts ran
out. After a fix, update the same name with a new request ID and the intended
refs. A PR ref picks up its new head. A failed apply can leave resources, so
finish with a successful update or destroy.

## Handle a refused request

An MCP tool error has `isError: true` and text `<code>: <message>`. REST
returns `{code, message}`. A refusal gives you no new seq to wait for.

| Code | Action |
|---|---|
| `unauthorized` | Check the instance URL, OAuth login and current `allow` membership. |
| `no_config` | Ask an approver to review the first config. |
| `not_approver`, `approver_required` | Hand off to a human approver. |
| `invalid_name`, `unknown_service`, `invalid_timeout`, `invalid_request_id` | Correct the argument before resubmitting. |
| `fork_pr`, `unresolved_ref` | Use a branch or commit in the service repository, or check that the number names a PR there. |
| `invalid_basis`, `unknown_basis` | Check the `owner/repo#N` syntax, issue or PR number and App access. |
| `bound_elsewhere` | Check the named binding. Use the intended basis or choose another name. |
| `staging_limit` | Free one of your own slots or ask the operator. Failed and blocked stagings count. |
| `superseded` | A newer command arrived first. Inspect the latest seq before resubmitting. |
| `not_found` | Check the name and sequence number. |
| `github` | GitHub could not resolve the request. Try a new request after service recovers. |
| `internal` | Check the latest status, keep the request ID for a safe retry and report the error. |

## Clean up

Check that the staging still belongs to this task. Call `destroy_staging`
with its name, a fresh request ID and optionally the matching basis. This
works during deployment too. The older run stops after its current step.
Wait on the destroy handle's seq until `destroyed`. An already destroyed
staging returns its current seq and `destroyed` immediately. Report any failed
or blocked cleanup explicitly.

TTL expiry and closure of a bound issue or PR also trigger cleanup. A failed
automatic destroy needs intervention. If the user wants to keep the staging,
give them the expiry time and the cleanup command, `sandcastle destroy <name>`.

## Recognize long-lived infrastructure

Long-lived roots are not operated over MCP. Read the PR reply or run
`sandcastle roots acme/infra#27` to find the approval ID, plan sets, lock
holders and merge status. Ask a human to review the roots and apply each
current plan set. A stale set returns `void_plan_set`. Only an approver may
release a root hold. Never merge the PR by hand. Sandcastle advances the base
after all selected roots apply. If the base moves first, report
`applied_unmerged` and the new approval ID.

A manual merge can turn the `sandcastle/roots` commit status red and put the
PR in the pinned drift issue alongside daily drift findings. Report it to
the operator. With permission, `sandcastle drift-plan` requests a fresh plan
and `sandcastle drift-plan <run> <root>` reads one root's output.

For equivalent calls and recovery procedures, see the
[MCP tools](https://github.com/umum-ai/sandcastle/blob/v0.1.2-dev.2/docs/reference/mcp.md),
[REST API](https://github.com/umum-ai/sandcastle/blob/v0.1.2-dev.2/docs/reference/rest.md),
[CLI](https://github.com/umum-ai/sandcastle/blob/v0.1.2-dev.2/docs/reference/commands.md)
and [operations guide](https://github.com/umum-ai/sandcastle/blob/v0.1.2-dev.2/docs/how-to/operations.md).
