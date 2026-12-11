# Sandcastle handbook

A **staging** is a temporary deployment of your project. Give it a name and
choose the versions of the services you want to try together. Sandcastle
records the exact commits, builds and deploys them, then tells you where to
open the result. You can replace the deployment under the same name or
destroy it when you finish.

## Choose a starting point

| What you have | Where to start |
|---|---|
| A team instance URL and access to the project | [Create your first staging](tutorials/first-staging.md) |
| A Linux host for a trusted team | [Install locally with Docker](how-to/install-local.md) |
| A Google Cloud project with billing | [Deploy the instance on Google Cloud](how-to/install-gcp.md) |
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
