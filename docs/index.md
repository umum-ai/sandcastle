# Overview

Sandcastle tests a change across several GitHub repositories in one
temporary environment. It is a self-hosted service and GitHub App. Your
team runs its own instance.

A **staging** is a temporary deployment of your project. Give it a name and
choose the versions of the services you want to try together. Sandcastle
records the exact commits, builds and deploys them, then tells you where to
open the result. You can replace the deployment under the same name or
destroy it when you finish.

## What happens to a request

1. You name a staging and choose a branch, commit or pull request for each
   service. A service you leave out uses its default branch.
2. Sandcastle pins the commits. If the infrastructure code is new, the
   request waits for a human [approval](concepts/security.md).
3. The [image builder](introduction/backends.md) builds each service.
4. Sandcastle applies your OpenTofu or Terraform [stack](how-to/stack.md),
   runs the migrations and checks the URLs.
5. You get a [result](reference/results.md) with the deployed commits and
   links to the running services, or the step that failed and its logs.
6. The staging ends when someone destroys it, it expires or its issue or
   pull request closes.

[The life of a staging](concepts/lifecycle.md) explains each step.

## Choose a starting point

| What you have | Where to start |
|---|---|
| A team instance URL and access to the project | [Install the CLI](introduction/install.md) and follow the [quick start](introduction/quick-start.md) |
| A Linux host for a trusted team | [Install locally with Docker](how-to/install-local.md) |
| A Google Cloud project with billing | [Deploy the instance on Google Cloud](how-to/install-gcp.md) |
| A platform to check before you commit | [Supported backends](introduction/backends.md) |
| Your own services to bring to an instance | [Write a stack](how-to/stack.md) and [configure the project](reference/configuration.md) |
| A failed deployment or a lock | [Read the result](reference/results.md) and [recover the staging](how-to/operations.md) |
| Infrastructure that should outlive a staging | [Plan and apply long-lived roots](how-to/roots.md) |

## Choose an interface

Use the [command line or a GitHub comment](reference/commands.md) for a
one-off request. A comment ties the request to an issue or pull request
and keeps the answer there. For integrations, use [REST](reference/rest.md)
or connect an [MCP client](reference/mcp.md). All four report the same
[staging result](reference/results.md).

Before giving someone access, check [what their account can do](concepts/security.md)
and [what happens when two requests use the same name](concepts/lifecycle.md).

The [roadmap](roadmap.md) lists planned work. The [changelog](changelog.md)
lists what each release changed.
