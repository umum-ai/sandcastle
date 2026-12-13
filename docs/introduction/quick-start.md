# Quick start

Deploy a staging on your team's instance and remove it again. This creates
real resources. On a cloud instance they can cost money until teardown
succeeds.

You need the [CLI](install.md), the instance URL from your operator and a
GitHub account the project allows. Without an instance, first run one on
[a Linux host with Docker](../how-to/install-local.md) or on
[Google Cloud](../how-to/install-gcp.md).

## 1. Sign in

```sh
export SANDCASTLE_URL=https://sandcastle.example.com
sandcastle login
```

Open the printed link in your browser and authorize the request.

## 2. Create a staging

Pick a name nobody else uses. Creating a name that exists **updates** that
staging. This example deploys the API from pull request 76 with every other
service from its default branch.

```sh
sandcastle create checkout-76 'api=#76'
```

Keep the `seq` from the receipt. It identifies your request even if
someone updates the staging later.

## 3. Wait for the result

Use your own sequence number in place of `1`.

```sh
sandcastle wait checkout-76 --seq 1
```

A `ready` result lists the deployed commits and the URLs to open. If the
command exits 1, read `status` in the output and follow
[the tutorial's table](../tutorials/first-staging.md#follow-your-request).
A first deployment often stops at `awaiting_approval` until an approver
reviews the infrastructure.

## 4. Remove the staging

```sh
sandcastle destroy checkout-76
sandcastle wait checkout-76 --seq 2
```

Use the `seq` that `destroy` returns. Expect `destroyed`.

The [first staging tutorial](../tutorials/first-staging.md) walks through
the same steps with every check. See
[choosing service refs](../reference/commands.md#choosing-service-refs)
for the other ways to select a version.
