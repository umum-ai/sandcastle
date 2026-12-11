# Error codes

Check whether Sandcastle accepted the request before deciding what to do.

- A rejected [REST request](rest.md) under `/v1` returns an HTTP error
  status and a JSON object with `code` and `message`. HEAD omits the body.
  [MCP tools](mcp.md) report operation errors with `isError: true` and
  text in the form `<code>: <message>`. The [CLI](commands.md) writes the
  same form to standard error. Match on the code. Messages include details
  specific to your instance.
- If you received a handle with `name` and `seq`, the command was accepted.
  Read the [result](results.md) for that sequence. On `failed`, look at
  `error.step`, `error.message`, `error.excerpt` and `error.links`.
  For `needs_attention`, follow the [recovery procedure](../how-to/operations.md).

For example, this HTTP 400 response means the request named a service
missing from the approved config. Check the service name before submitting
a new request.

```json
{"code":"unknown_service","message":"no service api in the config"}
```

If a response was lost, [retry with the same request ID](rest.md#retries).
Once Sandcastle records a refusal, reusing the ID can return that same
refusal even after the cause is fixed. Use a fresh ID for a new attempt.

## Request format

| Code | HTTP | What to check |
|---|---|---|
| `invalid_body` | 400 | Send a create request as a JSON object with `name` or `basis` or both. The only other field is `overrides`. Put the request ID in the `Idempotency-Key` header. |
| `invalid_name` | 400 | Use 2–29 characters matching `[a-z][a-z0-9-]*`. If the name derived from a basis fails, give a valid name explicitly. |
| `invalid_basis` | 400 | Use `owner/repo#N`. Owner and repo use `[A-Za-z0-9._-]`. Give a positive decimal number with no leading zeros and encode `#` as `%23` in a query. |
| `unknown_service` | 400 | Match each override key to a service in the current config. |
| `invalid_request_id` | 400 | Supply one ID matching `[A-Za-z0-9][A-Za-z0-9._-]{0,127}`. Check for duplicate headers. |
| `invalid_path` | 400 | Check URL encoding and segment boundaries. Use a valid staging name or a numeric PR number where required. |
| `invalid_query` | 400 | Check for unknown, repeated, missing or malformed parameters. Both wait and logs require `seq`. |
| `invalid_timeout` | 400 | Give `timeout_seconds` from 0 to 900. Repeat the wait if you need more time. |
| `unknown_route` | 404 | Check the path against the [REST API](rest.md), including the `/v1` prefix. |
| `method_not_allowed` | 405 | Use the method listed for that path. |
| `request_id_reused` | 422 | Another staging command used this ID. Restore the original arguments for a retry or use a new ID for a different command. |

## Access and configuration

| Code | HTTP | What to check |
|---|---|---|
| `unauthorized` | 401 | Check the token's issuer, expiry and bearer header. Sign in to this instance and check `allow`. Approvers outside `allow` also get this response on staging requests and drift output. |
| `not_approver` | 403 | Ask a designated human approver to review the requested approval, apply or unlock. Membership in `allow` alone is insufficient. |
| `unknown_config` | 404 | The ID has never been pending. Read `GET /v1/config` and verify the instance and ID. |
| `no_config` | 409 | Stagings need an approved [config](configuration.md). Ask an approver to review the pending file and its problems. |
| `already_current` | 409 | The requested config is already active. No action is needed. |
| `stale_config` | 409 | The config was pending but is no longer available for approval. Review the current and pending versions again. |
| `config_problems` | 422 | Fix the reported validation or access failures. Verify secrets, shared state and, on Google Cloud, that a single GitHub App installation covers all repositories. The previous config stays active. |

## Stagings and references

| Code | HTTP | What to check |
|---|---|---|
| `not_found` | 404 | Check the staging name and sequence. For an older completed sequence, use logs. This code also covers a PR with no recorded roots or missing or expired drift output. |
| `unknown_approval` | 404 | No pending staging manifest or recognized root approval matches the ID. Read the latest staging result or PR status. |
| `staging_limit` | 409 | At `limits.stagings`, failed and paused stagings still count. List live stagings and remove one you own if it is safe to do so. A live name can still be updated. |
| `admission_in_progress` | 409 | Another process is handling this ID. Wait briefly and repeat the identical request with the same ID. |
| `bound_elsewhere` | 409 | The staging belongs to a different issue or PR. Check its `basis` and choose a distinct name for your own work. |
| `superseded` | 409 | A newer command won before this one received a sequence. Read the latest result. An interrupted run instead returns a normal wait result with `status: superseded`. |
| `approver_required` | 409 | A staging in `needs_attention` requires a human approver. Share the reported lock or resource details. To update or destroy through the API the approver also needs `allow`. |
| `not_waiting_on_lock` | 409 | The latest sequence has no lock to release. Read `attention.cause`. For `outside_state`, inspect the named resources. |
| `wrong_lock` | 409 | The supplied ID differs from `attention.lock.id`. Verify the current holder before any unlock. |
| `stale_lock` | 409 | The lock has disappeared or changed, even if its ID looks the same. Recheck the backend and holder. An approver can update or destroy to check again. |
| `unresolved_ref` | 422 | Check the service repository for the branch, commit or PR. An issue number cannot serve as a PR override. |
| `fork_pr` | 422 | The PR comes from a fork. Use a reviewed change in the service repository. A fork PR cannot be the basis either. |
| `unknown_basis` | 422 | GitHub could not find the issue or PR for the App. Verify the repository, number and installation access. |

## Long-lived roots

Review the [PR and its plan sets](../how-to/roots.md) before retrying a write.

| Code | HTTP | What to check |
|---|---|---|
| `unknown_plan_set` | 404 | No recorded PR shows that plan set ID. Check the ID in the PR reply. |
| `void_approval` | 409 | The PR head or base changed. Review the new selection and approval ID. |
| `wrong_basis` | 409 | For a comment, approve or apply on the PR that owns the ID. Unlock a root on a PR in the root's repository. |
| `void_plan_set` | 409 | A revision, newer plan set or intervening hold invalidated the plans. Inspect the latest PR status. |
| `nothing_to_apply` | 409 | A plan failed. Read the root's `cause`, correct the problem and obtain a new plan. |
| `plan_set_applied` | 409 | The set already started an apply, possibly one that failed or was interrupted. Inspect each root's state before recovery. |
| `root_held` | 409 | Another PR holds a required root. Check the named PR and let its apply and merge finish. |
| `root_not_held` | 409 | No PR holds that root. Check the repository and root name. |
| `root_applying` | 409 | A root in the holding apply still has no outcome. Wait for the apply to end before considering a fresh unlock request. |
| `no_roots` | 409 | The active config has no long-lived roots to check for drift. |

## Service failures

| Code | HTTP | What to check |
|---|---|---|
| `internal` | 500 | Sandcastle hit an internal failure, for example in storage or the executor. Check the latest state and server logs. Keep the same key for an uncertain write. |
| `github` | 502 | A GitHub lookup failed during ref or basis selection or the check of App installations for config approval. Verify App access and GitHub availability. The operation did not go through. |
| `github_unavailable` | 502 | GitHub or the execution service failed to answer during a roots operation. Check the PR or drift issue first. A drift run may already have started. |

The server maps an unrecognized error code to HTTP 500. Preserve its
message for the operator, removing credentials and sensitive links.

## OAuth errors

The [token endpoint](rest.md#authentication) uses an OAuth response with
`error` and `error_description`. HTTP 400 can mean `invalid_request`
(check the form, GitHub token and account access), `unsupported_grant_type`
or `invalid_grant` (check the client, code, verifier or refresh token and
restart sign-in if the grant expired). HTTP 503 with `temporarily_unavailable`
indicates a service failure.

During browser authorization, check the registered client and exact redirect
URI if Sandcastle shows its own error page. An OAuth redirect with
`access_denied` can mean the user declined or the GitHub account has no
access. Request `response_type=code` with PKCE S256 to avoid
`unsupported_response_type` or an invalid challenge.
