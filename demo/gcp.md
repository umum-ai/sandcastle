# Google Cloud test stand

**This stand costs money and can push a build branch to GitHub.**
The [owner's decisions](../engineering/decisions.md) limit the total budget
to $10 across runs in `fixmate-r0`. The owner's `fixmate-r0-tfstate` bucket
is off limits. Use the [local stand](README.md) for Docker alone.

## Operator setup

Use a unique `EPIC_ID` for the entire run. Keep the checkout, credentials
and local state available through teardown. The [T3 tasks](../t3.json)
use the host's Docker daemon, authenticated `gcloud` account and
[pinned tools](../mise.toml).

1. Once a milestone that needs a stand has passed its epic, request
   `stack-build`. If the [image tag](../scripts/image-tag.sh) is missing
   from public GHCR, this pushes the committed HEAD to `stand/<tag>`.
   [GitHub Actions](../.github/workflows/image.yml) builds the image.
   Uncommitted image inputs block startup.
2. Run `stack-up` for the same key. It checks spend before starting either
   stand, starts the local instance first and then runs [gcp-up.sh](../scripts/gcp-up.sh).
   A missing image triggers the same build request. If the tag is still
   absent after 20 minutes, inspect the reported workflow run before retrying.
3. Expect the local and cloud URLs, `SANDCASTLE_STACK_ENV` and
   `SANDCASTLE_GCP_ENV`. Keep both files and the output private. The cloud
   environment includes credentials and privileged commands. On failure,
   check the reported `stack-up.log` and [tear down](#operator-teardown)
   any partial deployment.

Exit 75 indicates a blocker such as unknown spend, a reached limit or a
refused image push. Ask the owner for the missing access or budget. Do
not rebuild. `SANDCASTLE_GCP_SPEND_LIMIT` can only lower the cap.

Check `SANDCASTLE_GCP_SPEND_SOURCE` and `SANDCASTLE_GCP_SPEND_ESTIMATED`
alongside `SANDCASTLE_GCP_SPEND` (USD). The [estimate](../scripts/stack-lib/gcp-spend.sh)
covers Cloud Run and Cloud Build usage absent from the billing export.
Recent usage can lag, and other services count only once billed. Unexpected
export units or machine names can double-count usage. Leave headroom.

## QA access

Use only the printed interfaces, logins and helpers. QA has no direct
`gcloud` or console access. The scripts below use the operator's credentials
where necessary. Keep the default timers and report blocked checks to the
owner. [Paid contract tests](../engineering/contracts.md) require a separate
explicit request.

- Open `SANDCASTLE_GCP_GITHUB_PAGE` before using browser login or the
  GitHub App form. The link sets a cookie. Treat the link as a password.
  Without it, the fake GitHub can return 403 without prompting.
- The [example stack](repos/demo/infra-gcp/main/stack/main.tf) deploys
  `hello` and `site`. The hello page shows the private package contents.
  The site serves the staging name, `proof.html` and `shared.html`.
  For an approved change, set `id` to the reviewed `approval.id` and check
  `restarted` for the expected staging and sequence. The explicit empty
  body avoids HTTP 411 on Cloud Run.

```bash
curl -sS -X POST --data-binary '' "$SANDCASTLE_GCP_REST_URL/approvals/$id" -H "Authorization: Bearer $SANDCASTLE_GCP_APPROVER_TOKEN" | jq -c .restarted
```

For the [two root PRs](README.md#long-lived-roots), use the
`SANDCASTLE_GCP_ROOTS_*` equivalents. Run `"$SANDCASTLE_GCP_APPROVER_LOGIN"`
before using the approver CLI and again on token expiry. Use
`"$SANDCASTLE_GCP_RECONCILE"` for an immediate pass.

The [cloud helpers](../scripts/stack-lib/gcp-roots.sh) arm a slow apply
through the fake GitHub. Its bucket preserves the flag and PRs across
container replacements. `SANDCASTLE_GCP_ROOTS_INTERRUPT` cancels **all running root applies**
on this stand. A pass can still see a recent renewal and leave a cancelled
run alone. Report the observed status without waiting for a timer.
For `apply_interrupted`, follow [root recovery](../docs/how-to/roots.md#recover-a-failed-or-interrupted-apply).
Leave the GCS lock to the recovery run. The drift helper impersonates the
roots identity and changes real state, invalidating saved plans.

## Operator fault injection

For a requested staging interruption, the `slow` ref of `demo/infra-gcp`
keeps apply and destroy open. [gcp-cancel.sh](../scripts/gcp-cancel.sh)
can target the execution by its lock, an active build or a log event.
Isolate the run when using `build`. That condition can match another
build in the same region. This tool requires operator access.

## Operator teardown

**Run `stack-down` with the original key after use, including a partial
start. Never leave a stand running between milestones.** This deletes
cloud resources first, then attempts local cleanup even if cloud cleanup
failed. [gcp-down.sh](../scripts/gcp-down.sh) uses the exact ownership label
or description as well as the name prefix. Two keys can share a prefix.
Deletion includes every object version in owned buckets, including root
state and locks. Project APIs and the GHCR image remain.

Require exit 0, `SANDCASTLE_GCP_LEFT=0` and a final spend reading.
A positive or unknown count requires investigation. Check
`SANDCASTLE_GCP_INVENTORY` and stderr, keep the remaining state directory
and retry teardown with the same key once access is restored. A failed
spend measurement can fail teardown even after deletion succeeded.

### Independent inventory

For an extra operator check, replace `sc-…` with the printed
`SANDCASTLE_GCP_PREFIX`. This count includes soft-deleted buckets and IAM
bindings. Expect 0. A match calls for an ownership check and **never**
authorizes deletion. Disabled APIs count as empty. Other listing failures
return nonzero without a count. Run the block in Bash.

```bash
bash -s fixmate-r0 europe-west1 sc-… <<'SH'   # the prefix gcp-up printed (SANDCASTLE_GCP_PREFIX)
(
  set -euo pipefail
  p=$1 r=$2 x=$3 t="$(mktemp)"
  trap 'rm -f "$t"' EXIT
  apis="$(gcloud services list --enabled --project "$p" --format='value(config.name)' </dev/null)"
  on() { grep -qx "$1.googleapis.com" <<<"$apis"; }
  {
    if on run; then
      gcloud run services list --project "$p" --region "$r" --format='value(metadata.name)'
      gcloud run jobs list --project "$p" --region "$r" --format='value(metadata.name)'
    fi
    if on cloudscheduler; then gcloud scheduler jobs list --project "$p" --location "$r" --format='value(name)'; fi
    if on cloudresourcemanager; then gcloud resource-manager tags keys list --parent "projects/$p" --format='value(shortName)'; fi
    if on storage; then
      gcloud storage buckets list --project "$p" --format='value(name)'
      token="$(gcloud auth print-access-token)" page=""
      while :; do   # every page: a failed one fails the inventory
        json="$(curl -fsS -G -H "Authorization: Bearer $token" --data-urlencode "project=$p" \
          --data-urlencode softDeleted=true --data-urlencode 'fields=items(name),nextPageToken' \
          ${page:+--data-urlencode "pageToken=$page"} https://storage.googleapis.com/storage/v1/b)"
        jq -r '.items[]?.name' <<<"$json"
        page="$(jq -r '.nextPageToken // empty' <<<"$json")"
        [[ -n "$page" ]] || break
      done
    fi
    if on artifactregistry; then gcloud artifacts repositories list --project "$p" --location "$r" --format='value(name)'; fi
    if on secretmanager; then gcloud secrets list --project "$p" --format='value(name)'; fi
    if on logging; then gcloud logging views list --project "$p" --bucket=_Default --location=global --format='value(name)'; fi
    if on iam; then gcloud iam service-accounts list --project "$p" --format='value(email)'; fi
    gcloud projects get-iam-policy "$p" --format=json | jq -r '.bindings[].members[]'
  } </dev/null >"$t"
  grep -c -- "$x" "$t" || true
)
SH
```

[Offline tests](../crates/sandcastle/tests/it/stack_lib/gcp_walk.rs)
exercise this inventory and the approval request with simulated services.
