# Testing Google Cloud API contracts

Use the [in-process tests](testing.md) to reproduce failures in the
[adapter](gcp.md). A live contract check answers a narrower question about
Google's API, such as whether a stale `etag` prevents a job from starting.
It needs a real project and no stand.

## Choose a double

Enable the [`double` feature](../crates/sandcastle-gcp/src/double/mod.rs)
in tests and point the REST clients at its local endpoints. CI needs no
Google credentials. Use the same test clock for the client, API and runner.

| Question | What to exercise |
|---|---|
| Can another writer win? | Use Cloud Storage's nonsequential generations, conditional writes and paginated listings. The IaC double uses this storage for native `gcs` locks. |
| Did a request fail before or after a write? | [Inject faults](../crates/sandcastle-gcp/src/double/faults.rs) at `Put` or `Wrote`. Test missing responses, partial bodies and slow progress separately. |
| Can recovery see a late execution or log? | Advance Cloud Run and Logging on the test clock. Include an empty page with a continuation token. |
| Who saw a secret? | Check `secrets.calls()` for metadata versus value reads. Disable a version, deny access or inspect version cleanup. Use `Google::accept_as` and `iam.mints()` to verify caller, target, scope and lifetime. |
| Did a build start? | Contrast `Builds::deny` with a failed poll (`Asked::Build`). Use `fail_step` for a failed fetch. Successful builds publish to the registry double. |
| Which registry request failed? | Inject faults at the challenge, metadata token, registry token, tag, digest, manifest or blob. [Asset checks](../crates/sandcastle-gcp/tests/it/asset_check.rs) also exercise broken connections and truncated responses. |

## The contract tests

**Live checks incur charges.** Write or run only the checks the owner
explicitly requests ([decisions 22 and 23](decisions.md#22-test-authorization)). The
[gate](../xtask/src/contract.rs) builds and lints the
[contract example](../crates/sandcastle-gcp/examples/contract/main.rs) and
rejects a workspace that would run it as a test, even with a project set.

1. Check the [budget](../demo/gcp.md#operator-setup) and reserve the `sc-contract` prefix in the test
   project. The suite removes leftovers **before** starting. Concurrent
   runs can delete each other's resources.
2. Set `SANDCASTLE_GCP_TEST_PROJECT` and, outside `europe-west1`,
   `SANDCASTLE_GCP_TEST_REGION`. Supply `GOOGLE_OAUTH_ACCESS_TOKEN` or
   point `GOOGLE_APPLICATION_CREDENTIALS` at an `authorized_user` ADC file.
   The [script](../scripts/contract.sh) defaults to the active `gcloud`
   account's file.
3. From the repository root, run `mise run contract -- <point> …`.
   Omit point names only when the owner asks for all. Related checks
   share setup and API calls. Only selected points report verdicts.
4. Check the verdicts **and** cleanup. Exit 1 can mean a false hypothesis,
   a broken check (no verdict) or incomplete cleanup. Compare a false
   verdict with both the adapter and its double. Repair and repeat only
   broken checks within the authorized scope.
5. Commit the raw `engineering/contract/<UTC time>-<commit>.log` with
   the findings. The first line identifies the revision. The
   [E2E runner](../scripts/stack-e2e.sh) also accepts the four
   `contract_` points. When it sets the log directory to `EPIC_EVIDENCE`,
   copy the contract log here unchanged.

Cleanup covers Cloud Run jobs and a service, a tag key and value, a service
account and grant, an Artifact Registry repository and a bucket. Cloud
Build history remains. Those builds push nothing. See the
[cleanup tests](../crates/sandcastle-gcp/tests/it/contract.rs) and
[job deletion tests](../crates/sandcastle-gcp/tests/it/contract_stale_job.rs).

For a failure across the assembled system, the separate
[`gcp_mcp_two_services` test](../crates/sandcastle/examples/e2e/two_services.rs)
needs the [cloud stand](../demo/gcp.md) and explicit authorization. It checks
MCP staging creation, both URLs, an image and asset build, one successful
migration, removal of services, jobs, digests and state after destroy, and
continued access to the original events.

## API assumptions and evidence

**Two Artifact Registry hypotheses are false.** Running all points
against the recorded behavior still returns a nonzero status. The
[initial run](contract/20261207T212312Z-e456ff134897.log) records the
HTTP responses. The [adapter test](../crates/sandcastle-gcp/tests/it/images.rs)
also checks how the client handles the final operation result.

| Point | Verdict | Consequence |
|---|---|---|
| `tagged-version-delete` | false | The request returned 200 with an operation instead of an immediate 400. Handle code 9 (`FAILED_PRECONDITION`) on completion and preserve the tagged version. |
| `version-delete-operation` | false | None of three untagged deletes finished in the first response. Poll the operation. |
| `run-operation-execution` | true | Read the full execution name from `jobs.run` operation metadata. |
| `execution-template-args` | true | Find a lost launch by its overridden arguments in `Execution.template`. |
| `cloud-run-execution-short-name` | true on [recheck](contract/20261207T213653Z-9691841ea8d3.log) | The first log lookup missed the entry. Follow all pages. `CLOUD_RUN_EXECUTION` is the last name segment. |
| `builds-tag-filter` | true | `builds.list` filters by `tags="<attempt>"`. |
| `init-lock-false` | true | `tofu init -lock=false` succeeds on `gcs`. |
| `override-backend` | true | The override sends a stack without a backend to `<prefix>/default.tfstate`. |
| `contract_execution_cancelled` | true | Cancellation set `completionTime`, `cancelledCount` to 1 and the failed `Completed` condition's reason to `CANCELLED`. |
| `contract_stale_etag` | true | A stale `etag` blocked service deletion (409) but `jobs.run` ignored it. A run preserved UID and generation. A template update changed generation, replacement changed UID and a label change left generation intact. [Compare all three](gcp-recovery.md#migrations). |
| `contract_stale_job_delete` | true | A stale `etag` blocked job deletion (409). |
| `contract_job_tag` | true | Executions inherited the job's IAM tag. The deleted tag key's name was immediately reusable. |

The [four-point run](contract/20261211T082804Z-38fe93ec1fce.log) records
the last four verdicts. Compare the
[earlier failures](contract/20261210T163708Z-fc90ee4a1959.log) with the
[tag](contract/20261210T170618Z-1a7a833aa87a.log),
[`etag`](contract/20261210T194025Z-6b55ddf102c6.log) and
[combined checks](contract/20261211T023055Z-dacd3c71c5d1.log) before
interpreting a change in verdict. Each log names the code that tested
the hypothesis.
