# Sandcastle

Test a change across several GitHub repositories in one temporary environment.
Sandcastle builds each service at the branch, commit or pull request you choose,
deploys your OpenTofu or Terraform stack, runs migrations and checks the URLs.
You get the deployed commits and links to the running services, or the step
that failed and its logs.

For example, to test the API from pull request 76 with the web app from
`main`, sign in to your team's instance and pick an unused staging name.
Reusing a name updates the existing environment.

```sh
sandcastle create checkout-76 'api=#76' web=main
```

Use the `seq` from the receipt to follow your request, even if someone
else updates the staging. For example, if the receipt says `seq: 3`, run

```sh
sandcastle wait checkout-76 --seq 3
```

A `ready` result includes the URLs. If the infrastructure needs review,
`wait` exits 1 with `awaiting_approval`. Follow the
[quick start](docs/introduction/quick-start.md) for the whole round trip
or the [first staging tutorial](docs/tutorials/first-staging.md) to
handle each result and remove the environment when you finish.

## Get started

- **Join a team** by [installing the CLI](docs/introduction/install.md)
  or using [GitHub comments](docs/reference/commands.md#github-comments).
- **Run an instance** with your own GitHub App on
  [one Linux host with Docker](docs/how-to/install-local.md) or
  [Google Cloud](docs/how-to/install-gcp.md). Check the
  [supported backends](docs/introduction/backends.md) first.
- **Connect a project** with a [stack](docs/how-to/stack.md) and an
  [approved config](docs/reference/configuration.md). Review the
  [security model](docs/concepts/security.md) before granting access.
- **Automate staging** over [REST](docs/reference/rest.md) or
  [MCP](docs/reference/mcp.md). The MCP server also supplies the
  [adoption](skills/adopt-sandcastle/SKILL.md) and
  [staging](skills/use-sandcastle/SKILL.md) skills.
- **Manage long-lived infrastructure** through
  [pull request plans, approvals and applies](docs/how-to/roots.md).

## Read the handbook

Browse the [table of contents](docs/SUMMARY.md) or download
`sandcastle-docs.tar.gz` from the [release](https://github.com/umum-ai/sandcastle/releases)
that matches your binary. The archive includes the bootstrap module and example
repositories. To build a searchable copy from the archive, run
`mise exec github:rust-lang/mdBook@0.5.4 -- bash scripts/book.sh` at its root.
Open `target/book/docs/index.html`.

In a source checkout, `mise run docs:build` builds the same book.
`mise run docs:check` also checks the prose with the repository's Vale rules.
To try the development environment with a simulated GitHub, see the
[demo in the source repository](https://github.com/umum-ai/sandcastle/tree/main/demo).

## Follow the project

The [roadmap](docs/roadmap.md) lists planned work in order. The
[changelog](docs/changelog.md) lists what each release changed. Report a
fault or request a feature in a
[GitHub issue](https://github.com/umum-ai/sandcastle/issues).

[Apache License 2.0](LICENSE)
