# MCP tools and skills

Connect a Streamable HTTP client to your instance's public URL followed by
`/mcp`, for example `https://sandcastle.example.com/mcp`. Use the host
from the public URL when connecting through a proxy. The server uses MCP
2026-07-28. The SDK also handles initialization for 2025-11-25 clients.

Sign in with the [OAuth browser flow](rest.md#authorize-a-browser-client)
or use a Sandcastle bearer token from the
[GitHub token exchange](rest.md#exchange-a-github-token). Before the first config approval,
an approver can read the skills, but staging operations return `no_config`.
Once a config is active, MCP requires membership in `allow`, even for
approvers. A 401 response includes a
`WWW-Authenticate` challenge. Check the account and instance URL before
renewing the token.

## Skills

Look for `io.modelcontextprotocol/skills` in the capabilities returned by
`server/discover` (SEP-2640).
The server instructions summarize the two skills for clients that lack
extension support. Choose the skill that matches the task.

| Resource URI | Use it to |
|---|---|
| `skill://use-sandcastle/SKILL.md` | Request a staging, interpret the result, investigate failures and clean up. |
| `skill://adopt-sandcastle/SKILL.md` | Prepare a stack and config for a new project and identify the steps a human must complete. |

1. Call `skills/list` with `{}` to get the catalog. Look at each entry's
   `uri` and `frontmatter.name`.
2. Call `skills/get` with `{"uri":"skill://use-sandcastle/SKILL.md"}` to
   inspect `skill.frontmatter` and the files in `skill.resources`.
3. Call `resources/read` with the same URI to get the Markdown in
   `contents[0].text`. A client with only resource support can start with
   `resources/list` and go straight to `resources/read`.

For example, this stateless MCP 2026-07-28 request reads the usage skill.
It assumes you set `SANDCASTLE_URL` and obtained the shell variable `token`
as in the [REST example](rest.md#exchange-a-github-token). Keep tracing off.

```sh
printf 'Authorization: Bearer %s\n' "${token:?Token exchange failed}" |
  curl -sS --header @- "$SANDCASTLE_URL/mcp" \
    -H 'Content-Type: application/json' \
    -H 'Accept: application/json, text/event-stream' \
    -H 'Mcp-Protocol-Version: 2026-07-28' \
    -H 'Mcp-Method: resources/read' \
    -H 'Mcp-Name: skill://use-sandcastle/SKILL.md' \
    -d '{
      "jsonrpc": "2.0",
      "id": 1,
      "method": "resources/read",
      "params": {
        "uri": "skill://use-sandcastle/SKILL.md",
        "_meta": {
          "io.modelcontextprotocol/protocolVersion": "2026-07-28",
          "io.modelcontextprotocol/clientInfo": {"name":"handbook","version":"1"},
          "io.modelcontextprotocol/clientCapabilities": {}
        }
      }
    }'
```

Expect a JSON-RPC response as JSON or in an event stream. The Markdown is
in `result.contents[0].text`. If tools work but the catalog is empty, ask
the operator to check [`SANDCASTLE_SKILLS_DIR`](configuration.md). A release
binary needs the unpacked `skills` directory, which contains both skill
folders. The Google Cloud image sets the directory. The server loads it
at startup and can continue serving tools even if the directory is
unreadable. Restart the service after correcting the path or permissions.

## Tools

Use `tools/list` for the schemas on your instance. Call `tools/call` with
the tool's `name` and an `arguments` object. The table lists required
arguments first. The optional ones appear in brackets.

| Tool | Arguments | `result.structuredContent` |
|---|---|---|
| `list_stagings` | `{}` | A `stagings` array of live summaries. Failed and paused stagings still count. |
| `create_staging` | `name`, [`basis`], [`overrides`], [`request_id`]. You can omit `name` with a basis. | Handle with `name`, `seq` and `request_id`. A live name updates the existing staging and resets its TTL. |
| `wait_staging` | `name`, `seq`, [`timeout_seconds`] | A [result block](results.md) for that sequence. Timeout is an integer from 0 to 900 seconds, default 900. |
| `get_staging` | `name` | The latest result block for the name. |
| `get_staging_logs` | `name`, `seq` | `name`, `seq` and an ordered array of [events](rest.md#events). |
| `destroy_staging` | `name`, [`basis`], [`request_id`] | Handle with `status` added. A new teardown gives `converging`. An already destroyed staging returns its existing sequence and `destroyed`. |

### Follow one request

Check `list_stagings` before choosing a name. The following examples show
the `params` for an MCP client that supplies the protocol metadata and
headers. For raw stateless requests like the one above, set `Mcp-Method`
to `tools/call` and `Mcp-Name` to the tool name.

```json
{
  "name": "create_staging",
  "arguments": {
    "name": "login-review",
    "overrides": {"hello": "#17"},
    "request_id": "login-review-428-create"
  }
}
```

Here `hello` follows PR 17 in the service's repository. Other services
use their default branches. To include related pull requests and post an
updating comment, add a `basis` such as `"acme/infra#12"`. See the
[rules for selecting refs](commands.md#choosing-service-refs).
Choose a unique `request_id` in advance. If the connection drops, repeat
the same request with the same ID. It follows the
[REST retry rules](rest.md#retries) and is separate from the JSON-RPC `id`.

If the handle gives `seq: 1`, poll that sequence.

```json
{"name":"wait_staging","arguments":{"name":"login-review","seq":1,"timeout_seconds":60}}
```

- On `converging`, repeat the wait. On `ready`, verify the pinned commits
  in `composition` and use `urls`.
- On `awaiting_approval`, show the human approver the ID and components.
  After approval, wait again on the same sequence. On `needs_attention`,
  pass the details to the [operator](../how-to/operations.md).
- On `superseded`, check who changed the staging and which refs the newer
  sequence uses. On `failed`, inspect `error` and call `get_staging_logs`
  for that sequence. Keep output links private.
- On a protocol error, inspect the top-level JSON-RPC `error`. For a tool
  refusal, check `result.isError` and read `result.content[0].text` for
  the [error code](errors.md) and message.

When the staging is no longer needed, verify that the live name still
refers to your work. Destroy it with a fresh ID and wait for `destroyed`
on the sequence returned by this call.

```json
{"name":"destroy_staging","arguments":{"name":"login-review","request_id":"login-review-428-destroy"}}
```

MCP has no tools for approvals, unlocks, config management or
[long-lived roots](../how-to/roots.md). Leave approval and recovery
decisions to the responsible human.
