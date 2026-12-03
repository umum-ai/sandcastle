# sandcastle

Throwaway staging environments for projects that live in several GitHub
repositories. An agent calling the `create_staging` MCP tool, a CLI call, or a
comment like `sandcastle create api=#76` on an issue or pull request builds the chosen branches of each repository, applies your OpenTofu
stack, runs migrations and health probes, and answers in one status comment
edited in place (or straight back to the agent, failures included).
`sandcastle destroy`, a TTL or closing the issue washes it away.

Sandcastle is a Rust service and GitHub App you run yourself: this repository publishes the
image, and each project installs its own instance in its own cloud account (Google Cloud first; the cloud is an adapter). Nothing runs on GitHub Actions minutes.

Status: design. The product requirements are in [docs/PRD.md](docs/PRD.md).

License: [Apache-2.0](LICENSE).
