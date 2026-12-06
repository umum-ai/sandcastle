# REST

The REST API under `/v1` (PRD §6.2): its calls, the requests it takes,
idempotency and the one table of its error codes.

REST is under `/v1`, over the same core operations as the MCP tools, each call
doing what its tool does and answering the same content as JSON (PRD §6.2).
Every route but `/v1/health` needs `Authorization: Bearer <Sandcastle access
token>` (of either flow; never a GitHub token), and that check comes first:
without a valid token any path, method or body under `/v1`, known or not, gets
401 with the same `WWW-Authenticate: Bearer resource_metadata=…` challenge as
`/mcp` and the error `unauthorized`. A valid token is a live one of this
instance for an account in the current config's `allow`, read at each call;
on `GET /v1/config`, `POST /v1/config/{id}` and `POST /v1/approvals/{id}` an
approver's passes too, in `allow` or not, and while nothing is approved.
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
| `POST /v1/stagings`, body `{"name": …, "overrides": {svc: ref}}` (`overrides` optional) | `create_staging` | handle `{name, seq, request_id}` |
| `DELETE /v1/stagings/{name}` | `destroy_staging` | handle `{name, seq, status, request_id}` |
| `GET /v1/stagings/{name}` | `get_staging` | `sandcastle-result/v1` block of the latest seq |
| `GET /v1/stagings/{name}/wait?seq=N&timeout_seconds=T` (`T` at most 900, default 900) | `wait_staging` | result block: terminal, current at the timeout, or `superseded` at once |
| `GET /v1/stagings/{name}/logs?seq=N` | `get_staging_logs` | `{name, seq, events}` |
| `GET /v1/stagings` | `list_stagings` | `{"stagings": [{name, seq, status, approval, expires_at}]}` |
| `GET /v1/config` (any authenticated caller) | none: never over MCP | `{current: {id, commit} \| null, pending: {id, commit, link, problems: [..]} \| null}`: the current config (null while nothing is approved) and the pending one (null when the control repository's file is the current config's); `link` opens the file at `commit` on GitHub's web (`github.web`, else `github.url`), `problems` are what `sandcastle validate` reports on it as a config (none: it can be approved) |
| `POST /v1/config/{id}` (body ignored; approvers only) | none: never over MCP | the config made current, `{id, commit}`; it applies from the next call |
| `POST /v1/approvals/{id}` (no body) | none: never over MCP | `{id, components: [{repo, path, directories: [{path, diff_url}], remote_modules: [{repo, commit, path, diff_url}]}], restarted: [{name, seq}]}` (`remote_modules`, each directory of a remote module the component reaches at its pinned commit, absent when there is none) |

Who may approve, and what an approval does: [trust](trust.md#approvals); a
config's approval: [trust](trust.md#config-approval). A staging operation
(create, destroy, get, list, wait, logs) while no config is approved is
refused `no_config`; `/v1/health`, the metadata and the OAuth endpoints
answer, and so do the three routes above.

The steps of a run, as a failure's `step`, the events' `started`/`ended` and
the result block's `phases` name them: `resolve`, `trust`, `build`, `iac`,
`apply`, `migrate`, `probe`; a destroy's `destroy`, with an `iac` within it
for each bundle it runs. Besides the steps' events, a run logs among others
`apply_bundle`, `destroy_bundle`, `asset_pushed`, `asset_pulled`, and the IaC
binary's `iac_downloaded` (`binary`, `version`, `url`, `checksum`: the
archive's published SHA-256) or `iac_reused` (`binary`, `version`,
`checksum`: the executable's) ([bundles](bundles.md#the-iac-binary)).

## Requests and idempotency

A success is 200. The body of a create is JSON whatever its `Content-Type`; an
unknown field in it or in a query is refused. HEAD on a GET route answers the
GET's status and headers without a body. `Idempotency-Key` on a create or a
destroy is the command's request id with MCP's rules, in one namespace with
MCP's `request_id`: `[A-Za-z0-9][A-Za-z0-9._-]{0,127}` (any other value,
non-UTF-8 or sent twice: `invalid_request_id`); the same key with the same
command answers the first answer again (the handle or the refusal) and admits
nothing; with another command, `request_id_reused`, and nothing changes.
Without it the server makes the id, which the handle answers. A REST command's
receipt records the surface `api`, or `cli` when the request carries the CLI's
mark `Sandcastle-Surface: cli` ([the CLI](cli.md)).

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
| `invalid_body` | 400 | the create's body is not the JSON object above |
| `invalid_query` | 400 | a query field missing, malformed or unknown |
| `invalid_path` | 400 | the name's segment, decoded, is not UTF-8 or not of `[A-Za-z0-9._-]` (or starts with `.`) |
| `unauthorized` | 401 | no valid Sandcastle token (with the Bearer challenge) |
| `not_approver` | 403 | an approval (of IaC or of a config) from an account that is no approver; nothing changes |
| `not_found` | 404 | no such staging, or no such seq of it |
| `unknown_approval` | 404 | no staging waits for approval on this id (unknown or stale) |
| `unknown_config` | 404 | `approve-config` of an id that was never pending |
| `unknown_route` | 404 | no such path under `/v1` |
| `method_not_allowed` | 405 | the path has no such method |
| `staging_limit` | 409 | a new staging while `limits.stagings` are live |
| `admission_in_progress` | 409 | another process admits this request id now: retry |
| `stale_config` | 409 | `approve-config` of an id that was pending and no longer is (a pass superseded or withdrew it, or it was approved) |
| `no_config` | 409 | a staging operation (create, destroy, get, list, wait, logs; over MCP too) while no config is approved: `no config is approved yet: …` |
| `unresolved_ref` | 422 | a ref names no branch or commit |
| `request_id_reused` | 422 | the request id was used for another command |
| `config_problems` | 422 | `approve-config` of the pending config while it has problems, each named in the message; the current config is unchanged |
| `internal` | 500 | Sandcastle failed (the Store, the executor) |
| `github` | 502 | GitHub did not answer a resolve |

A call of each route on the stand:
[demo/README.md](../demo/README.md#rest-on-the-stand).
