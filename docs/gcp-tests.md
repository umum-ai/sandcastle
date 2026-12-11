# Google Cloud: the tests

How the Google Cloud adapter ([gcp](gcp.md)) is tested: on in-process
doubles in the gate, and against a real project by the contract tests,
which the gate never runs.

## The doubles

The tests point the clients at in-process doubles by base URL
(`double/`, feature `double`): the metadata server's token, Cloud
Storage's objects, Cloud Run's jobs, their executions and its services,
Cloud Logging's entries (arriving on the test's clock), Cloud Build's builds, Artifact Registry's tags and versions (which the build
double pushes into) and Secret Manager's `versions.get` and `:access` of
`latest` (`double/secrets.rs`: the test adds, disables, deletes or denies a
secret, 403 on `:access` for a denied one, and `calls()` lists each call with
whether it read the value, which holds that no pass and no approval reads one),
with `addVersion`, `versions.list` (`filter=state:<STATE>`, newest first,
two a page unless `pageSize` says) and `versions.destroy` (its data gone),
each version's `createTime` on the test's clock (`double/secrets/versions.rs`),
and IAM Credentials' `generateAccessToken` (`double/iam.rs`: 400 for no
scope or a lifetime above an hour, 403 while the test refuses; each mint
recorded with its caller, the identity `Google::accept_as` gave its bearer
token, its target, scope and lifetime; a token is `ya29.minted-<n>`); a
build that ends sets each step's `status`, a failed one's failing step
(the one the test fails by its `id`, else the last) `FAILURE`, and a
build's get answers `503 UNAVAILABLE` as often as the test makes it
(`Builds::unavailable`), the build going on meanwhile, and a create answers `403 PERMISSION_DENIED`, making nothing, while the test denies it (`Builds::deny`); scripted from the APIs' documentation, handing out
nonsequential generations and lists in pages. `sandcastle`'s acceptance
tests run `serve` and `converge` on them, with a double of `tofu` on the
`gcs` backend whose native lock is the storage double's object. No test
talks to Google.

