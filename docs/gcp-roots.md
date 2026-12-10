# Google Cloud: long-lived roots

What `bootstrap/gcp` makes for the long-lived roots (PRD §14, [roots](roots.md))
beside the instance itself ([gcp](gcp.md)): an identity of their own, the
Cloud Run job of their runs and the grants that part their records and states
from the stagings' (`bootstrap/gcp/roots.tf`).

## The identity and its grants

The roots identity is the service account `<prefix>-roots`
(`cloud.gcp.roots_account`). It holds, each on its narrowest resource:

| On | Role | For |
|---|---|---|
| each bucket of `root_states`, the objects under a listed prefix | `storage.objectUser`, under a condition | the roots' states and their backend locks |
| each such bucket itself, no object of it | `storage.objectViewer`, under a condition | listing, which the `gcs` backend does at `init` |
| the Store's bucket | `storage.objectViewer` | reading every record |
| the Store's bucket, the objects under `roots/run/` | `storage.objectUser`, under a condition | the runs' records |
| the settings secret | `secretmanager.secretAccessor` | the instance settings |
| the roots job | `run.viewer` | its own executions |
| the reconcile job | `run.invoker` | running a pass as the job is, without overrides |

Nothing else: no project-level grant, no other secret (never the App key), no
run of the converge job or of its own, nothing on the stagings' states, images
or builds. What the roots themselves manage is the adopter's to grant to this
account, outside the module.

## The records and who writes them

Every record of the roots but a PR's reply begins with `roots/`
(`sandcastle-core`'s `roots/keys.rs`); no staging's record does, as no
staging's name holds a `/`.

| Keys | What | Written by |
|---|---|---|
| `roots/run/…` | the runs' leases and outcomes, plan sets, saved plans, lock files, drift plans' outputs, full outputs | the roots identity (and the service) |
| `roots/prs/`, `roots/applies/`, `roots/holds/`, `roots/drift/`, `roots/launches/` | the PRs and their approvals, the admissions of applies, the holds and unlocks, the drift reported, the launch marks | the service alone |
| `replies/…` | the replies, a PR's roots reply among them | the service alone |

So a run reads its approval, its admission and its hold, and can give itself
none. The rights are IAM conditions on the objects' names, which begin with
`projects/_/buckets/<store>/objects/`: a key moved out of its beginning
changes hands.

## The job

`<prefix>-roots` (`cloud.gcp.roots_job`) runs `sandcastle root-run --settings
/secrets/settings/settings.yaml` as the roots identity, its real args the
overrides of each execution: the instance's image by digest, one task, no
retries, only the settings secret mounted. Its timeout is 6 hours: an apply
cut short leaves its state locked. Its size is the converge job's unless
`roots_cpu` or `roots_memory` says another; the outputs of those names give
the effective one. It carries the instance's tag
([the identities](gcp.md#the-identities)).

## The variable `root_states`

A list of `gs://<bucket>/<prefix>` (default `[]`, the form of
[`read_state`](gcp-secrets.md#shared-states-in-bootstrapgcp), no `/` at the
end): the `bucket` and `prefix` of each root's `gcs` backend. Everything under
`<prefix>/` opens to the roots identity, `default.tfstate` and its lock
`default.tflock` included; `net` opens nothing of `net-2`. An entry may repeat
or hold another. Each bucket needs uniform access (IAM conditions), and
whoever applies the module the right to set its IAM policy.

The plan fails (a `precondition` of `roots_state`) for:

- a state in a bucket of the instance's own (the Store's, the stagings'
  states', the build source's): the deployer or the service writes there;
- a `read_state` source whose object lies inside a listed prefix: `serve` and
  the deployer would read a root's state.

## What the deployer and the service can

- The service runs the roots job with overrides (`run.jobsExecutorWithOverrides`)
  and reads its executions (`run.viewer`), on that job alone; it writes the
  whole Store. It holds nothing on the roots' states.
- The deployer reads the Store, the roots' records among it, and every Cloud
  Run resource. It writes nothing under `roots/` nor `replies/`, cannot run,
  change or delete the roots job (its tag), and holds nothing on the roots'
  states.
- Nobody acts as the roots identity or mints a token of it, and nobody runs
  the reconcile job with overrides.
