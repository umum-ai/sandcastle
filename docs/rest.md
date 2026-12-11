# REST

The REST API serves JSON under `/v1` over HTTPS. Its staging routes
share core operations and results with the six MCP tools. The CLI uses
these routes. To stop a deployment, issue a new create or destroy. To
start with a fresh incarnation, destroy and then create. There is no
separate cancel, recreate or database reset operation.
`GET /v1/health` answers `{"status": "ok", "version": "<version>"}`, the version
of the `serve` that answers, with no token.
Every other route needs `Authorization: Bearer <Sandcastle access
token>` (of either flow; never a GitHub token), and that check comes first:
without a valid token any path, method or body under `/v1`, known or not, gets
401 with the same `WWW-Authenticate: Bearer resource_metadata=…` challenge as
`/mcp` and the error `unauthorized`. A valid token is a live one of this
instance for an account in the current config's `allow`, read at each call;
on `GET /v1/config`, `POST /v1/config/{id}`, `POST /v1/approvals/{id}`,
`POST /v1/plan-sets/{id}/apply`,
`POST /v1/root-locks/{owner}/{repo}/{root}/unlock`,
`POST /v1/drift-plans` and
`POST /v1/stagings/{name}/unlock/{lock}` an approver's passes too, in `allow`
or not, and while nothing is approved.
Being an approver grants no staging operation: those routes still need
`allow`. While no config is approved, any live token of the instance passes
the check of the staging routes, which refuse the call `no_config` (only an
approver can hold one then: [authentication](auth.md#nothing-approved)).
Links to full output in answers are
absolute under the instance settings' `public_url`, made by the same code as
MCP's (`sandcastle-server`'s `links.rs`).

## Calls

| Call | MCP tool | Answer |
|---|---|---|
| `POST /v1/stagings`, body `{"name": …, "overrides": {svc: ref}, "basis": "owner/repo#N"}` (`overrides` optional; a ref is a branch, a commit SHA or `#N`, a [pull request](github.md#pull-request-refs); `basis` optional, an issue or pull request, and `name` optional only with it: [a basis on the other surfaces](github.md#a-basis-on-the-other-surfaces)) | `create_staging` | handle `{name, seq, request_id}` |
| `DELETE /v1/stagings/{name}`, optionally `?basis=owner/repo%23N` (the `#` encoded) | `destroy_staging` | handle `{name, seq, status, request_id}` |
| `GET /v1/stagings/{name}` | `get_staging` | `sandcastle-result/v1` block of the latest seq (`attention` set while it is `needs_attention`; `basis`, the issue or pull request `owner/repo#N` the command that created the staging's incarnation named, by comment or over any surface, or null: [GitHub](github.md#binding)) |
| `GET /v1/stagings/{name}/wait?seq=N&timeout_seconds=T` (`T` at most 900, default 900) | `wait_staging` | result block: terminal (`awaiting_approval` and `needs_attention` among them: at once), current at the timeout, or `superseded` at once (`basis` null, as every field but its identifiers and `superseded_by`) |
| `GET /v1/stagings/{name}/logs?seq=N` | `get_staging_logs` | `{name, seq, events}` |
| `GET /v1/stagings` | `list_stagings` | `{"stagings": [{name, seq, status, approval, attention, expires_at, composition, basis}]}` (`basis` as `get`'s, or null) |
| `GET /v1/config` (any authenticated caller) | none: never over MCP | `{current: {id, commit} \| null, pending: {id, commit, link, problems: [..]} \| null}`: the current config (null while nothing is approved) and the pending one (null when the control repository's file is the current config's); `link` opens the file at `commit` on GitHub's web (`github.web`, else `github.url`), `problems` are what `sandcastle validate` reports on it as a config, offline and, when there are none, its reach problems `env_secrets.<VAR>: <why, naming the secret>` and `build_secrets.<id>: <why, naming the source>` (a secret of the config's `env_secrets`, or a source of its `build_secrets`, that the instance cannot reach, judged again by every pass, so they change while `id` stays) (none: it can be approved, but on `gcp` `approve-config` still refuses it `config_problems` when its repositories span two installations of the GitHub App, which only the approval asks GitHub: [trust](trust.md#config-approval)) |
| `POST /v1/config/{id}` (body ignored; approvers only) | none: never over MCP | the config made current, `{id, commit}`; it applies from the next call |
| `POST /v1/approvals/{id}` (no body) | none: never over MCP | of a pending manifest's id: `{id, components: [{repo, path, directories: [{path, diff_url}], remote_modules: [{repo, commit, path, diff_url}]}], restarted: [{name, seq}]}` (`remote_modules`, each directory of a remote module the component reaches at its pinned commit, absent when there is none); of a PR's root approval id ([roots](roots.md#approval)): `{id, basis, head, base, base_sha, roots, by}`, the PR approved, its head, base branch and that branch's commit, its selected roots in `depends_on` order and the approver |
| `POST /v1/stagings/{name}/unlock/{lock}` (no body; approvers only) | none: never over MCP | `{name, seq, lock: {id, holder}}`: the staging and the seq that goes on, converging again, and the lock it waited on (`attention.lock`) |
| `POST /v1/plan-sets/{id}/apply` (no body; approvers only) | none: never over MCP | `{id, basis, roots, by}`: the plan set, its PR (`owner/repo#N`), the roots it applies in `depends_on` order and the approver; the admission is written and a pass starts the apply run ([root applies](root-applies.md#apply)) |
| `GET /v1/roots/{owner}/{repo}/{number}` (approvers and accounts of `allow`) | none: never over MCP | `{basis, head, base, base_sha, approval, approved, approved_by, roots: [{root, state, set, merge_commit, holder, holder_url, waits_for, waits_for_url}], sets: [{id, state, roots}], merge_commit, merged, github: {merged, base_tip} \| null}`: a PR's roots, each selected root's state in `depends_on` order, its plan sets, Sandcastle's merge record and GitHub's view of the PR as read ([roots](roots.md#the-roots-status)) |
| `POST /v1/root-locks/{owner}/{repo}/{root}/unlock` (no body; approvers only; `Idempotency-Key` its request id) | none: never over MCP | `{repo, root, pr, set, by, at, replanned, approval}`: the root released, the PR that held it and the set whose admission took it, the approver and when, whether the root is planned again for that PR, and that PR's approval id then ([root locks](root-locks.md#unlock)); the same request again answers the same |
| `POST /v1/drift-plans` (no body; approvers and accounts of `allow`) | none: never over MCP | `{run, running, roots, skipped}`: the drift plan started now, or the one under way (`running` true), the roots it plans and those skipped with the PR holding each ([root drift](root-drift.md#the-daily-drift-plan)) |
| `GET /v1/drift-plans/{run}/{root}` (accounts of `allow`) | none: never over MCP | `{run, root, repo, commit, at, state, output}`: a root's plan in a drift run, `state` `clear`, `drifted` or `failed` ([root drift](root-drift.md#the-output-of-a-drift-plan)); `not_found` 7 days after the drift issue linked it last |

Who may approve, and what an approval does: [trust](trust.md#approvals); a
config's approval: [trust](trust.md#config-approval). See [the state
lock](bundles.md#the-state-lock) for the generation check and how an approver
can clear `needs_attention`. A staging operation
(create, destroy, get, list, wait, logs) while no config is approved is
refused `no_config`; `/v1/health`, the metadata and the OAuth endpoints
remain available.

## Staging results

The [result block](guide/commands.md#the-result-block) is
`sandcastle-result/v1`, defined by `ResultBlock` in `sandcastle-core`.
`get` and `list` show current state. Only `wait` synthesizes a
`superseded` result for an older seq. It names the **next** admitted seq
as `superseded_by`, even if several followed. Apart from version, name,
seq, status and that pointer, its fields are empty or null. A stale command
refused before admission instead gets the 409 below.

To follow progress, read the step events through `logs`. The result
itself has no separate current-step field. The composition identifies each service by requested ref and commit SHA.
Each entry in `builds` has the artifact digest and the originating name
and seq in the same incarnation. **Open question.** Should the result also
have a top-level `digest`? No input or algorithm is defined for it and the
server emits no such field. For pending approvals, compare links are
`diff_url` values on entries in each component's `directories` and optional
`remote_modules`.

An execution failure includes the step, message, the final 40 lines of tool
output capped at 4 KiB, and links to full output when available. For a
probe, the excerpt identifies the URL and last response or timeout.
The event log at `events/<name>/<seq>` has a 256 KiB budget. To preserve
the failure and end, `EventLog::bound` drops intermediate step events and
records the count in `truncated`. This does not enforce a hard maximum
when the retained events alone exceed the budget.

The Store keeps tool output under `logs/<name>/<seq>/<id>`, whole up to
16 MiB, then the first and last 8 MiB with a cut marker. Never store
sensitive output such as `tofu output -json`. The instance serves one
output per [capability URL](auth.md#the-link-password) as read-only UTF-8
text. Cloud Build links go directly to the builder. Destroy currently
leaves history readable. Owner decision 2 permits future cleanup.

The steps of a run, as a failure's `step`, the events' `started`/`ended` and
the result block's `phases` name them: `resolve`, `trust`, `build`, `iac`,
`apply`, `migrate`, `probe`; a destroy's `destroy`, with an `iac` within it
for each bundle it runs. Besides the steps' events, a run logs among others
`apply_bundle`, `destroy_bundle`, `asset_pushed`, `asset_pulled`, and the IaC
binary's `iac_downloaded` (`binary`, `version`, `url`, `checksum`: the
archive's published SHA-256) or `iac_reused` (`binary`, `version`,
`checksum`: the executable's) ([bundles](bundles.md#the-iac-binary)). Each
start of an execution logs `execution_started` (`start`, `by`); one that
died ends with `dead_holder` (`start`, `holder`), or with `lost_start`
(`start`) when its launcher died with it before anyone recorded it
([architecture](architecture.md#the-reconciler)). The destroy of an expired
staging opens with `expired` (`by`: the pass and its process). Around
the state's lock ([bundles](bundles.md#the-state-lock)) it logs
`lock_released` (`lock`, `generation`, `holder`: a dead execution's record, or
the one an approver unlocked, deleted), `needs_attention` (the `attention`
object, of either cause, with the same `resources` for `outside_state`:
nothing was applied or destroyed) and `unlocked` (`lock`,
`generation`, `by`: an approver's `unlock`, the seq goes on).

## Requests and idempotency

A success is 200. The body of a create is JSON whatever its `Content-Type`; an
unknown field in it or in a query is refused. HEAD on a GET route answers the
GET's status and headers without a body. `Idempotency-Key` on a plan set's
apply is its request id under the same rules: the same key from the same
account answers that apply's admission again, whatever happened since
([root applies](root-applies.md#apply)). `Idempotency-Key` on a create or a
destroy is the command's request id with MCP's rules, in one namespace with
MCP's `request_id`: `[A-Za-z0-9][A-Za-z0-9._-]{0,127}` (any other value,
non-UTF-8 or sent twice: `invalid_request_id`). Retrying the same operation,
name, overrides and basis from the same account returns its original handle
or admission refusal, even after destruction or supersession. A different
command returns `request_id_reused` and changes nothing. Without a key
the server makes one. A handle includes the id and a refusal omits it.

**Open question.** Should an identical retry by a different allowed account
be refused? The receipt records the original actor, but `Command::same`
compares only the four command fields. Today another allowed account gets
the same stored answer and no new command is admitted.

A REST command's receipt records the surface `api`, or `cli` when the request carries the CLI's
mark `Sandcastle-Surface: cli` ([the CLI](cli.md)); a command by comment's,
`comment`, under the comment's id, in the same namespace; the basis is part
of the command, so the same key with another basis is `request_id_reused`.
A REST create or destroy without a basis may update or destroy a staging
bound to an issue or a pull request, which keeps its basis; such an update
composes from its overrides and default branches, never from that basis
([GitHub](github.md#composition-from-a-basis)). One with a basis is
[the command a comment on it gives](github.md#a-basis-on-the-other-surfaces).

## Errors

Every refusal or failure under `/v1` is `{"code": …, "message": …}` under the
status of this table (HEAD: the status and headers alone). This is the one
table of REST's codes; a code missing from it answers 500 in the same shape.
Over MCP the same `OpError` codes stay the text `<code>: <message>`.

| Code | Status | When |
|---|---|---|
| `invalid_name` | 400 | the name is not `[a-z][a-z0-9-]*` of 2–29 characters |
| `unknown_service` | 400 | an override names a service the current config lacks |
| `invalid_request_id` | 400 | the `Idempotency-Key` is malformed, not UTF-8 or repeated |
| `invalid_timeout` | 400 | `timeout_seconds` over 900 |
| `invalid_body` | 400 | the create's body is not the JSON object above, or names no staging and gives no basis |
| `invalid_basis` | 400 | a create's or destroy's `basis` (REST, MCP, the CLI's `--basis`) is not `owner/repo#N` (an owner and a repository of `[A-Za-z0-9._-]`, a positive decimal number); nothing is written |
| `invalid_query` | 400 | a query field missing, malformed or unknown |
| `invalid_path` | 400 | the name's segment, decoded, is not UTF-8 or not of `[A-Za-z0-9._-]` (or starts with `.`); a PR's number that is no number |
| `unauthorized` | 401 | no valid Sandcastle token (with the Bearer challenge) |
| `not_approver` | 403 | an approval (of IaC, of a PR's roots or of a config), an `apply` of a plan set or an `unlock` from an account that is no approver; nothing changes |
| `not_found` | 404 | no such staging, or no such seq of it; no roots recorded of the PR a roots' read names |
| `unknown_approval` | 404 | no staging waits for approval on this id (unknown or stale) |
| `unknown_config` | 404 | `approve-config` of an id that was never pending |
| `unknown_plan_set` | 404 | `apply` of an id no PR shows; nothing changes ([root applies](root-applies.md#apply)) |
| `unknown_route` | 404 | no such path under `/v1` |
| `method_not_allowed` | 405 | the path has no such method |
| `staging_limit` | 409 | a new staging while `limits.stagings` are live |
| `admission_in_progress` | 409 | another process admits this request id now: retry |
| `stale_config` | 409 | `approve-config` of an id that was pending and no longer is (a pass superseded or withdrew it, or it was approved and another config is current since) |
| `already_current` | 409 | `approve-config` (REST, the CLI, a comment) of the id of the config that is current now: `<id> is already the current config: nothing changed` |
| `no_config` | 409 | a staging operation (create, destroy, get, list, wait, logs; over MCP too) while no config is approved: `no config is approved yet: …` |
| `approver_required` | 409 | a create (an update) or a destroy, over MCP too, of a staging in `needs_attention` from an account that is no approver: the message says an approver must act and names the cause as the journal recorded it when the seq stopped: the lock's id and holder with the `unlock` command, saying that an approver's update or destroy reads the lock again (it may since be gone); or each container outside the state by name and id; nothing changes |
| `not_waiting_on_lock` | 409 | `unlock` of a staging whose latest seq is not in `needs_attention` for a lock (a ready one, or one needing attention for containers outside its state, say); nothing changes |
| `bound_elsewhere` | 409 | a create or destroy with a basis (by comment, or given over REST, MCP or the CLI) other than the issue or pull request the live staging is bound to (between issues, between PRs, and between an issue and a PR); the message names the bound basis, nothing changes and no comment is written ([GitHub](github.md#binding)); a command without a basis is never refused it. By comment it is answered in the reply |
| `superseded` | 409 | a create or destroy issued before the newest command admitted for the staging (an older second, or by comment a lower comment id of the same second: [GitHub](github.md#the-newest-command-wins)); the message names the newest seq; its receipt ends `superseded`, no seq is allocated, nothing changes |
| `void_approval` | 409 | an approval of a PR's root approval id that a push, or a base moved under it, made void ([roots](roots.md#approval)); nothing changes |
| `wrong_basis` | 409 | by comment, an approval of a PR's root approval id, or an `apply` of its plan set, given on another issue or pull request than that PR; the message names the PR; nothing changes |
| `void_plan_set` | 409 | `apply` of a plan set of an approval a push, or a base moved under it, made void, or one a newer plan set of the same PR voided ([root runs](root-runs.md#dependent-sets)), or one another admission took a root of since it was planned ([root locks](root-locks.md#the-holds)); nothing changes, and the command that applied it, retried, still answers its admission |
| `nothing_to_apply` | 409 | `apply` of a plan set with a failed plan; nothing changes |
| `root_held` | 409 | `apply` of a plan set holding a root another pull request holds ([root locks](root-locks.md#the-holds)); the message names that PR; nothing is admitted or held |
| `root_not_held` | 409 | `unlock` of a root no pull request holds ([root locks](root-locks.md#unlock)); nothing changes |
| `root_applying` | 409 | `unlock` of a root whose holding apply has a root with no outcome yet (admitted, queued or running) ([root locks](root-locks.md#unlock)); nothing changes |
| `no_roots` | 409 | a drift plan asked for while the config in effect has no `roots` ([root drift](root-drift.md)) |
| `plan_set_applied` | 409 | `apply` of a plan set whose apply run was claimed (applying, applied, failed or interrupted); nothing changes |
| `wrong_lock` | 409 | `unlock` with a lock id other than the one the waiting seq names; nothing changes |
| `stale_lock` | 409 | `unlock` while the record now on the state is gone, or has another id or generation (a replacement with the same id included; the backend is read at each call); nothing changes |
| `unresolved_ref` | 422 | a ref names no branch or commit, or an override `#N` no pull request of the service's repository (an issue's number included, and a number past `u64`, never resolved as a branch) |
| `fork_pr` | 422 | an override `#N`, or the basis of a create or destroy over REST, MCP or the CLI, names a pull request whose head lives in a fork: fork PRs are not deployed ([GitHub](github.md#pull-request-refs)); nothing is admitted or changed, and no comment is written. By comment, every command on a fork's pull request is answered `fork_pr` in its reply, nothing admitted ([GitHub](github.md#which-comments-are-commands)) |
| `unknown_basis` | 422 | GitHub shows no issue or pull request of the basis's number in its repository (its issues API answers 404 or 410: no such number, or a repository Sandcastle may not read); nothing is admitted or changed, and no comment is written |
| `request_id_reused` | 422 | the request id was used for another command |
| `config_problems` | 422 | `approve-config` of the pending config while it has problems, each named in the message (its reach problems are judged anew at the approval, whatever the last pass showed); on `gcp` also of one without problems whose repositories span more than one installation of the GitHub App (`its repositories span 2 installations of the GitHub App, …: installation 1 holds …; installation 2 holds …`); the current config is unchanged, nothing starts |
| `internal` | 500 | Sandcastle failed (the Store, the executor) |
| `github_unavailable` | 502 | GitHub, or the service that runs the executions, did not answer an approval of a PR's roots, an apply, the roots' status or the start of a drift plan; a drift plan claimed meanwhile goes on if its run was started ([root drift](root-drift.md#the-daily-drift-plan)) |
| `github` | 502 | GitHub did not answer a resolve: a ref, a default branch, the read of a basis (whether it is an issue or a pull request, and a PR's head), the read of a service repository's open PRs (for the PRs linked to a basis), or the lookup of a service's branch named like the basis PR's head branch ([GitHub](github.md#composition-from-a-basis)); nothing is admitted. On `gcp`, `approve-config` when the App's lookup of a repository's installation fails (GitHub's error or no answer, or the App not installed there); nothing is approved |

A call of each route on the stand:
[demo/rest-cli.md](../demo/rest-cli.md#rest-on-the-stand); `unlock` and the
refusals around `needs_attention`:
[a foreign lock on the stand](../demo/locks.md#a-foreign-lock-on-the-stand)
and [containers outside the state on the stand](../demo/locks.md#containers-outside-the-state-on-the-stand).
