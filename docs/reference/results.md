# Staging results

Check `name`, `seq` and `status` first. A staging name can span several
deployments. Its sequence number identifies the request that produced
this result. Only `ready` confirms that the selected commits passed the
stack's migrations and probes.

The [CLI](commands.md) prints the result as YAML for `status` and `wait`.
GitHub replies show it for `status` and track it for `create` and `destroy`.
[REST](rest.md) and [MCP](mcp.md) use the same fields. A refused request
such as `unresolved_ref` has an [error code](errors.md) and no new sequence.

## Status values

| `status` | What happened | Next action |
|---|---|---|
| `converging` | A deployment or teardown is in progress. | Wait again for the same `seq`. A wait timeout does not cancel the request. |
| `ready` | The stack applied and all configured migrations and probes passed. | Verify `composition` and open the addresses in `urls`. |
| `awaiting_approval` | Infrastructure needs review before this sequence can build or apply anything. | Ask an approver to inspect [approval](#approval). Wait on the same sequence after approval. |
| `needs_attention` | Sandcastle stopped for a state lock or resources outside its state. | Follow [attention](#attention). Automatic expiry pauses here. |
| `failed` | A step failed. Resources can still be running. | Read [error](#failures) and the [event log](#event-log) before retrying or removing the staging. |
| `destroyed` | Teardown finished and the staging left the live list. | The name is available again. Background cleanup can still be removing build artifacts. |
| `superseded` | A newer request replaced an active or paused sequence. | Check `superseded_by` and the current status before following the newer request. |

The CLI's `wait` exits 0 for `ready` and `destroyed` only. Both
`awaiting_approval` and `needs_attention` return immediately with exit 1.
See [exit codes](commands.md#exit-codes).

## Result block

In this example, sequence 3 built a new `hello` image and reused the
`site` assets from sequence 1. The identifiers and URLs are illustrative.

```yaml
version: sandcastle-result/v1
name: infra-12
seq: 3
status: ready
superseded_by: null
basis: acme/infra#12
composition:
  hello:
    requested: '#76'
    sha: 3f9ce20d97e1062e85fac3261d02a7b2622589fc
  site:
    requested: main
    sha: 81aa91d462eeca627dcc259d4dff4f9e366a19ee
urls:
  hello: https://hello-infra-12.example.com
  site: https://site-infra-12.example.com
phases: {resolve: 2, build: 140, iac: 1, apply: 95, migrate: 12, probe: 20}
builds:
  hello:
    digest: sha256:9999cfb27d8a621754d519f7f492d0e833b2dceaed0a9a62f5102ab72b933e21
    built: true
    from: {name: infra-12, seq: 3}
    link: https://sandcastle.example.com/logs/infra-12/3/4fe02c921c584a11aa0c872b103075ef
  site:
    digest: sha256:fdc8ea03c168d7e3eaa8a8f141d38594fe62aa368465daf7674df777b5ca0c15
    reference: registry.example.com/infra-12-1/site@sha256:fdc8ea03c168d7e3eaa8a8f141d38594fe62aa368465daf7674df777b5ca0c15
    built: false
    from: {name: infra-12, seq: 1}
    link: https://sandcastle.example.com/logs/infra-12/1/d865e47d10792f4666cf0ffec37fe92f
error: null
approval: null
attention: null
expires_at: '2026-12-07T10:00:00Z'
```

| Field | Meaning |
|---|---|
| `version` | Format identifier, always `sandcastle-result/v1`. |
| `name`, `seq` | Staging name and sequence number. Numbers keep increasing across teardown and reuse of the name. |
| `basis` | Issue or PR the staging was [bound to at creation](commands.md#binding-and-cleanup), or null. |
| `composition` | The selected ref (`requested`) and pinned commit (`sha`) per service. A failed run can show commits that never ran. |
| `urls` | Addresses from the stack's `sandcastle` output. During an update these can still point to the preceding deployment. Teardown clears them on success. |
| `phases` | Whole seconds per recorded phase. Some runs skip phases. A teardown can include `iac` time within `destroy`, so adding the values can double-count time. |
| `builds` | Each available image or asset bundle has a `digest`, build origin (`from`) and output `link`. Published images and asset bundles also have an immutable registry `reference`. |
| `expires_at` | UTC time in RFC 3339 format. Each accepted create or update resets the deadline using `limits.ttl`. |
| `error`, `approval`, `attention` | Details for `failed`, `awaiting_approval` and `needs_attention` respectively. Each is null for other statuses. |

Read `composition.<service>.sha` for a source commit and
`builds.<service>.digest` for an artifact. The result has no top-level
`digest`. To follow the current step, read the [event log](#event-log).

`built: true` means this sequence produced the build. `built: false` means
an earlier sequence of the same live staging produced it. Reuse depends
on build inputs, so a different commit can reuse a build. Destroying and
recreating a staging starts a fresh set of artifacts.

`superseded_by` is normally null. When you wait on a superseded sequence,
it gives the **next** sequence number, which may itself have been replaced.
The block keeps `version`, `name`, `seq` and `status`. The maps are empty,
`expires_at` is an empty string and the remaining optional fields are null.

`sandcastle list` returns `stagings`, an array of summaries. Each contains
`name`, `seq`, `status`, `approval`, `attention`, `expires_at`, `composition`
and `basis`. Use `sandcastle status <name>` for the URLs and failure details.

## Approval

An `approval` has an `id` and a list of `components` that need review.
Each component names its repository (`repo`) and entry directory (`path`).

- `directories` lists local paths to review. Each has a `diff_url`.
- `remote_modules`, when present, lists remote paths with `repo`, pinned
  `commit`, `path` and `diff_url`.

The comparison starts at the last approved commit for that directory, or
the default branch on first review. The first comparison can be empty if
the proposed commit is already on that branch. **Read the actual files at
the proposed commit** before trusting them.

An approver who accepts the whole change runs `sandcastle approve <id>`
with `approval.id`. The response lists the components and the `name` and
`seq` of each staging restarted under `restarted`. Several stagings can
be waiting for the same content. See [how trust works](../concepts/security.md).

## Attention

Read `attention.cause` before acting. A staging in this state waits for
a human even if its TTL passes or its basis closes.

| Cause | Fields and action |
|---|---|
| `lock` | Check `lock.id` and `lock.holder`. After verifying the writer has stopped, an approver can release that specific lock to resume the sequence. |
| `outside_state` | Read `message`. Each item in `resources` gives a `name`, `id` and `import` command. Google Cloud also supplies a `delete` command. Identify each resource before importing or removing it. |

Follow the [recovery procedure](../how-to/operations.md) before running
these commands. After resolving resources outside the state, an approver
who is also in `allow` must request an update or teardown.

## Failures

For a failed sequence, read `error.step` and `error.message` first.
For example, this fragment identifies a migration that failed after apply.

```yaml
error:
  step: migrate
  message: migration job hello-migrate exited with code 1
  excerpt: "database connection timed out"
  links:
    - https://sandcastle.example.com/logs/infra-12/4/c7304d0d47e7f92cba1aac4446fa3ff5
```

| `step` | What to inspect |
|---|---|
| `start` | A launch failed or all three starts ended unexpectedly. Check the execution and storage errors before requesting another run. |
| `trust` | Sandcastle could not fetch or accept the stack or a module. Check repository access and the source or path in the message. |
| `build` | An image or asset build failed. Check the service, build inputs and builder output. |
| `iac` | Check the requested OpenTofu or Terraform binary, asset retrieval and access to each shared state. |
| `apply` | Check the infrastructure output and access to `env_secrets`. An apply can leave partial changes. |
| `migrate` | Check the job and its output. Verify which migrations already ran before trying again. |
| `probe` | Check the URL, last response and expected result. |
| `destroy` | Check the teardown output and any remaining state entries or labelled resources. |

`excerpt` normally holds the end of the failing tool's output, up to 40
lines and 4 KiB. A probe shows the URL and last outcome with the beginning
of the response body when available. Some failures have no output or links.
After correcting the cause, repeat `create` with the intended refs and basis
or retry `destroy` with a fresh request ID.

## Event log

`sandcastle logs <name> --seq 3` returns `name`, `seq` and an ordered
`events` array. Each event has an `at` timestamp in UTC and an `event` type.

- `started` and `ended` identify a step and, for migrations, a job.
  `ended` includes `duration_ms` and output `links`.
- `execution_started`, `dead_holder` and `lost_start` help explain a
  restart. An `apply_bundle` with `replay: true` indicates that recovery
  reused the recorded inputs for an interrupted apply.
- `iac_downloaded` and `iac_reused` identify the binary and checksum.
  `image` and `asset` identify what each service built or reused.
- `awaiting_approval`, `trusted`, `needs_attention` and `unlocked` record
  pauses and decisions. `failed` carries the failure details. Look for
  `finished` or `superseded` to see how the run ended.

Sandcastle stores at most **256 KiB** of event log JSON per sequence.
To stay within the limit, it drops intermediate step events first.
If the log still exceeds the limit, it can drop other events too.
It keeps the failure and the final outcome, but can shorten large error
messages and omit details such as the list of resources outside state.

A single `truncated` event marks the change. Its `dropped` field counts
whole events omitted. Zero means only event details were shortened.
For the current sequence, run `sandcastle status <name>` to check the
error, approval details or recovery commands before acting.

For tool output above 16 MiB, Sandcastle keeps the first and last 8 MiB
and marks the gap.

Treat output links as credentials. Anyone with a Sandcastle log URL can
read it unless the operator has enabled the optional link password.
Logs can contain secrets and may outlive the staging.
