# REST API

Use the instance's public URL as the base for every path on this page.
`GET /v1/health` works without a token and returns
`{"status":"ok","version":"<version>"}`. A successful request under `/v1`
returns HTTP 200 and JSON. On a GET route, HEAD returns the same status
and headers with no body.

**Check the staging's status separately.** A successful create returns a
handle for work in progress. Even a failed deployment returns HTTP 200 when
you read its result. For a rejected request, see [Error codes](errors.md).

## Authentication

Send `Authorization: Bearer <token>` with each protected request to
`/v1` and [`/mcp`](mcp.md). Both accept a Sandcastle access token issued
by this instance. It expires in one hour. The instance checks access on
each call, so a change to the approved config can take effect before expiry.

- Accounts in [`allow`](configuration.md) can run staging operations,
  read drift output and use MCP.
- Both those accounts and approvers can read the config and pull request
  status and start a drift plan.
- Only approvers can approve a config or infrastructure change, apply a
  plan set or release a lock. An approver also needs `allow` to create,
  update or destroy a staging, including one in `needs_attention`.

Before the first config approval, only approvers can get tokens. Staging
operations then return `no_config`. A missing, expired or ineligible token
gets HTTP 401 before the server checks your path, method or body.
The `WWW-Authenticate` challenge points to
`/.well-known/oauth-protected-resource`. See the
[security model](../concepts/security.md) for how to choose approvers.

### Exchange a GitHub token

For a script, send a form to `POST /oauth/token`. Sandcastle asks GitHub
which account owns the token and discards it. The response contains
`access_token`, `token_type` (`Bearer`), `expires_in` (3600 seconds) and
`issued_token_type` (`urn:ietf:params:oauth:token-type:access_token`). Repeat
the exchange when it expires. This grant has no refresh token.

The following example uses a signed-in GitHub CLI, curl and jq. Set
`SANDCASTLE_URL` to your trusted instance URL without a trailing slash.
Use HTTPS for a remote instance.
Use a shell with tracing off. Both credentials pass to curl through standard
input. The helper sends the access token only to your instance.

```sh
token=$(
  gh auth token | tr -d '\r\n' |
    curl -sS "${SANDCASTLE_URL:?Set the instance URL}/oauth/token" \
      --data-urlencode 'grant_type=urn:ietf:params:oauth:grant-type:token-exchange' \
      --data-urlencode 'subject_token_type=urn:ietf:params:oauth:token-type:access_token' \
      --data-urlencode 'subject_token@-' |
    jq -er '.access_token // error(.error_description)'
)

sandcastle_api() {
  request_path=$1
  shift
  printf 'Authorization: Bearer %s\n' "${token:?Token exchange failed}" |
    curl -sS --header @- "$SANDCASTLE_URL/v1/$request_path" "$@"
}

sandcastle_api stagings
```

Expect `{"stagings":[]}` on an empty instance with an approved config.
On a token error, check the GitHub account and its access to the instance
before retrying. Run `unset token` when you finish.

### Authorize a browser client

Discover the OAuth endpoints at `/.well-known/oauth-authorization-server`.
Sandcastle supports public clients with PKCE (S256) and no client secret.
There is no dynamic registration endpoint. Ask the operator to register
the client in [`clients`](configuration.md) or use an HTTPS URL as its
client ID.

For a URL, Sandcastle fetches the client metadata document on every
authorization, even when the URL appears in `clients`. The response must
arrive within five seconds, without redirects, and fit in 64 KiB. The JSON
must give the exact URL in `client_id`, include the exact callback in
`redirect_uris`, set `token_endpoint_auth_method` to `none` and omit
`client_secret`. HTTP URLs require `allow_http_client_ids`.

1. Open `GET /authorize` with `response_type=code`, `client_id`,
   `redirect_uri`, `state`, `code_challenge` and `code_challenge_method=S256`.
   Verify the returned state. The user has ten minutes to consent and
   sign in to GitHub in the same browser. GitHub sends the browser to
   Sandcastle's `/oauth/callback`, then Sandcastle redirects to the client.
