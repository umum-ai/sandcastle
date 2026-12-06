# sandcastle

Throwaway staging environments for projects that live in several GitHub
repositories. An agent calling the `create_staging` MCP tool, a REST or CLI
call, or a comment like `sandcastle create api=my-branch` on an issue builds
the chosen refs of each repository, applies your OpenTofu or Terraform stack,
runs migrations and probes, and answers with the result, failures included: to
the caller, or in one reply comment edited in place. `sandcastle destroy` or a
TTL washes it away.

Sandcastle is a Rust service and GitHub App you run yourself. It is being
built: today it runs on the local adapter, against the fake GitHub of this
repository's stand ([demo/README.md](demo/README.md)).

- What it is, and its terms: [docs/system/overview.md](docs/system/overview.md).
- What it must become: [docs/PRD.md](docs/PRD.md). What is ahead:
  [docs/roadmap.md](docs/roadmap.md).

License: [Apache-2.0](LICENSE).
