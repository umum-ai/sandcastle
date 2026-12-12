# Add a cloud adapter

Use this guide to run Sandcastle on a platform other than Google Cloud or a
local Docker host. Work from a source checkout with the tools pinned in
`mise.toml`. The release documentation archive contains examples and the
Google Cloud bootstrap. You need the Rust workspace to implement and test
an adapter.

Start by checking two properties of the platform. Can you update a record
only if it still has the version you read? Can you identify a job that
started even if the client lost the response? Without those guarantees,
two executions could change the same staging after a crash. Resolve both
questions before provisioning an instance.

## 1. Add a provider crate and test its Store

Add a workspace member under `crates/`, following `sandcastle-gcp`. Give it
a dependency on `sandcastle-core` and the libraries it needs to talk to the
cloud. Keep provider clients out of the core. Use the trait definitions in
`crates/sandcastle-core/src` as the contract. All paths below starting in
`providers` are relative to that directory.

Implement `Store` from `store.rs` first. It holds the journal that tracks
each staging, approvals, saved plans and other durable records.

- Check keys with `check_key`. Return every matching key in sorted order for
  a prefix list, including results on later pages.
- Treat generations as opaque, nonzero values. `put` with generation zero
  creates a record only if the key is absent. Every successful write must
  assign a generation the key has never had, even after deletion.
- Compare and write or delete atomically. Return `StoreError::Conflict` for
  a stale generation, including a delete of an absent key. Propagate
  storage failures as `StoreError::Io`. A lost response can mean a write
  succeeded.

Call `sandcastle_core::store::contract(&store)` on an empty Store in an
acceptance test. Use `crates/sandcastle-gcp/tests/it/storage.rs` as a model.
Name the test so the following filter includes it.

```sh
mise run test:acceptance -- keeps_the_contract
```

Check that your test appears and passes alongside the Cloud Storage test.
If a stale write succeeds after delete and recreate, fix the generation
scheme before building recovery on it.

## 2. Make launches recoverable

Implement `Executor` in `providers.rs` for staging runs, root plans, root
applies and drift plans. See `sandcastle-gcp/src/executor.rs` under `crates/`.

1. Obtain short-lived credentials for the requested repositories. A
   destroy runs from saved bundles and needs no GitHub token. A root plan
   or apply reads one repository. Drift gets one token per repository.
2. Mark the launch key durably **before** sending a request that can start
   work. Pass the key to the execution. Record the unique execution ID
   when the platform acknowledges the launch.
3. Implement `launched` so a replacement process can recover that ID
   using the key, even for a completed execution. `Launch::NotBegun`
   means there was no mark. `Launch::Lost` means the launch began but
   no execution could be identified. A marked launch consumes a start
   even if the platform never spawned the worker.
   Return an error when the platform cannot answer the lookup.
4. Implement `alive` for executions and for the processes that own claims,
   including earlier instances of `serve` and `reconcile`. IDs must remain
   unique across restarts. If a container can start late or outlive a
   cancellation report, enable `Converge::renews` and use the launch key
   to prevent a replaced execution from taking the lease.