2. Within five minutes, send `grant_type=authorization_code`, `code`,
   `client_id`, the same `redirect_uri` and `code_verifier` as form fields to
   `POST /oauth/token`. The code is single-use. Restart authorization after
   a failed redemption or if the server restarts during sign-in.
3. Keep the returned `refresh_token` private. To renew, post
   `grant_type=refresh_token`, `client_id` and `refresh_token` to the same
   endpoint. Replace both tokens on success. Each refresh token lasts 30
   days from issue and works once. Serialize refreshes for each client
   session. A server restart preserves issued tokens.

The instance ignores `scope` and `resource`. The built-in `sandcastle-cli`
client accepts only `http://127.0.0.1:<port>/callback` or
`http://[::1]:<port>/callback` with an explicit decimal port.

## Stagings

| Method and path | Response |
|---|---|
| `POST /v1/stagings` | A handle with `name`, `seq` and `request_id`. |
| `GET /v1/stagings` | `stagings` array of live environments. Each item has `name`, `seq`, `status`, `approval`, `attention`, `expires_at`, `composition` and `basis`. |
| `GET /v1/stagings/{name}` | The latest [result block](results.md), including a possible `destroyed` result. |
| `GET /v1/stagings/{name}/wait?seq=N&timeout_seconds=T` | The result for `N`. Only `timeout_seconds` is optional. It defaults to 900 and accepts integers from 0 to 900. |
| `GET /v1/stagings/{name}/logs?seq=N` | `name`, `seq` and an ordered array of [events](#events). |
| `DELETE /v1/stagings/{name}` | A handle with `status` added. Expect `converging` or, for an already destroyed staging, `destroyed` with its existing sequence. Optional query example `?basis=acme/infra%2312`. |

### Create or update

Send a JSON object with these fields. Sandcastle rejects unknown fields
in the object or in a wait, logs or destroy query.

| Field | Value |
|---|---|
| `name` | Required unless you supply `basis`. Use 2–29 characters matching `[a-z][a-z0-9-]*`. |
| `overrides` | Optional map of service names to a branch, full commit SHA or pull request number such as `"#17"`. |
| `basis` | Optional GitHub issue or pull request such as `"acme/infra#12"`. The default name is the lowercase repository name followed by a hyphen and the number, here `infra-12`. Give an explicit name if the default is invalid. |

Use a fresh name for a new staging. A create on a live name updates the
environment, resolves all refs again, increments `seq` and restarts the TTL.
The latest accepted command wins, even during a deployment. A name becomes
available for a fresh environment after destruction. Sequence numbers
continue across that boundary.

This example uses the helper above and OpenSSL. Save the request ID before
sending the request so you can [retry](#retries) after a lost response.

```sh
key=$(openssl rand -hex 12)
name="try-${key:?Could not generate a request ID}"
sandcastle_api stagings -H "Idempotency-Key: $key" \
  -H 'Content-Type: application/json' -d "{\"name\":\"$name\"}"
```

For example, a new staging might return this handle.

```json
{"name":"try-17507a4155c1baf380a83fb2","seq":1,"request_id":"17507a4155c1baf380a83fb2"}
```

Use the returned `seq` to follow this particular operation.

```sh
sandcastle_api "stagings/$name/wait?seq=1&timeout_seconds=60"
sandcastle_api "stagings/$name/logs?seq=1"
```

A wait returns immediately on `ready`, `destroyed`, `failed`,
`awaiting_approval` or `needs_attention`. At timeout it returns the current
result. Repeat the wait if the status is `converging`. After a human approves
the code or unlocks the staging, wait again on the same sequence.

If another command interrupted this sequence, wait returns `superseded`
and `superseded_by` points to the next sequence. The other data fields
are empty, including a null `basis`. If the sequence had already finished
before a later one started, wait can return `not_found`. Read its event log
instead. A log accepts any `seq` from 1 through the latest sequence.

When you finish, destroy your staging and wait for the new sequence from
the destroy handle. If the create was sequence 1 and there were no other
requests, the destroy should be sequence 2. Check for `destroyed` before
reporting cleanup.

```sh
destroy_key=$(openssl rand -hex 12)
sandcastle_api "stagings/$name" -X DELETE -H "Idempotency-Key: $destroy_key"
sandcastle_api "stagings/$name/wait?seq=2&timeout_seconds=60"
```

### Select refs with a basis

For example, this body takes `hello` from pull request 17 of its own
repository and composes the remaining services from issue or pull request
12 in `acme/infra`.

```json
{"name":"review-12","basis":"acme/infra#12","overrides":{"hello":"#17"}}
```

Sandcastle follows the [service ref selection rules](commands.md#choosing-service-refs).
The stack always uses its default branch. Even with all services overridden,
a failed read of open PRs can reject a request that supplies a basis.

Each accepted command with a basis gets its own GitHub comment, which
Sandcastle updates in place. A new staging stays bound to its basis until
destruction. An update preserves the original binding, even if the staging
is unbound. A different explicit basis on a bound staging gives
`bound_elsewhere`. Omitting the basis lets you update or destroy a bound
staging without a comment. Such an update uses only overrides and default
branches. Encode `#` as `%23` in a DELETE query.

## Retries

Send one `Idempotency-Key` header matching
`[A-Za-z0-9][A-Za-z0-9._-]{0,127}` on create, destroy, plan set apply or
root unlock. Omit it and the server generates an ID. Choose a fresh ID
for each new operation. Avoid numeric IDs that could collide with comment IDs.

- For create and destroy, the key shares a namespace with MCP's
  `request_id`, CLI request IDs and GitHub comment IDs. Repeating a recorded
  command returns its original handle or refusal. It leaves the sequence
  and TTL unchanged. Changing the operation, name, overrides or basis
  gives `request_id_reused`. Use the same account for retries. Currently
  another allowed account that repeats the same command and ID can also
  receive the original answer. Avoid sharing IDs between accounts.
- For a plan set, the same approver can replay an accepted apply with the
  same key on the same interface. For a root unlock, the server remembers
  the reply per repository, approver and interface, including refusals
  such as `root_applying`. Use a separate key for each root.
- If the connection drops, retry the identical keyed request. For
  `admission_in_progress`, pause before retrying. After correcting a
  recorded refusal, use a new key. For other writes, check the current
  state before deciding whether to send another request.

## Events

Each event includes `at` (RFC 3339 UTC) and `event`. Read `started` and
`ended` in order for each `step`. Steps include `resolve`, `trust`, `build`,
`iac`, `apply`, `migrate`, `probe` and `destroy`. Migrations identify the
`job`. A destroy can include several `iac` steps. Each `ended` reports
`duration_ms` and `links`. The result block's `phases` uses whole seconds.

| Event | What to inspect |
|---|---|
| `execution_started`, `dead_holder`, `lost_start` | The start number and who launched or held the execution. A lost start has only its number. |
| `image`, `asset`, `asset_pushed`, `asset_pulled` | Service, build details or registry reference. |
| `waiting_for_build`, `claim_taken` | The build key, attempt and holder. A takeover also records what the builder found and what happened next. |
| `iac_downloaded`, `iac_reused` | Binary and version. The checksum covers the downloaded archive on download and the executable on reuse. |
| `apply_bundle`, `destroy_bundle` | Bundle digest. On apply, `replay` identifies a resumed apply from a saved bundle. |
| `awaiting_approval`, `trusted` | Approval ID and, while waiting, the components that require review. |
| `needs_attention`, `unlocked`, `lock_released` | Cause, or the lock and its generation. See [recovery](../how-to/operations.md). |
| `expired`, `superseded` | The process that requested expiry or the sequence that replaced this one, in `by`. |
| `failed`, `finished` | Failure details or terminal status. |
| `truncated` | `dropped` counts whole events omitted to meet the [event log limit](results.md#event-log). Zero means only event details were shortened. |

Treat full output links under `/logs/{name}/{seq}/{id}` like secrets.
Anyone with the URL can read the output unless the operator set a link
password. If prompted, use that password with HTTP Basic and any username.
These links bypass bearer authentication. Drift output uses a separate
protected endpoint.

## Configuration and approvals

For these POST requests, send `Content-Length: 0` (for example, use
`curl -d ''`). Omitting the length can cause HTTP 411 on Google Cloud.
A human approver must review the
exact code or config identified by the ID. MCP exposes none of these routes.

| Method and path | Who can call it | Response and effect |
|---|---|---|
| `GET /v1/config` | `allow` or approver | `current` has `id` and `commit`. `pending` has `id`, `commit`, `link` and `problems`. Either can be null. |
| `POST /v1/config/{id}` | Approver | Activates the pending config for the next call. Returns `id` and `commit`. |
| `POST /v1/approvals/{id}` | Approver | Approves a staging manifest or the selected roots of a PR, as described below. |
| `POST /v1/stagings/{name}/unlock/{lock}` | Approver | Authorizes release of the lock in `attention.lock.id` and resumes the same sequence. Returns `name`, `seq` and `lock` with `id` and `holder`. Verify that the holder has stopped first. Follow [recovery](../how-to/operations.md#another-writer-holds-the-lock) to confirm removal. |

Use `pending.link` to review the config at its commit. Resolve every
`problems` entry before approval. Access to secrets and shared state can
change while the ID stays the same. Approval checks access again and
also checks that one GitHub App installation covers all repositories on
Google Cloud.

For a staging, the approval response includes `id`, `components` and
`restarted` (an array of `name` and `seq` pairs). Each component lists
`repo`, `path`, `directories` (each with `path` and `diff_url`) and, where
present, `remote_modules` (each with `repo`, `commit`, `path` and
`diff_url`). Approval can restart several stagings that now have all
their components approved.

For a PR, the response includes `id`, `basis`, `head`, `base`, `base_sha`,
`roots` in dependency order and `by`, the approver's login. Review the
resulting plans separately before applying them.

## Roots and drift

These routes manage [long-lived infrastructure](../how-to/roots.md).
For POST requests, send an empty body with `Content-Length: 0`.

| Method and path | Who can call it | Response and effect |
|---|---|---|
| `GET /v1/roots/{owner}/{repo}/{number}` | `allow` or approver | Status of the PR's selected roots, plans and merge. |
| `POST /v1/plan-sets/{id}/apply` | Approver | Accepts the apply and returns `id`, `basis`, `roots` in dependency order and `by`. Read PR status for the outcome. |
| `POST /v1/root-locks/{owner}/{repo}/{root}/unlock` | Approver | Releases a PR's hold. Returns `repo`, `root`, `pr`, `set`, `by`, `at`, `replanned` and `approval`. If `replanned` is true, look for a new plan for that PR. |
| `POST /v1/drift-plans` | `allow` or approver | Starts a drift run or returns the one already running (`running: true`). Also returns `run`, `roots` and `skipped`, a map from each skipped root to the PR holding it. |
| `GET /v1/drift-plans/{run}/{root}` | `allow` | Returns `run`, `root`, `repo`, `commit`, `at`, `state` (`clear`, `drifted` or `failed`) and `output`. Output remains available for seven days after the drift issue stops linking to it. |

The PR status fields are grouped below.

| Fields | Meaning |
|---|---|
| `basis`, `head`, `base`, `base_sha` | PR, head commit, target branch and target commit used to select roots. |
| `approval`, `approved`, `approved_by` | Current approval ID, whether it has approval and who approved it. |
| `roots` | Array in dependency order. Each entry has `root`, `state`, `cause`, `set`, `merge_commit`, `holder`, `holder_url`, `waits_for` and `waits_for_url`. |
| `sets` | Array of plan sets with `id`, `state` and `roots`. A set can be `to_apply`, `applying`, `applied`, `nothing_to_apply` or `void`. An `applied` set has finished. Check each root for failure. |
| `merge_commit`, `merged` | The commit Sandcastle planned against and whether it recorded the merge. |
| `github` | GitHub's current `merged` and `base_tip`, or null if GitHub could not supply them. |

A root's `state` can be `waiting_for_approval`, `waiting_for_plan`,
`waiting_for_upstream`, `waiting_for_holder`, `planned`, `applying`, `applied`,
`failed`, `apply_interrupted` or `applied_unmerged`. Inspect `cause` for
failure details. A root can wait on a PR holding one of its dependencies,
so `waits_for` can differ from `holder`.
