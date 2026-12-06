# Architecture

The parts of Sandcastle, the area each owns, which depends on which, and the
path of a request through them; how each area works inside is in the document
the [map](system/overview.md#the-documents) names for it.

## The parts

One repository, one Cargo workspace, one binary `sandcastle` (`serve`,
`converge`, `reconcile` and [the CLI](cli.md)). The crates are those of PRD
§7.1 except `sandcastle-gcp`, which does not exist: a crate is added when the
code first needs it.

| Part | Area it owns |
|---|---|
| `crates/sandcastle` | the binary: `serve`, `converge`, `reconcile`, the fake GitHub of the stand, the client commands of [the CLI](cli.md) and its offline `validate`; it puts the adapters and the core together |
| `crates/sandcastle-core` | the domain model and records, the core operations (PRD §6.1) and the converge run, [trust](trust.md), [builds](builds.md), [bundles](bundles.md), [removal](removal.md), [reclamation](reclaim.md), refresh tokens, the Store and the other provider traits (PRD §8), the injected clock, the fault-injection points |
| `crates/sandcastle-server` | the ways in: `/v1/health`, [REST](rest.md) under `/v1`, the MCP server at `/mcp`, the token endpoint, the browser flow and the discovery documents of [authentication](auth.md), the links to full output |
| `crates/sandcastle-github` | the GitHub client: repository contents (default branch, ref to SHA, the tree at a SHA), the account a GitHub token names, the GitHub App's user authorization, and the fetcher of clients' metadata documents |
| `crates/sandcastle-iac` | running the stack with `tofu` (PRD §9.2) |
| `crates/sandcastle-local` | the local adapter: a filesystem Store, child processes as executions, `buildx` on the local Docker, HTTP probes, the stand's OCI registry and its gate, the secret area, the fake GitHub |
| `xtask` | the runner of the gate (`xtask ci`) and its time budgets |
| `scripts/` | the gate's entry (`ci.sh`) and [the stand](../demo/README.md) (`stack-up.sh`, `stack-down.sh`, `stack-lib.sh`) |
| `demo/` | the demo project the stand's fake GitHub serves |

## Which depends on which

The core (`sandcastle-core`) depends only on the provider traits of PRD §8
and on an injected clock; an adapter (`sandcastle-local`) implements them.
`sandcastle-server`, `sandcastle-github`, `sandcastle-iac` and
`sandcastle-local` each depend on the core and on no other crate of the
workspace; the binary `sandcastle` depends on all of them.

## The path of a request

A caller reaches `serve` over MCP or [REST](rest.md) ([the CLI](cli.md) calls
REST), with an access token of [authentication](auth.md). The surface calls
the core operation (PRD §6.1); a create or a destroy writes its receipt, is
resolved and is admitted.

`serve` admits commands and records them in the Store; one `converge`
execution per staging does the work (build, apply, probe) and records the
terminal status. The latest admitted command wins: a staging has at most one
execution at a time (the holder of its lease in the journal, taken by the
execution and released in its terminal write), which reads the journal
between steps and converges the newest seq; older ones end superseded.
Different stagings converge in parallel, at most `limits.stagings` live.

An execution of a create or update checks [trust](trust.md) before anything
else, [builds](builds.md) what is missing, writes its [bundle](bundles.md) and
applies it, then probes. `get`, `wait`, `list` and `logs` read the Store.

## The reconciler

The reconciler is a pass of `serve`'s background loop (every
`limits.expiry_interval`) and of `sandcastle reconcile` (one pass on demand,
same config): it resumes receipts, restarts a seq waiting for approval on
content now trusted, queues expiry and starts a new execution for a staging
whose desired seq is not reached and whose lease holder is dead (the
`Executor` tells, also for an execution an earlier `serve` launched). A start
is counted when it is launched; when the third start of one seq dies, the seq
ends `failed`. Each start's `execution_started` event names who launched it
(`serve`, `sandcastle reconcile`, the request that admitted its seq);
`sandcastle reconcile` prints one line per thing its pass did, or that there
was nothing to do. The [sweeper and the removals](removal.md), then the
[reclamation](reclaim.md), are steps of every pass.

## The gate

The `ci` script of `t3.json` (`./scripts/ci.sh`) runs fmt, clippy with
warnings denied and the tests, within the budget of time; the GitHub workflow
runs the same.
