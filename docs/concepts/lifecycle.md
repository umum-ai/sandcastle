# The life of a staging

Suppose you create `checkout` to test an API change with the latest web app.
While it builds, a teammate pushes a fix. The running request still uses
the original commit. To test the fix you need a new request. To find out
which version you are looking at, you need more than the staging name.

## A name can have several deployments

Sandcastle gives each accepted change a sequence number, or `seq`. The pair
of name and sequence identifies the work. A request ID has a different
purpose. It lets you [retry the same request](../reference/commands.md#retrying-a-request)
if you lose the response.

| Request | What changes |
|---|---|
| Create `checkout` at sequence 1 | Sandcastle pins a commit for each service, starts the expiry clock and returns a handle. |
| Create `checkout` again at sequence 2 | The new selection replaces the old one and resets the clock. If sequence 1 is still in progress, a waiter on it sees `superseded`. |
| Destroy `checkout` at sequence 3 | Sandcastle removes the deployment using the saved inputs. After a successful teardown, the name is free. |
| Create `checkout` again at sequence 4 | The new environment starts with fresh resources and build artifacts. The sequence numbers keep increasing. |

Different stagings run in parallel. For one name, the newest accepted
change wins. Only one execution can work on that staging at a time. It
finishes an apply or migration in progress before switching requests.
The [execution timeouts](../reference/configuration.md#staging-limits)
continue to run across that switch.
A superseded request might already have changed resources. Its replacement
has to deal with those changes, even when it asks for destruction.

## What the deployment uses

Sandcastle resolves [service refs](../reference/commands.md#choosing-service-refs)
when it accepts a create. The stack comes from its repository's default
branch. A service's infrastructure module comes from the selected service
commit. Sandcastle checks the [infrastructure approvals](security.md)
before it builds or deploys. Approval resumes the paused sequence.

The builder produces a container image or a bundle of files for each
service. An update can reuse a previous build of the **same live staging**
when the build inputs match. Other stagings get their own artifacts and
state. BuildKit can share its layer cache across builds.

Local builds run on your Docker host. Google Cloud instances use
[GitHub Actions](../how-to/github-actions.md) for service images by
default. The operator can select Cloud Build for images. Cloud Build
always handles asset bundles on Google Cloud. Use staging artifacts for testing
only. Sandcastle has no production promotion step.

Before applying the stack, Sandcastle saves the code and inputs for that
apply. The saved bundle lets it retry an interrupted apply or destroy the
resources even after the source branch changes. A successful apply can
still be followed by a failed migration or probe. Only `ready` means every
configured check passed. See [Staging results](../reference/results.md)
for the commits, URLs and evidence of each step.

## What keeps running after you disconnect

Closing a terminal or losing an MCP session ends your connection. The
deployment continues. The instance keeps a record of the request, and
a periodic reconciliation pass can restart work after a crash.

A staging normally ends when someone destroys it, its time to live expires
or the [issue or pull request it belongs to](../reference/commands.md#binding-and-cleanup)
closes. Failed deployments still occupy a slot and can cost money.
A staging in `needs_attention` waits for an operator even after expiry.
[Recovery](../how-to/operations.md) depends on what Sandcastle found in the
state and on the host.

After destruction, background cleanup removes the staging's builds and
bundles. Logs and history can remain. [Long-lived roots](../how-to/roots.md)
have a separate lifecycle governed by pull requests and saved plans.
Destroying a staging leaves those resources alone.
