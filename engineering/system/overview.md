# How Sandcastle converges

Sandcastle is a self-hosted Rust service and GitHub App. A project runs
its own instance. The operator owns the instance and its bootstrap.
Sandcastle runs the project's approved infrastructure code for
[throwaway stagings](../../docs/concepts/lifecycle.md) and
[long-lived roots](../roots.md). The two paths share providers and a
reconciler. Only a staging can replay an interrupted apply from its bundle.

## Where to change the system

The [binary](../../crates/sandcastle/src/) wires the other crates together.
The core depends on provider traits and an injected clock. Keep network
calls in the implementations of those traits.

| Change | Start here |
| --- | --- |
| Authentication, MCP, REST, CLI or GitHub deliveries | [Request and reply boundaries](../interfaces.md), [server](../../crates/sandcastle-server/src/) and [GitHub client](../../crates/sandcastle-github/src/) |
| Admission, convergence, trust or teardown | [Core operations](../../crates/sandcastle-core/src/ops/), [builds and bundles](../staging.md) and [artifact cleanup](../cleanup.md) |
| Root approval, holds, saved plans, merge or drift | [Root runs](../roots.md) and [core records](../../crates/sandcastle-core/src/roots/) |
| Tool execution or state | [IaC runner](../../crates/sandcastle-iac/src/) for OpenTofu and Terraform, [local adapter](../../crates/sandcastle-local/src/) for processes, Docker and files |
| Cloud Run jobs, permissions or recovery | [Google Cloud adapter](../gcp.md), [bootstrap](../../bootstrap/gcp/) and [recovery](../gcp-recovery.md) |

## One admission per request

The Store is the recovery boundary. Each write or delete compares the
generation read. Generation zero creates a record. On conflict, read
again and recheck the preconditions. A timeout can hide a successful
write. Check the durable record before repeating an action.

```mermaid
sequenceDiagram
    participant S as serve
    participant D as Store
    participant C as converge
    S->>D: Record request ID and command
    S->>S: Resolve create refs to commits
    opt New or previously destroyed name
        S->>D: Reserve capacity in live
    end
    S->>D: Admit sequence and request ID in journal
    S->>D: Save answer on receipt
    S->>D: Claim launch key in lease
    S->>C: Start with key
    C->>D: Take lease if key still matches
    C->>D: Finish latest sequence and release lease together
```

A **sequence** (`seq`) identifies an admitted command for one name.
The [journal write](../../crates/sandcastle-core/src/ops/admit.rs)
checks the [command order](../interfaces.md#from-a-delivery-to-a-sequence)
and allocates the sequence. If the process dies before answering the
receipt, the journal still identifies the request. A pass can repair the
answer without admitting the command twice.

A staging's **incarnation** starts with the first create after absence or
destroy. Updates share its slot and can reuse its builds. Concurrent
creates for the same name share one [reservation](../../crates/sandcastle-core/src/ops/slots.rs).
A resumable receipt holds it even before the journal exists. Different
names contend on `live` for the last slot in `limits.stagings`.

## One execution per staging

The [lease](../../crates/sandcastle-core/src/ops/lease.rs) authorizes
one execution to converge the latest sequence. A newer command takes
over between steps. It cannot preempt an apply or migration. If the
execution lacks GitHub access for the new sequence, it releases the
lease before counting a start. A late execution with an obsolete key
cannot take the lease or commit a result.

If the launcher dies without recording a holder, look up the launch key.
The [local executor](../../crates/sandcastle-local/src/adapters.rs)
syncs a mark before spawning, passes the key in the child's arguments
and atomically replaces the mark with the process identity.

| Evidence after launcher death | Reconciliation |
| --- | --- |
| No mark or execution | Reclaim the same start. The launch never began. |
| Live execution | Record its identity and leave it running. |
| Dead holder or a mark without a recoverable execution | Count the start. Replace the key before another launch. After three dead or lost starts for one sequence, fail at `start`. |

[Cloud Run](../gcp-recovery.md#launches-and-leases) can still run a
container after reporting cancellation. Check renewals before takeover.

## The reconciler

Locally, `serve` runs a [pass](../../crates/sandcastle-core/src/ops/reconcile.rs)
at startup and every `limits.expiry_interval`. Config approval wakes the
loop. Root work and run completion can trigger earlier passes. On Google
Cloud, [jobs run the passes](../gcp-recovery.md#what-runs-the-next-pass).

A pass refreshes config, retries failed deliveries, resumes receipts,
recovers executions and queues teardown on expiry or basis closure.
A staging in `needs_attention` keeps its slot until an approver acts.
The pass also advances roots and drift, sweeps artifacts and reclaims
registry storage. Outstanding replies follow the pass.

A failed part reports its error and leaves other work runnable.
A Store failure marks the pass failed even when earlier writes succeeded.
Preserve that distinction when adding a step. The next pass must be able
to resume from those writes.
