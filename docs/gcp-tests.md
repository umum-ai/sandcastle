# Google Cloud: the tests

CI exercises the [Google Cloud adapter](gcp.md) on in-process doubles.
The live tests cost money. Write or run them only at the owner's explicit
request, limited to the requested scenarios (decisions 22 and 23).

On the [Google Cloud stand](../demo/gcp.md), the [end-to-end
test](e2e.md) `gcp_mcp_two_services` creates a staging over MCP with the
example stack and waits for `ready`. It checks both URLs, the Cloud Build
image and asset bundle, and one successful migration. After destroy and
reconciliation it checks for leftover labelled services and jobs, either
build digest in Artifact Registry, and objects under the staging's state
prefix. The original run's events must still be readable. The separate
[contract tests](#the-contract-tests) check individual API assumptions
in a real project without a stand.

## The doubles

The `double` feature provides local endpoints for each Google API. Tests
set the client base URLs to these endpoints and run `serve` and `converge`
in process. The `tofu` double uses the storage double for the native `gcs`
lock. The gate needs no Google credentials and makes no calls to Google.

| Double | What a test can exercise |
|---|---|
| Metadata server and Cloud Storage | Tokens, generation preconditions with nonsequential generations, paginated listings |
| Cloud Run and Cloud Logging | Jobs, executions, services and log entries that arrive on the test clock |
| Secret Manager (`double/secrets.rs`, `double/secrets/versions.rs`) | Enable, disable or delete a secret, deny access with 403, inspect `calls()` to distinguish metadata checks from value reads. Add, list and destroy versions. Listings filter by state and return two per page by default, newest first. The clock sets `createTime`. |
| IAM Credentials (`double/iam.rs`) | Inspect caller, target, scope and lifetime of each mint. `Google::accept_as` maps tokens to callers. Refuse a missing scope or lifetime above one hour with 400, or deny access with 403. |
| Cloud Build | Reject create with 403 (`Builds::deny`), fail a step by id or return 503 from a poll while the build continues (`Builds::unavailable`). A completed build reports each step's status and the build double pushes the artifacts. |
| Artifact Registry (`double/faults.rs`) | Tags and versions. Inject a status, silence or an unreadable success repeatedly at the challenge, token service, digest or metadata token request. |

`tests/it/asset_check.rs` also uses a byte server for broken connections,
truncated responses and an address without a listener.

## The contract tests

The gate builds and lints the `sandcastle-gcp` example `contract`. It
never runs it, even with `SANDCASTLE_GCP_TEST_PROJECT` set.
`xtask/src/contract.rs` rejects a workspace that exposes it as a test
target.

On request, `mise run contract -- [point…]` runs the named points or all
points if none are named. `scripts/contract.sh` uses the gate's build in
`SANDCASTLE_GCP_TEST_PROJECT` and `SANDCASTLE_GCP_TEST_REGION` (default
`europe-west1`). Supply `GOOGLE_OAUTH_ACCESS_TOKEN` or set
`GOOGLE_APPLICATION_CREDENTIALS` to an `authorized_user` ADC file. By
default the script uses the file for the active `gcloud` account.

Commit the log at `docs/contract/<UTC time>-<commit>.log` together with
the verdicts. Its first line identifies the commit. The four points
starting with `contract_` also run through the [end-to-end suite](e2e.md).
When `EPIC_EVIDENCE` is set, copy that suite's log from there into
`docs/contract/`.

Each point tests a hypothesis. The run exits 1 if a hypothesis is false,
a check cannot give a verdict or cleanup fails. Compare a false result
with the adapter and its double and correct any mismatch. A point that
gave its verdict is complete. Repair and repeat only a broken check.

The suite uses the prefix `sc-contract` for Cloud Run jobs and a service,
a tag key and value, a service account and its grant, an Artifact Registry
repository and a bucket. It removes leftovers before starting, cleans up
at the end and verifies that nothing remains. Cloud Build history keeps
the builds, which push nothing. The gate checks cleanup on doubles in
`tests/it/contract.rs` and the responses to `contract_stale_job_delete` in
`tests/it/contract_stale_job.rs`.

### API assumptions and evidence

Use the point names below with the contract example in
`crates/sandcastle-gcp/examples/contract/main.rs`. The evidence in
`docs/contract/` includes the eight individual API checks
(`20261207T212312Z-e456ff134897.log`), the execution name read across log
pages (`20261207T213653Z-9691841ea8d3.log`) and the four points shared
with E2E (`20261211T082804Z-38fe93ec1fce.log`).

Two Artifact Registry hypotheses return `false` for the observed behavior.
The adapter already handles asynchronous deletion. Running all points
against those responses still gives a nonzero exit.

| Point | Verdict | Behavior the adapter must handle |
|---|---|---|
| `run-operation-execution` | true | The metadata of the `jobs.run` operation contains the execution and its full resource name. |
| `execution-template-args` | true | Overridden arguments appear in `Execution.template`, so recovery can find a launch by `--launch <key>`. |
| `cloud-run-execution-short-name` | true | `CLOUD_RUN_EXECUTION` is the last segment of the name. Log searches may return an empty page with a next token. |
| `builds-tag-filter` | true | `builds.list` with `tags="<attempt>"` returns only builds with that tag. |
| `init-lock-false` | true | `tofu init -lock=false` succeeds on the `gcs` backend. |
| `override-backend` | true | A backend override in a stack with no backend sends state to `<prefix>/default.tfstate` in the bucket. |
| `tagged-version-delete` | false | Deleting a tagged version returns 200. The operation ends with code 9 (`FAILED_PRECONDITION`), leaving the version and tags intact. The check expects an immediate 400. |
| `version-delete-operation` | false | The check expects all deletes to finish in the first response. [Image removal](gcp.md#removing-an-image) polls until completion. |
| `contract_execution_cancelled` | true | A cancelled execution has a `completionTime`, `cancelledCount` 1 and a failed `Completed` condition with reason `CANCELLED`. |
| `contract_stale_etag` | true | A stale `etag` prevents deletion of a service (409) but `jobs.run` ignores it. A run preserves the job's `uid` and `generation`, a template update changes the generation and a replacement changes the UID. Even a label change can leave the generation intact. [Migrations](gcp-migrations.md) check all three. |
| `contract_stale_job_delete` | true | A stale `etag` prevents deletion of a job (409). [Recovery](gcp-recovery.md#remnants) deletes a remnant only with its current `etag`. |
| `contract_job_tag` | true | A job's IAM tag protects its executions too. A deleted tag key's name can be reused immediately. |
