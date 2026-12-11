# Tests and live verification

When: adding or running tests, changing CI, defining milestone criteria or preparing a stand.

## Acceptance tests

Name the acceptance scenario for each milestone criterion. Exercise the
real entry point and core in the test process. Use an in-memory Store,
an injected clock and doubles for external systems. Keep each double
faithful to its documented upstream contract. Change the adapter and
double together when that contract changes.

- In CI tests, never start the product, containers, `buildx`, `tofu` or
  `terraform`. Never wait for real time. All product TTLs, intervals,
  retries and timeouts must use the injected clock. A cold `stack-up`
  belongs on the stand.
- Stop recovery tests at a named fault point and start the next execution
  explicitly. Enable fault injection only in test builds.
  Tests must work with empty, stale or partially built `target/` contents.
- Add integration tests as modules of the crate's single
  `tests/it/main.rs` binary. Use the [fixture guide](../../testing.md)
  and [Google Cloud doubles](../../contracts.md). Use the filtered
  [test tasks](../rules.md#check-and-commit) to reuse the gate's build.
  Separate Cargo selections, features or profiles leave duplicate builds.

## Gate results

The [runner](../../../xtask/src/gate.rs) enforces workspace lints, file
lengths, Clippy with warnings denied, handbook checks and tests. If a live
example would run as a test, the runner refuses the test suite. After
testing the original tree, it runs hooks on all files and attempts Clippy
fixes. Review and commit those changes. Resolve the remaining findings
together. Check the summary for skipped checks and build failures.

`TEST_BUDGET_SECONDS` defaults to 20 per test process.
`CI_BUDGET_SECONDS` covers the whole task including compilation, 300
locally and 900 on [GitHub](../../../.github/workflows/ci.yml). Set local
overrides only in `[env]` in [mise.toml](../../../mise.toml). Reaching
either limit kills the test or run and fails it. Investigate any difference
between GitHub and the local gate on the same commit.

## Live verification

[Decisions 21–25](../../decisions.md#21-smoke-tests) govern stand work.
QA reports what could break on a real deployment of the new work. It
does not accept criteria or repeat regression coverage. Use only the
interfaces, accounts and helper scripts printed at startup. Do not give
QA direct access to infrastructure. Never tune or wait for product
timers or keep a manual walkthrough as a script. Report a blocked check
to the owner without rebuilding.

Only the owner can request [end-to-end tests](../../testing.md#end-to-end-tests)
or paid [contract tests](../../contracts.md#the-contract-tests). An agent
may propose one by explaining what cheaper tests miss. Stay within the
requested cases. Use a separate loop after the milestone's epic for
deterministic end-to-end tests, then run the selected names through
`stack-e2e` on the QA stand. Contract tests use
`SANDCASTLE_GCP_TEST_PROJECT` outside CI. Check the
[project and spending restrictions](../../../demo/gcp.md) before any
Google Cloud work.
