# Rules

These rules apply to every change. The [owner's decisions](../agents/decisions.md)
explain the constraints.

## Tests

- A behaviour is held first by an acceptance test. It runs in the test's own
  process: the real ways in (the MCP handler, REST, webhooks, the CLI's
  commands) and the real core, on an in-memory `Store`, with a clock the test
  moves and a double for everything outside the product (`Executor`,
  `Builder`, `Registry`, `StateBackend`, the IaC runner, GitHub, the targets
  of probes).
- No test in `ci` starts a process of the product, a container, `buildx`,
  `tofu` or `terraform`, or waits for real time.
  Every TTL, interval, retry and timeout of the product reads the injected
  clock.
- A double does what the documentation of the real tool says, and nothing it
  does not. When an upstream change alters a contract, update the adapter
  and its double together.
- No test's result depends on what an earlier run, a cache or another commit
  left in `target/` (complete, partial or stale).
- What only the assembled product shows is an end-to-end test that runs on
  the stand (`stack-up`), never in `ci`. It is written and run only on the
  owner's request (decision 22): the ones asked, or all of them. An agent
  may ask for one and starts none. It is no work of a milestone's epic: a
  loop of its own writes it once the epic passed, and `stack-e2e` of
  `t3.json` runs the tests it is given by name against the stand that is up
  (decision 23).
- The Google Cloud [contract tests](../gcp-tests.md#the-contract-tests)
  incur charges. Write or run them only at the owner's explicit request,
  outside CI, using `SANDCASTLE_GCP_TEST_PROJECT` for a run (decision 22).
- A criterion of a milestone is an acceptance criterion: it names the
  acceptance scenario that holds it (decision 22).
- QA reports what a milestone built, on the stand, and accepts no criterion;
  it is no regression run. What earlier milestones built is held by `ci`, and
  is not walked again.
- QA is a fast live smoke test (decision 21): it tries on the stand only what
  could break live, and never waits in real time for the product's timers
  (a TTL, the tick, scaling to zero, retries, token lifetimes); acceptance
  tests hold those on the clock. Nothing on the stand is tuned for a timer
  to fire during QA, and no walk by hand is kept as a script.
- QA goes through the doors a user goes through, those the stand's start
  printed (MCP, REST, the CLI, commands by comment, a staging's pages), with
  the stand's own logins. Behind the product it holds no access: what it is
  to do there, it does by a script the stand's start names (decision 24).
- GitHub's `ci` runs the same gate, on a budget of time of its own, and is no
  second one: a run red there where `./scripts/ci.sh` is green is an anomaly
  to repair.
- A test of recovery stops an execution at a named fault-injection point and
  starts the next one itself. The points exist only in test builds; the
  binary `stack-up` builds has none.

## Time is a budget

- One test takes at most `TEST_BUDGET_SECONDS` (default 20) and a whole run,
  of `ci` or of a test task, its compilation included, at most
  `CI_BUDGET_SECONDS`. The defaults, 20 and 300, are the local machine's. On
  GitHub, whose runner is weaker, a whole run gets 15 minutes, set by its
  workflow (`.github/workflows/ci.yml`), and one test the same 20 seconds
  (decision 28). Locally, set them in `[env]` of `mise.toml` only to depart
  from the defaults. A test or a run that reaches its budget is
  killed and fails, locally and on GitHub: the test tasks run through the
  gate's entry and runner, each test its own process (decision 19).
- What does not fit runs in the gate, `./scripts/ci.sh`, which the review
  loop runs between agent sessions. A whole suite runs only there:
  `test:unit` and `test:acceptance` without a filter are refused, and no
  agent waits for it (decision 27).

## Toolchain

- Rust edition 2024, `rust-version = "1.92"`; tools pinned in `mise.toml`.
  Local builds target the host alone. Docker and those tools are all a
  machine needs.
- `ci` (`./scripts/ci.sh`) is clean: every member takes the workspace's
  lints, no file is over its length, clippy with `-D warnings`, the handbook
  checks (`mise run docs:check`), the tests,
  the commit hooks over every file. One run goes through all of them and
  names at its end those that refuse the tree. What writes into the tree
  runs after the tests, which judge the tree the run was given: the hooks,
  then, on a finding of clippy, the fixes clippy makes by itself, both for
  the review loop to commit. What the run could not judge it names too:
  tests that do not build, what its budget left no time for, and every test
  of a workspace where the contract tests or the end-to-end tests would be
  among them, since there none is run. Its own result is the gate, not raw
  `cargo test` or `cargo clippy`. Its evidence is the script run on the
  committed state after the last change, with its exit status and its log
  beside the commit it ran on; in the review loop that is the loop's own CI
  step, which no session runs again or asks for in `checks`. A run of raw
  Cargo, or of the script on a tree with uncommitted changes, is no evidence.
- Formatting is the commit hooks' (`.pre-commit-config.yaml`): `rustfmt`
  and the file fixers add their fixes to the commit being made. Commit with
  `git add` and `git commit`, never `git commit -a` or with paths, which
  keep the fixes out. You run no linter: what clippy finds and cannot fix
  by itself comes back as a list in the gate's result (decision 27).
- A warning of a linter is fixed in the code, never silenced: an `allow`
  stays only where no code could satisfy the lint, with its reason
  (decision 14).
- A file holds at most 500 lines, split by what it holds, one responsibility
  per file, never cut at a line count (decision 14). Code written by hand has
  no exception and no allow list; only a file whose length is not its
  author's to choose (an OpenAPI specification) or a document a reader needs
  whole may qualify. The only current exception is the generated workspace
  `Cargo.lock`. The gate checks documentation and skills too.
- While you work, the tests run as `mise run test:unit -- <filter>` and
  `mise run test:acceptance -- <filter>`, the filter a substring of a test's
  name: they build what the gate builds, under its budgets.
  Any other selection (`cargo test -p`, other features, another profile) is
  a second copy of the build in `target/` that nothing removes.
- A crate's integration tests are one binary, `tests/it/main.rs`, with a
  module per file: a new test file is a module there, never a file of its
  own in `tests/`, which would link every dependency once more.

## Release compatibility

- Only a tagged release establishes a baseline. Keep no migration or
  compatibility code for intermediate builds.
- Keep each release's [recorded data](../upgrades.md#the-recorded-data)
  immutable. Until release the recording follows the code. The next release
  must read those records and destroy a live staging after its TTL using
  the recorded bundle. Upgrade one release at a time.
