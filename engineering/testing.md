# Test a change

Start with the [test rules](system/rules/testing.md). Use the smallest fixture
that exercises the real entry point and the code you changed. For example,
run the staging lock recovery case from the repository root with
`mise run test:acceptance -- a_dead_execution_s_lock_is_released`.

## Choose a fixture

| What you need to observe | Start here |
| --- | --- |
| A staging from admission through cleanup | [`Harness::new()`](../crates/sandcastle-server/tests/it/common/mod.rs) runs the router and core with an in-memory Store. Use `with_buildx` to inspect the local adapter's commands. |
| App tokens, requests or webhook deliveries | [`OnFake::serve_with`](../crates/sandcastle-server/tests/it/common/app.rs) connects the real client to fake GitHub over loopback. Intercept HTTP with `Extra::gateway`. |
| A pull request through plan, apply and merge | [`RootsWorld`](../crates/sandcastle-server/tests/it/common/roots_world.rs) lets you run one pass at a time. Use [`Flow`](../crates/sandcastle-server/tests/it/roots/flow_world.rs) to prove the background loop makes progress without a manual pass or scheduled tick. |
| Google Cloud jobs, locks or retries | [`gcp_world::Stand`](../crates/sandcastle/tests/it/gcp_world/mod.rs) runs the adapter against HTTP doubles in the test process. Use [`Due::new`](../crates/sandcastle/tests/it/gcp_world/roots_kinds.rs) to repeat a fault across plan, apply and drift. |

For a staging, use [`ready` and `destroyed`](../crates/sandcastle-server/tests/it/common/runs.rs)
for setup and teardown. Split `create` from `run` to inspect admission.
For REST, CLI and comment results, `assert_services_live` checks that both
URLs serve the pinned commits. After destroy, `assert_staging_removed`
checks the state file and labelled resources.

For [roots](roots.md), choose [`NET_DNS` for independent roots or `NET_APP`
for a dependency](../crates/sandcastle-server/tests/it/roots/planning.rs).
[`applying::planned`](../crates/sandcastle-server/tests/it/roots/applying.rs)
reads the plan-set ID from the PR reply. Use `FakePlans::change` to make
that plan stale, or `hold` to pause the tool while another command arrives.
When passes overlap, both can create merge commits. Follow
[`Roots::merged`](../crates/sandcastle/tests/it/gcp_world/roots_flow.rs)
and check that Sandcastle planned and applied each root once on the
**recorded** commit and moved the base once.

## Reproduce a failure

- **Crash during apply.** Call `h.crash_at("mid-apply", name, seq)`, then
  `sandcastle_server::reconcile(&h.ops)` and `h.run(name, seq)`. Check the
  [replayed inputs and lock generation](../crates/sandcastle-server/tests/it/recovery.rs).
  For a race, [hold a named point](../crates/sandcastle-core/src/faults.rs)
  and release it after the competing operation.
- **Lost write response.** A failed write and a committed write whose reply
  never arrived look identical to the caller. The `at_every_call` helpers for
  [stagings](../crates/sandcastle-server/tests/it/store_faults.rs) and
  [roots](../crates/sandcastle-server/tests/it/roots/store_faults.rs) exercise
  both outcomes on fresh fixtures. See the
  [Google Cloud doubles](contracts.md#choose-a-double) for HTTP failures.
- **Retry or timeout.** [`h.driven(h.run(name, seq))`](../crates/sandcastle-server/tests/it/common/processes.rs)
  advances the clock one second at a time. When driving it yourself, wait
  for [`until_sleeping(n)`](../crates/sandcastle-core/src/clock.rs) before
  advancing. This blocks while a timed request is in flight. For a
  [deliberately silent request](../crates/sandcastle/tests/it/gcp_roots_lock_reads.rs),
  wait for the double to confirm receipt, await `until_limited()`, then
  advance by `again::SILENCE`.

## End-to-end tests

Only write or run the tests the owner explicitly requests.
[`mise run e2e -- --list`](../scripts/stack-e2e.sh) builds and lists the
available tests without running them. **Running `mise run e2e` without
names runs every listed test**, including paid [contract checks](contracts.md)
that need no stand.

For a named scenario, set `EPIC_ID` to the running [local](../demo/README.md)
or [Google Cloud](../demo/gcp.md) stand's ID. Set
`SANDCASTLE_GCP_TEST_PROJECT` for Google Cloud or contract tests. For example,
`mise run e2e -- local_failures_told` runs one local test. The runner leaves
the stand running. Exit 1 means a failure or missing setup, 2 can indicate
an unknown name, and 75 means a prerequisite blocked the run. Report the
blocker to the owner.

Keep new scenarios in the [`e2e` example](../crates/sandcastle/examples/e2e/main.rs).
Register the name in `TESTS` and dispatch it in `run`.
[CI builds and lints the example](../xtask/src/contract.rs) without executing it.
Use the stand's printed interfaces, accounts and scripts. Access underlying
state only to verify cleanup or restore it. Wait for an event with a
deadline (`shell::until`). Put the observed failure first because the final
summary truncates each cause at 400 characters.

## Recover an interrupted test

- Leave [`e2e-roots.json`](../crates/sandcastle/examples/e2e/restore.rs)
  beside `stack.env` or `gcp.env`. The next authorized roots test restores
  branch contents and state before starting. Let anyone else's hold clear
  first. Reserve `network-app-change` for the test while the file exists.
  Check that nobody has armed a slow apply. The local test detects it,
  but on Google Cloud the test itself could trigger it.
  Merges persist, so a replacement PR can have a different number from the
  one printed at startup.
- If [`gcp_release_installs`](../crates/sandcastle/examples/e2e/release.rs)
  leaves `${XDG_STATE_HOME:-$HOME/.local/state}/sandcastle/e2e/<project>`,
  assume the test instance may still incur charges. Preserve its private
  state. The next authorized run attempts cleanup first. For manual cleanup,
  verify the project and `sc-e2e-` prefix before running `tofu destroy` in
  the **test archive's** `bootstrap/gcp`. A failed inventory leaves cleanup
  unverified.
