# Requests, credentials and GitHub replies

The [server](../crates/sandcastle-server/src/lib.rs) authenticates callers.
REST, MCP and GitHub comments pass commands to the same `Ops` in
`sandcastle-core`. The CLI uses REST. Keep staging admission in the core
so a retry through another interface can find the original answer.

## Adding a route or tool

- Check the [access matrix](../docs/reference/rest.md#authentication).
  Except for health, the [REST router](../crates/sandcastle-server/src/rest.rs)
  checks the bearer even for unknown paths and methods. Some routes admit
  approvers outside `allow`. The core still checks the privilege required
  for each operation. Drift output requires `allow` even though an approver
  can start a drift plan.
- Take the account from the verified request extensions. Anyone can set
  `Sandcastle-Surface: cli`. It records attribution only. Keep approvals and
  unlocks out of [MCP](../docs/reference/mcp.md). When changing the shipped
  skills, check the [fallback instructions](../crates/sandcastle-server/src/skills.rs)
  too. An unreadable skills directory leaves the server running with an empty catalog.
- Map new refusals in `rest::status` and [Error codes](../docs/reference/errors.md).
  An unmapped code gives HTTP 500. Reading the [result](../docs/reference/results.md)
  of a failed staging still returns HTTP 200. Preserve this distinction
  when mapping results to CLI exit codes and MCP tool errors.
- Use the [CLI client](../crates/sandcastle/src/cli/at.rs) to preserve the
  instance path prefix, reject dot segments and keep credentials off proxies
  and redirects. Send `Content-Length: 0` on empty POSTs to avoid a 411 at
  the Cloud Run front end.

## Which credentials survive a restart?

[OAuth](../crates/sandcastle-server/src/authorize/mod.rs) binds consent to
a browser cookie. The client and GitHub legs use separate state and PKCE
challenges. Validate the client and exact callback before redirecting
the browser, even on error. Pending authorizations and codes live in
process memory. A complete redemption request consumes its code before
the verifier check, so a bad verifier or a restart requires a fresh login.

The signing key persists. [Bearer validation](../crates/sandcastle-server/src/auth.rs)
checks the instance URL as both issuer and audience, expiry on the injected
clock and current access on each call. GitHub credentials used to identify
the account must never be stored, echoed or logged.
[Refresh](../crates/sandcastle-core/src/refresh.rs) stores only the token
hash as a key, with client, account and expiry in the record. Rotation writes
a successor before conditionally deleting the old generation. Only the
winner returns a new pair. A client or access mismatch leaves the original
token usable if the checks later pass. Losing the response after rotation
can require a new login.

Full staging output has a separate [capability URL](../docs/concepts/security.md#protect-links-to-full-output).
The router reads the optional password at startup and compares password
hashes in constant time. Keep drift output behind the bearer check.

## How the App acts on GitHub

The [manifest command](../crates/sandcastle/src/cli/create_app.rs) checks
the destination before opening the GitHub flow. Conversion returns secrets
once. Never overwrite existing files. If a write fails, remove only the
files this invocation created and tell the operator how to delete the
incomplete App before retrying.

[Installation grants](../crates/sandcastle-github/src/installations.rs)
determine manifest permissions. The App JWT discovers installations, mints
tokens and reads or retries deliveries. Cache installation tokens by
installation **and mint request** to separate reads, replies, statuses and
repository-scoped writes. Renew with five minutes left. A 401 normally
evicts the token and triggers one retry. For a merge commit or base update,
evict and let the next pass reread the [PR](roots.md) before writing again.

Keep tokens with `contents: write` out of executions. Local staging
executions can read the App key. On [Google Cloud](gcp.md), the launcher
mints a fresh `contents: read` token for the staging's repositories on one
installation. A root run gets access to its repository alone. Neither run
can renew the token itself.

## From a delivery to a sequence

The [webhook](../crates/sandcastle-server/src/webhook.rs) verifies
`X-Hub-Signature-256` over the original bytes before parsing JSON.
For [commands](../docs/reference/commands.md#github-comments), match the
sender to the author, check repository permissions and reject fork PRs.
A failed permission or PR lookup returns 502 before the server records
anything. A fork gets a refusal in its reply. A `pull_request` event goes
to root selection and lifecycle handling separately.

[Redelivery](../crates/sandcastle-core/src/ops/redeliver.rs) groups attempts
by GUID across all pages of the last 72 hours. Any success cancels retries.
Otherwise each pass requests the newest failed attempt once. A failed page
read stops redelivery for that pass, since another page could show success.

For a create or destroy with a basis, check which write succeeded before
the process stopped.

| Last durable write | What a later pass can do |
|---|---|
| Reply record | Recover the command with its original issue time. A duplicate delivery leaves it to the publisher. |
| Receipt under the request ID | Resume admission after the original process dies. Resolve refs at admission. |
| Journal with the request ID and sequence | Repair a missing receipt answer without resolving refs again or allocating another sequence. |
| Receipt answer | Replay the handle or refusal. A reply tracks its own sequence, including a terminal block the journal keeps across a newer admission. |

[Receipt equality](../crates/sandcastle-core/src/receipts.rs) compares
operation, name, overrides and basis. Actor and interface do not participate
(see [open questions](assumptions.md)). A comment ID and an API request ID
can therefore share a receipt. Their replies have separate keys under
`replies/` (`<comment-id>` and `request-<id>`). Keep the terminal block until
both replies have taken it.

The journal's conditional write checks the [watermark](../crates/sandcastle-core/src/watermark.rs)
across incarnations. GitHub timestamps comments. The instance timestamps
other commands. An older second loses without a sequence. In the same
second only comments compete by ID. A CLI command between two comments
preserves the highest ID. Clock skew can therefore supersede a later request.

Keep the command's [basis for ref selection](../docs/reference/commands.md#choosing-service-refs)
separate from the incarnation's binding. [Closing the issue or PR](../crates/sandcastle-core/src/ops/closed.rs)
can interrupt a converging create. Recheck the binding, incarnation and
sequence after reading GitHub so an old observation cannot destroy a
replacement. Closure and expiry share one automatic teardown per create.

## When GitHub might already have the reply

`serve` and `reconcile` [claim](../crates/sandcastle-core/src/replies/claims.rs)
each reply by generation. Take over only when the executor confirms the
holder is dead. A competing pass can set `again` so the holder rechecks
after releasing its claim.

The [publisher](../crates/sandcastle-core/src/replies/publish.rs) records
`posting` before POST. A definite refusal (4xx except 408, or 503) allows
an immediate retry. After an uncertain outcome, look for the configured
bot's final marker on that issue and record the comment ID before editing.
Allow two minutes from the start of the POST before posting again if the
marker is still absent. A post that appears later can still produce a
duplicate. A late edit can overwrite a newer one. Recheck the bot comment during
the grace period and once after it, even for a terminal result.
[Late edit tests](../crates/sandcastle-server/tests/it/roots/last_edit.rs)
exercise both overlapping publishers and delayed writes.

Never rerun a privileged comment after a crash between its claim and its
answer. Recover an `apply` from its admission or an `unlock-root` from its
recorded answer when available. Otherwise tell the caller to verify the
effect before issuing a new command.
