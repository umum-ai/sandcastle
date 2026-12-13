# Create your first staging

You will deploy the default branches of your team's services, check what
actually ran and remove the deployment. This creates real resources. On a
cloud instance they can cost money until teardown succeeds.

You need the [CLI](../introduction/install.md), your instance URL and a GitHub
account in the approved config's `allow` list. If you're installing the
instance, finish the config approval in the [local](../how-to/install-local.md)
or [Google Cloud](../how-to/install-gcp.md) guide first. Have an approver
available for the first deployment.

## Sign in and choose a name

Use the URL your operator gave you. Skip the export if you already set
`SANDCASTLE_URL` during installation. Run these commands one at a time.

```sh
export SANDCASTLE_URL=https://sandcastle.example.com
sandcastle login
sandcastle list
```

Open the login link on the machine running the CLI and authorize the
request in your browser. Expect a login confirmation and a list of live
stagings. If GitHub accepts your login but Sandcastle refuses access,
check the account and instance URL with your operator.

Use an unused name. The examples use `smoke-alice`. Replace it throughout
if someone else uses that name. A second create **updates** a live staging,
even if another person created it.

## Request the deployment

```sh
sandcastle create smoke-alice
```

Look for three fields like these. Keep the sequence number (`seq`).

```yaml
name: smoke-alice
seq: 1
request_id: 3ac1093ead6c4be38abb8c64bbbf001d
```

This receipt means the instance accepted the request. If you get
`no_config`, ask an approver to check the first config. If you get
`staging_limit`, ask the team which staging can be removed.

## Follow your request

Use your actual sequence number in place of `1`.

```sh
sandcastle wait smoke-alice --seq 1
```

If you see `ready`, continue to the service checks. Otherwise, `wait` can
**exit 1 and still print a useful result**. Read `status` before deciding
what to do. In particular, a first deployment often needs a human review.

| Status | What to do |
|---|---|
| `awaiting_approval` | Send the approver the staging name, `approval.id` and component links. After [review and approval](../reference/results.md#approval), repeat the same wait command. The request keeps its sequence number. |
| `converging` | The wait timed out. Run the same wait command again. The deployment continues in the meantime. |
| `failed` | Read `error.step` and `error.message`. Run `sandcastle logs smoke-alice --seq 1` with your sequence number. Check for partial changes and arrange cleanup even if no URL appeared. |
| `needs_attention` | Ask an operator to [check the lock or resources](../how-to/operations.md#recover-a-staging-in-needs_attention). Automatic expiry stops here. |
| `superseded` or `destroyed` | Stop. Run `sandcastle status smoke-alice` and check with the team before changing or removing anything. |

If `wait` reports `not_found`, check the number against your receipt. A later
request can replace a completed result. Use `sandcastle logs smoke-alice --seq 1`
with the original number to read its history.

## Check the services

In the `ready` result, find the commit SHA for each service under
`composition`. Open the addresses under `urls` from a machine that can
reach the staging. With the example repositories, check that the hello
page shows the pinned commit and the site shows your staging name.
If a URL works for the instance but fails for you, check whether it
points to the Docker host's loopback address.

## Remove the staging

Confirm the latest sequence is still yours. If it changed, find out who
is using the staging before you continue.

```sh
sandcastle status smoke-alice
```

Request teardown and wait for the **new** sequence returned by `destroy`.
The example assumes the receipt says `seq: 2`.

```sh
sandcastle destroy smoke-alice
sandcastle wait smoke-alice --seq 2
sandcastle list
```

Expect `destroyed` and no `smoke-alice` in the live list. If destruction
fails, [check the remaining resources](../how-to/operations.md) with your
operator. A successful teardown leaves the Sandcastle instance available
for your next test.

Next time, [choose a branch or pull request](../reference/commands.md#choosing-service-refs)
to try a change before merging it.