5. Set the [staging timeouts](../reference/configuration.md#staging-limits)
   at launch, including for a destroy without a GitHub token. Measure both
   from the same execution start across all steps and sequence changes.
   Enforce the hard timeout on the entire staging execution.

Keep retries under Sandcastle's control. Disable automatic retries of the
platform job. Use the injected `Clock` for polling, timeouts, leases and
backoff so tests can advance time without waiting.

## 3. Connect builds and cleanup

Pass the adapter's Docker or registry capabilities and its asset exporter
to `builders::Connections::compose` in the binary. Reuse the configured
[image builders](image-builders.md). Verify that the deployment can pull
each supported immutable reference. Reject incompatible access before
dispatch or implement delivery by digest and verify the destination.

Keep each staging's artifacts in its own **incarnation**, the lifetime
from creation through destruction. Recreating a deleted name starts a new
incarnation. Only the builder's layer cache may be shared between stagings.

| Trait | Implementation requirements | Google Cloud example |
|---|---|---|
| `Builder` in `providers.rs` | Tag each attempt. Recover a running or completed build by tag, return its digest and log or log URL, and report the builder version for the build key. Mount secrets through BuildKit. | `build.rs` |
| `Images` in `providers.rs` | List only this instance's images with all their tags. Remove only tags Sandcastle issued. Delete an untagged image by ID without forcing removal. | `images.rs` |
| `Registry` in `providers/registry.rs` | Store OCI asset bundles in an incarnation-specific repository. Find by tag, check and pull by digest, and remove manifests, tags and blobs only in that repository. | `assets.rs` |

Choose one way to publish assets. A builder may export the target stage's
files to `BuildRequest::exported` for the core to push. In that case,
`Registry::push` must record all blob and manifest digests before uploading
anything. Alternatively, implement `Builder::publishes` and publish to
`BuildRequest::destination` as part of the build. Return the manifest digest
and support recovery through `Builder::find`.

Use the layout defined in `crates/sandcastle-core/src/assets.rs` for both
paths. The artifact type is `application/vnd.sandcastle.assets.v1`. The
manifest refers to an empty OCI config and one gzipped tar layer. Tag the
manifest with the attempt ID for recovery. Pull it by digest for apply,
replay and destroy.

If deleting a manifest leaves stored bytes behind, implement `eligible` and
`free` to reclaim only unlinked data. Treat unreadable links as unresolved.
Check again while writes are excluded and record what was freed before
allowing writes to resume. On Artifact Registry deleting a version frees
its bytes, so these calls have no extra work.

## 4. Run the stack and long-lived roots

Implement the remaining traits alongside the provider clients. The
[stack contract](stack.md) defines what the adopter supplies.

| Trait | Implementation requirements | Google Cloud example |
|---|---|---|
| `StateBackend` in `providers.rs` | Read the staging lock, acquire it atomically with a fresh ID only when absent, and release only the generation you read. Leave a foreign lock intact. | `state.rs` |
| `Remnants` in `providers.rs` | Find resources with both the instance and staging labels. Report immutable IDs, creation times and ownership. Delete only the exact resource you found, even if another takes its name. | `remnants.rs` |
| `Jobs` in `providers/jobs.rs` | Check both labels, prevent overlapping migration runs, wait for completion and return exit status and output. Keep a failed exit distinct from a job that could not start. | `jobs.rs` |
| `Secrets` in `providers/secrets.rs` | Check access to environment and build secrets without disclosing values. Resolve names when needed. In errors, name only the source. | `secrets.rs` |
| `SharedStates` in `providers/read_state.rs` | Check listed sources without reading contents. Reject overlaps with writable state. Read each state afresh so the core can pass only outputs to the stack. | `read_state.rs` |

Use `NoSecrets` and `NoSharedStates` until you support those inputs. A
config that requests an unavailable source then fails the access check.

Implement `IacRunner` from `providers/iac.rs` beside
`crates/sandcastle-iac/src/gcs.rs`. Reuse `Tofu` for OpenTofu and
Terraform. Assign a durable backend location per staging. Apply and
destroy with the recorded inputs, list state, and match managed resources
by immutable ID when checking for resources outside state. Supply import
instructions for those resources. Keep sensitive output such as the raw
JSON from `tofu output` out of logs.

At the soft timeout, prevent new staging applies and destroys. Send one
interrupt to a running apply, destroy or its preparatory `init`. Keep the
state lock until the tool exits. If the execution dies, use the usual
lock recovery checks before resuming work.

[Long-lived roots](roots.md) use their own declared backends. Save each
plan and its dependency lock file. Check `StillLeads` immediately before
applying the saved plan in a fresh copy of the checkout. Drift plans save
no plan file and take no lock. Where you can prove that a dead run left a
backend lock, implement `LeftLocks` in `providers/iac.rs` to release it.
See `root_locks.rs` in the Google Cloud adapter.

## 5. Handle failed reads without repeating writes

An unavailable service cannot establish that an artifact or job is absent.
Report an error unless the provider confirms absence. For HTTP reads,
`answer::whole` marks incomplete responses, silence during a run, HTTP 408,
429 and 5xx as `providers::Passing`. Keep that cause in the error chain.
Exclude credentials, secret values and signed redirect URLs from errors.

The core retries `Registry::find`, `pull`, `contains` and downloads through
`Fetch`. Wrap other retryable external reads in `again::read` or
`again::download`. Inside a run the first retry waits five seconds and the
delay doubles. New attempts stop at three minutes, measured from the first
attempt for a read or the first fault for a download. Outside a run the
helpers make one attempt. Never wrap a launch, build submission, delete or
other mutation in those helpers.

## 6. Wire the binary and bootstrap

1. Add a settings type alongside `GcpCloud` in
   `crates/sandcastle-core/src/config/settings.rs`. Register it under
   `cloud` and document every key, default and example in the
   [configuration reference](../reference/configuration.md).
2. Dispatch on `cloud.adapter` in `crates/sandcastle/src/serve.rs` and
   `main.rs`. Follow `gcp.rs` for assembling `Ops` for the service and
   reconciler, `gcp/converge.rs` for `Converge`, and `gcp/root_run.rs` for
   plans, applies and drift. Include import and removal. Reuse
   `sandcastle-github` for GitHub and client metadata, and
   `sandcastle-local` for HTTP probes and binary downloads.
3. Register new Store record kinds and readers in
   `crates/sandcastle-core/src/kinds.rs`. Add upgrade coverage with
   `recorded/<version>/<adapter>/` for the current development version.
   Preserve released recordings. Verify that the next release can read
   every kind and destroy a staging from the previous release.
4. Create `bootstrap/<cloud>` with service deployment, storage, registry,
   secrets, jobs, short-lived credentials and a reconciliation schedule
   every five minutes. Follow the [identity boundaries](../concepts/security.md).
   Keep short-lived credentials in the adapter. Give the service access
   to the App signing key and pass scoped read tokens to cloud executions.
   The deployer must never write trust or config records.
   The roots identity must have separate state and cannot grant approval.
5. If `serve` has no background loop, implement `Passes` in `providers.rs`
   to launch reconciliation on demand. If the service lacks deletion rights,
   implement `Remover` there to launch cleanup under the correct identity
   without GitHub access.

## 7. Check failures as well as successful runs

Besides the Store test, cover three levels of behavior.

1. **Provider APIs.** Test each trait in `tests/it` against an in-process
   double of the documented API. Model lost responses, refused writes,
   truncated downloads and paginated lists. Keep doubles out of the
   production binary, as in `crates/sandcastle-gcp/src/double`.
2. **Sandcastle on the adapter.** Use the real handlers and core with those
   doubles and a manual clock. Follow `crates/sandcastle/tests/it/gcp_world`
   for setup. Cover creation through destruction, failures at each step,
   cleanup, secrets, roots and upgrades. Compare recovery behavior with
   the existing scenarios.

   ```sh
   mise run test:acceptance -- gcp_recovery
   ```

   This runs the Google Cloud recovery scenarios on doubles. Add a filter
   for your own tests and check that a lost launch response never creates
   duplicate work. If a replacement execution touches a resource twice,
   inspect the launch mark, lease and resource ID checks first.

3. **The real provider.** Only on the owner's explicit request, write or
   run separate contract checks for assumptions the doubles cannot prove.
   These checks can incur charges. Use a dedicated project, give each
   assumption a verdict and verify cleanup even after failure. For example,
   `crates/sandcastle-gcp/examples/contract` uses
   `SANDCASTLE_GCP_TEST_PROJECT` and `mise run contract -- <point>`. A false
   verdict means the code and double need review. An interrupted check
   leaves the assumption unverified.

Use filtered tests while developing. The full gate, `./scripts/ci.sh`, runs
the suites without starting the product, containers, build tools or IaC
executables in tests. Tests use doubles for outside services and advance a
clock instead of waiting in real time. Keep live checks separate from CI.
