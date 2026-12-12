# How a staging survives a restart

A [staging](../docs/concepts/lifecycle.md) can outlive a branch, an
execution and the config that admitted it. When changing
[`Converge`](../crates/sandcastle-core/src/ops/converge.rs), distinguish
when each input becomes fixed.

| When | What a subsequent step reads |
|---|---|
| Admission | The journal for this sequence holds the source config and pinned commits. A restart never resolves the refs again. |
| Launch | The launcher passes both [staging timeouts](decisions.md#33-staging-execution-timeouts) from the approved config, even on a destroy. |
| Execution start | The execution reads the current `env`, `env_secrets`, `read_state` and `iac` once. It keeps those settings even if it switches to a newer sequence between steps. |
| Apply | The saved bundle supplies the code and inputs for replay and teardown. It pins the sources of secrets and shared state. Each run reads their values afresh. |

The [local watchdog](../crates/sandcastle-local/src/watchdog.rs) runs on
its own thread so a blocking call cannot prevent process termination.
The kernel kills the tool when its launching thread exits. Only a
successor that verifies the previous holder is dead may recover its
lock. [Cloud Run](gcp-recovery.md#staging-task-timeout) enforces the
hard timeout itself.

## Two approval races

**Prevent a slow config read from undoing a newer one.**
[`control`](../crates/sandcastle-core/src/control.rs) reads the generation of
`config/current` **before** fetching the control file. Every successful read
writes against that generation, even when the file is unchanged. A conflict
forces a fresh read. The record holds the approved config, any pending review
and the IDs that were once pending. The ID hashes file bytes, so a secret
can disappear without changing it. Passes recheck access to secrets and
shared states. Approval checks again on the generation it promotes. On
Google Cloud, approval also checks that one App installation covers the
repositories a single execution token must read.

**An approval can arrive before the execution records its wait.**
Before building, the execution checks the stack, then service modules in
name order. If any lack trust, it records `awaiting_approval` and releases
the lease in one journal write. It then reads trust again. Meanwhile,
[approval](../crates/sandcastle-core/src/ops/configs.rs) writes trust before
scanning waiters. Either side can resume the same sequence. A conditional
journal write decides who wins. Reconciliation repeats the scan in case
the approver's process died.

## Run only approved infrastructure code

The [approval model](../docs/concepts/security.md#what-an-approval-authorizes)
depends on [closure discovery](../crates/sandcastle-core/src/closure.rs)
and [bundle layout](../crates/sandcastle-core/src/bundles.rs) agreeing.
Check both when extending the syntax accepted by `validate` or `trust`.

- Follow calls transitively, including HCL and JSON overrides and the stack
  test files read by `init`. Include every declared source in the digest.
  Only the effective remote source needs a generated override pointing to
  the bundled copy. It must sort last and overwrite nothing. Test-file
  calls must be local because these overrides cannot redirect them.
- Walk each path component before resolving `..`. Reject repository links
  and escapes. Only the literal `../svc/<name>` at the stack entry selects
  another component. Generate that link when materializing the bundle so
  relative calls resolve from the service's own tree.
- OpenTofu follows calls in a shadowing `.tofu` file but keeps both files
  in the digest and bundle. Terraform excludes OpenTofu files. Preserve
  reached directories even when that leaves them empty.
- Offline validation checks the syntax, repository and full pin of a
  remote source. At execution time, require GitHub to resolve the SHA to
  itself and inspect the pinned checkout recursively. The remote repo and
  commit enter the caller's digest. The caller's own commit can change
  without changing that digest.

The approval ID hashes the ordered list of untrusted component digests.
The directory comparisons shown for review can change independently.
Write [directory records](../crates/sandcastle-core/src/trust/dirs.rs)
for the entire closure before publishing any `trust/<digest>` record,
which can immediately unblock a staging. Compare each directory's own
files against the last approval, linking to the default branch for a
first review. Refresh pending comparisons after each approval. A new
remote pin can require approval even when no directory appears in the diff.

## Recover a build by its attempt tag

[`builds/<incarnation>/<key>`](../crates/sandcastle-core/src/builds.rs) scopes
reuse to one staging from its initial create through destruction. Only the
BuildKit layer cache is shared across stagings. Give each checkout a unique
final directory name. BuildKit can otherwise reuse stale files of the same
size and modification time. See [which inputs change the build key](../docs/reference/configuration.md#services-and-builds).

Claim a miss with a conditional write before submitting the build. Wait for
a live claimant. After a crash, [take over the claim](../crates/sandcastle-core/src/ops/build.rs)
and look up the attempt tag through the builder or, for a local asset
push, the registry.

| Observation | Safe action |
|---|---|
| Attempt still running | Wait for it. |
| Output found, even after a lost push response | Take a [hold](cleanup.md) before indexing the image ID or asset digest. |
| Attempt failed or confirmed absent, including a successful build with no published asset | Make a fresh claim. |
| Outcome unreadable | Preserve the claim for recovery or cleanup. |

## Retrying external reads

Staging and [root runs](roots.md) use [the same retry policy](../crates/sandcastle-core/src/again.rs)
for reads from GitHub, registries, cloud APIs and IaC publishers. Keep
side effects such as starting a build, minting a token or applying a plan
outside the retry loop. A pass, admission or import gets no run retries.

Retry HTTP 408, 429 and 5xx, incomplete transfers and 20 seconds of
silence. Discard partial downloads. An asset presence check has 20 seconds
for the entire attempt. Start with a five-second delay and double it after
each failure. Start no attempt after three minutes measured from the first
attempt, or from the first fault for a download. Exclude waits for
[registry collection](cleanup.md#reclaiming-registry-storage). A failed
read cannot prove absence. Keep redirect URLs, redirected response bodies
and successful token responses out of diagnostics.

A [Store fault](../crates/sandcastle-server/tests/it/store_faults.rs)
during a step ends the execution like a crash.
Reconciliation allows up to three starts for a sequence. Exhaustion fails
the `start` step. A new update or destroy can still recover the staging.

## The apply boundary

[`Run::up`](../crates/sandcastle-core/src/ops/run.rs) pulls assets by digest,
reads shared outputs and resolves the IaC binary before taking the state
lock. Before writing any files, [check asset links](../crates/sandcastle-core/src/assets.rs)
for paths that escape the destination, including chains through hard
links. Pass the stack [local copies of shared outputs](../crates/sandcastle-core/src/providers/read_state.rs)
in source order. Inject secret values into the IaC environment at invocation.

[Verify downloads](../crates/sandcastle-core/src/binaries.rs) against the
publisher's archive checksum before extraction. Publish cached executables
by atomic rename. The bundle pins the **executable** checksum. Replay and
destroy must match it even after a new binary ships. Google Cloud
[`import`](../crates/sandcastle/src/gcp/import.rs) runs on the operator's
platform, so it selects by name and version there. Keep Terraform's plugin
cache private to the execution. OpenTofu can share one.

Under the lock, [apply](../crates/sandcastle-core/src/ops/apply.rs) saves
the bundle and compares labelled resources with state. Record the bundle
in the journal before calling IaC, even if a newer command arrived. The
next command must be able to destroy a partial deployment.

| Last durable observation | Recovery |
|---|---|
| Another execution left this sequence's apply pending | Replay the saved bundle without fetching project code or rebuilding. A missing pinned asset fails replay. |
| Apply returned an error | Clear pending but retain this and earlier bundles. The failed apply may have changed state. |
| Apply succeeded | In one write, mark the bundle good, clear pending and retire older references. A crash before that write can repeat the apply. |
| Migration or probe failed | Keep the applied bundle. Migrations can run again after a crash and need their own lock and history. |

Record the locker in the journal before acquiring the backend lock. A
restart can release the recorded lock of a dead execution. A foreign lock
requires an approver's `unlock` for that sequence, ID and generation. Only
the execution removes the matching lock. A replacement survives even if
the ID repeats. The local record is separate from the IaC tool's OS lock.

Only replay may remove resources outside state automatically. Require
instance ownership, creation since the sequence's first start and the
same resource identity at deletion. Recheck replacements. Anything left
requires [operator recovery](../docs/how-to/operations.md#recover-a-staging-in-needs_attention).
Keep the bundle referenced for import and subsequent teardown.

[Destroy](../crates/sandcastle-core/src/ops/destroy.rs) holds one state lock
across all bundles, newest first, continuing while resources remain in
state. With no bundle it runs no IaC. Verify both an empty state and an
empty labelled inventory even if the tool reported failure. Only then
clear state and journal references. [Artifact cleanup](cleanup.md) follows
separately. The [pending apply test](../crates/sandcastle-server/tests/it/bundles/pending.rs)
covers the crash between a successful apply and its journal write.

## Event log size

Bound the serialized `events/<name>/<seq>` record to 256 KiB on every
write, including a retry after a generation conflict. [Compaction](../crates/sandcastle-core/src/events/bound.rs)
keeps the failure and outcome, counts omitted events in one marker and
can shorten large diagnostics. Keep the full current result in the journal.

## Selecting and recovering the image executor

[Composition](../crates/sandcastle/src/builders.rs) connects image
executors separately from the asset exporter. Select the output first.
The staging journal pins the image connection for one sequence before
claiming any image. The next sequence selects again. The connection
identity and actual builder version enter the key. Each claim and hit
records its owner. A missing previous connection stops recovery.

[Actions](../crates/sandcastle-github/src/actions.rs) dispatches a
protected workflow tag once. The second conditional claim write marks
dispatch possible, even if the reply never arrives. Before this mark a
dead attempt can be replaced. After it, a missing run is ambiguous.
Save the run ID when known. Otherwise search by workflow, event,
reviewed commit and attempt title. Check the
run conclusion before looking up the package version. The workflow
checks the same ordered, length-prefixed tree hash as the build key.
The archive reader, dispatch credential, GHCR management token and
workflow publisher have separate authority.

The index, image hold and bundle keep the complete registry reference.
Docker pulls it before apply, including replay. Only released bundles
with a bare digest use the original host's repository lookup. The
[remover](cleanup.md) must retain the corresponding credentials even
when the new default no longer needs them.