What the requests of an asset bundle's presence check meet is scripted on the
double (`double/faults.rs`: a status, no answer, or a success that cannot be
read, a number of times, for the challenge, the token service, the digest and
the metadata server's token). A connection that breaks, an answer cut short and
an address where nothing listens are held on a server of bytes
(`tests/it/asset_check.rs`).

## The contract tests

What the adapter assumes of Google's APIs is checked against a real
project by the contract tests: the example `contract` of `sandcastle-gcp`
(`crates/sandcastle-gcp/examples/contract`). The gate builds and lints it
(`cargo test` builds examples, clippy's `--all-targets` lints them) and
never runs it, whatever `SANDCASTLE_GCP_TEST_PROJECT` says: it is no test
target, and the xtask refuses a workspace where it would be one
(`xtask/src/contract.rs`). One command runs it: `mise run contract --
[point…]` (`scripts/contract.sh`), every point when none is named, in
`SANDCASTLE_GCP_TEST_PROJECT` (region `SANDCASTLE_GCP_TEST_REGION`, else
`europe-west1`), with the `authorized_user` ADC file of
`GOOGLE_APPLICATION_CREDENTIALS` (by default the one `gcloud` keeps for its
active account). It runs the gate's own build of the example, and keeps its
log at `docs/contract/<UTC time>-<commit>.log`, the first line naming the
commit it ran on; the log is committed with the verdicts below. The points
whose names begin with `contract_` also run as tests of
[the end-to-end set](e2e.md) by `scripts/stack-e2e.sh`, which keeps their log
in `EPIC_EVIDENCE` when that is set: it is copied to `docs/contract` with its
verdict.

Each point gives a verdict, `true` when Google answers as
the adapter assumed, `false` when it does not (a finding: the adapter and its
double are repaired to what Google answers), or breaks with none (the
suite's fault, or an answer not to be had); the run exits 1 after either. A point that gave its verdict
is not run again; one that broke is repaired and run again alone. All the
suite makes carries the prefix `sc-contract` (Cloud Run jobs and a service, a
tag key with its value, a service account with its grant in the project, an
Artifact Registry repository, a bucket); a run begins by removing what an earlier
broken run left under it and ends by removing all of it, then lists what
is left, which must be nothing (its cleanup held on the doubles by
`tests/it/contract.rs`, and what `contract_stale_job_delete` says of each
answer Google may give by `tests/it/contract_stale_job.rs`). Its Cloud Build
builds push nothing and stay in the build history, which keeps every build.

The verdicts of the first eight, on `fixmate-r0` (the logs `docs/contract/20261207T212312Z-e456ff134897.log`,
all eight points, and `docs/contract/20261207T213653Z-9691841ea8d3.log`,
the one point that run gave no true verdict on; both ended with nothing
left under the prefix). All eight have their verdict: no round runs them
again.
The next three are of 2026-12-10: the logs `docs/contract/20261210T163708Z-fc90ee4a1959.log`, and
`docs/contract/20261210T170618Z-1a7a833aa87a.log` of `contract_job_tag` alone, and
`docs/contract/20261210T194025Z-6b55ddf102c6.log` of `contract_stale_etag` alone, rewritten;
all three ran again on 2026-12-11: `docs/contract/20261211T023055Z-dacd3c71c5d1.log`.
`contract_stale_job_delete` ran on 2026-12-11, at commit `38fe93ec`: the log
`docs/contract/20261211T082804Z-38fe93ec1fce.log`, where those three gave true again.
Every point has its verdict.

| Point | Verdict | Run | What Google answered; the repair |
|---|---|---|---|
| the `Execution` in the metadata of `jobs.run`'s operation | true | 2026-12-07 | `metadata` of `@type` `…run.v2.Execution`, its `name` `…/jobs/<job>/executions/<job>-<5 chars>` |
| the overridden `args` in `Execution.template` | true | 2026-12-07 | `template.containers[0].args` the override's; the adapter's lookup of a launch by `--launch <key>` found the execution |
| `CLOUD_RUN_EXECUTION` being the short name | true | 2026-12-07, second run | the container read `<job>-<5 chars>`, the last segment of the name `jobs.run` answered (its line in Cloud Logging). The first run's `false` was the suite's: it read only Cloud Logging's first page, which may hold no entry while a search goes on; repaired, run again alone |
| `builds.list`'s filter `tags="…"` | true | 2026-12-07 | the build of that tag, and no build for another tag |
| `init -lock=false` | true | 2026-12-07 | `tofu init` on the `gcs` backend succeeded |
| an override file's backend where the stack declares none | true | 2026-12-07 | `apply` wrote the state as the bucket's object `<prefix>/default.tfstate`, no local `terraform.tfstate` |
| deleting a tagged version answers 400 `FAILED_PRECONDITION` | false | 2026-12-07 | the delete is accepted (200, an operation not done); the operation ends with the error 9 (`FAILED_PRECONDITION`, "Cannot delete version … because it is tagged."), the version and its tags kept. Repaired: the adapter takes that operation's end as done (it already did: its codes 9 and 5), its 400 branch removed, the double answers as Google (`tests/it/images.rs`) |
| a version delete's operation done at once | false | 2026-12-07 | not done in its first answer, in each of 3 deletes: the adapter reads the operation every second until done, as it did; nothing to repair |
| `contract_execution_cancelled`: an execution cancelled while its task runs reads, to the recovery, as ended: `completionTime` set, `cancelledCount` 1, its `Completed` condition's `executionReason` `CANCELLED` | true | 2026-12-10 | `completionTime` set, `cancelledCount` 1, the other counts absent, the condition `CONDITION_FAILED` with the reason `CANCELLED`; the recovery reads it ended |
| `contract_stale_etag`: with an `etag` no longer current, `jobs.run` is accepted and makes one execution, and a service's delete is refused 409, the service kept; a job's own run changes neither its `uid` nor its `generation`, an update of its template changes its `generation`, and a job deleted and made anew under the same name has another `uid` | true | 2026-12-11; the `etag` alone on 2026-12-10 too | the service's delete is refused 409 `ABORTED`, the service kept; `jobs.run` reads the field and ignores it: with the `etag` of an earlier version, and with one that never was, it answers 200 and runs the job as it is now. The point first asked for a refusal of `jobs.run` too and gave false: the adapter and its double took that `etag` for a guard; repaired: the adapter (`jobs.rs`) sends none and compares the job's labels, `uid` and `generation` right before the start and right after it ([migrations](gcp-migrations.md)), the double (`double/run`) ignores one, runs the job as it stands and leaves the run's trace on it. The job's own run kept its `uid` and its `generation` 1, the update of its template made that 2, and the job made anew had another `uid`. Outside the verdict: a change of the job's labels, and putting them back, left the `generation` 1 |
| `contract_stale_job_delete`: a job's delete with an `etag` no longer current is refused 409 and the job stays, which the recovery relies on when it removes a job a dead start left outside the state ([recovery](gcp-recovery.md#remnants)) | true | 2026-12-11 | the delete with the `etag` of the version before is refused 409 `ABORTED`, the job there with its `uid`; the delete with the current `etag` is answered 200 and the job is gone |
| `contract_job_tag`: an execution carries the tag bound to its job (an account granted `run.admin` on all but that tag reads the execution before its job is tagged and is refused after), and the name of a deleted tag key is free at once | true | 2026-12-10, third run | the execution's get is allowed before the tag and 403 after, and the key's name is free at once. The first run broke by the suite's fault: it asked Resource Manager for the execution's effective tags, which it answers for jobs and services and refuses for an execution (400) |
