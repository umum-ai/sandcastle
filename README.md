# sandcastle

Throwaway staging environments for projects that live in several GitHub
repositories. An agent calling the `create_staging` MCP tool, a CLI call, or a
comment like `sandcastle create api=#76` on an issue or pull request builds the chosen branches of each repository, applies your OpenTofu
stack, runs migrations and health probes, and answers in one status comment
edited in place (or straight back to the agent, failures included).
`sandcastle destroy`, a TTL or closing the issue washes it away.

Sandcastle is a Rust service and GitHub App you run yourself: this repository publishes the
image, and each project installs its own instance in its own cloud account (Google Cloud first; the cloud is an adapter). Nothing runs on GitHub Actions minutes.

Status: skeleton (roadmap milestone 1). The product requirements are in
[docs/PRD.md](docs/PRD.md), the order of work in [docs/roadmap.md](docs/roadmap.md).

## Local instance

Tools are pinned in `mise.toml`; Docker must be running.

```sh
EPIC_ID=mine ./scripts/stack-up.sh    # builds if needed, starts in the background
```

It prints `SANDCASTLE_REST_URL`, `SANDCASTLE_MCP_URL` (streamable HTTP MCP),
`SANDCASTLE_TOKEN` (the bearer token `/mcp` requires), `SANDCASTLE_GITHUB_URL`
(the fake GitHub serving `fixtures/github`), `SANDCASTLE_DATA_DIR` and
`SANDCASTLE_INSTANCE`. The configured service `hello` has the branches `main`,
`feature` and `broken-build`. MCP tools: `create_staging` (`name`,
`overrides: ["hello=<branch or SHA>"]`), `get_staging`, `wait_staging`
(`name`, `seq`, `timeout` in seconds), `destroy_staging`.
`EPIC_ID=mine ./scripts/stack-down.sh` removes the instance, its stagings and
its data directory. Without `EPIC_ID` the key is `local`; an `EPIC_ID` outside
`[a-z0-9][a-z0-9-]*` (40 characters at most) is stripped to those characters
and gets `_` and a hash of the whole ID appended, so distinct IDs never share a
key.

License: [Apache-2.0](LICENSE).
