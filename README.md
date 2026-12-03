# sandcastle

Throwaway staging environments for projects that live in several GitHub
repositories. A comment like `sandcastle create api=#76` on an issue or pull
request builds the chosen branches of each repository, applies your OpenTofu
stack, runs migrations and health probes, and answers in one status comment
edited in place. `sandcastle destroy`, a TTL or closing the issue washes it away.

Sandcastle is a GitHub App you run yourself: this repository publishes the
image, and each project installs its own instance in its own Google Cloud
project. Nothing runs on GitHub Actions minutes.

Status: design. The product requirements are in [docs/PRD.md](docs/PRD.md).

License: [Apache-2.0](LICENSE).
