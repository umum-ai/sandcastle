# Changelog

Each section lists what changed for users in one release, newest first.
[Install](introduction/install.md) any version from the
[releases page](https://github.com/umum-ai/sandcastle/releases). Planned
work is on the [roadmap](roadmap.md).

## 0.1.1

Released on 11 December 2026.

- A staging run retries a short failure of an outside service. This
  covers registry checks, Cloud Build polls, asset downloads, Cloud Run
  reads, secrets, shared state and GitHub archives.
- A staging run that loses the instance's storage in the middle of a step resumes on
  the next start, up to three starts in total.
- OpenTofu and Terraform downloads retry a short failure of the publisher.
- Plans and applies of [long-lived roots](how-to/roots.md) retry the
  same short failures. A plan resumes after a storage failure, up to three
  starts. An apply retries each storage call for up to three minutes and
  never repeats the apply itself.

## 0.1.0

Released on 10 December 2026. The first release.

- [Stagings](concepts/lifecycle.md) built from the branches, commits or
  pull requests you choose across several GitHub repositories, deployed
  by your OpenTofu or Terraform [stack](how-to/stack.md) and removed on
  request or at expiry.
- Instances on [one Linux host with Docker](how-to/install-local.md) or
  on [Google Cloud](how-to/install-gcp.md).
- The [CLI, GitHub comments](reference/commands.md),
  [REST](reference/rest.md) and [MCP](reference/mcp.md) with two agent
  skills.
- [Long-lived roots](how-to/roots.md) planned, approved, applied and
  merged from a pull request, with drift reports.
- Human approval of the config and of infrastructure changes under the
  [security model](concepts/security.md).
