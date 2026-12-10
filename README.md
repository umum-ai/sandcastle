# sandcastle

Throwaway staging environments for projects that live in several GitHub
repositories. An agent calling the `create_staging` MCP tool, a REST or CLI
call, or a comment like `sandcastle create api=my-branch` on an issue builds
the chosen refs of each repository, applies your OpenTofu or Terraform stack,
runs migrations and probes, and answers with the result, failures included: to
the caller, or in one reply comment edited in place. `sandcastle destroy` or a
TTL washes it away.

Sandcastle is one Rust binary and a GitHub App you run yourself: on Google
Cloud, in a project of your own, or on one machine with Docker. It runs only
infrastructure code an approver has approved. Its second job is your long-lived
infrastructure: it plans and applies the roots a pull request changes, then
merges it.

Use it:

- [Install guide](docs/guide/install.md): from an empty project to a first
  staging.
- [Writing a stack](docs/guide/stack.md): the infrastructure code of a staging,
  with an example for Google Cloud.
- [Configuration reference](docs/guide/configuration.md): every key, its default
  and an example.
- [Commands and results](docs/guide/commands.md): the command line, commands by
  comment, the result of a staging.
- [Operations](docs/guide/operations.md): upgrades, failures, costs, removal.
- [Security model](docs/guide/security.md): who may do what, and the risks you
  accept.
- [Writing a cloud adapter](docs/guide/cloud-adapter.md): for another cloud.

An agent connects a project with
[skills/adopt-sandcastle](skills/adopt-sandcastle/SKILL.md) and works on an
instance with [skills/use-sandcastle](skills/use-sandcastle/SKILL.md), both
served over MCP too.

Try or change it: the stand runs all of it on one machine against a fake GitHub
([demo/README.md](demo/README.md)). How it works inside starts at
[docs/system/overview.md](docs/system/overview.md), what it must be is
[docs/PRD.md](docs/PRD.md), what is ahead [docs/roadmap.md](docs/roadmap.md).

License: [Apache-2.0](LICENSE).
