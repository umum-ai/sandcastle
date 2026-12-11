# Rules for every change

The [owner's decisions](../decisions.md) are binding. Report conflicts with
code or documentation. Only the owner can change a decision.

- Cover behavior first with an in-process acceptance test. Follow the
  [test rules](rules/testing.md) when designing tests, planning QA or
  working with stands. Never write or run a live end-to-end or paid
  contract test without an explicit owner request.
- Use the tools pinned in [mise.toml](../../mise.toml) and build for the
  local host. Keep every Cargo member on the [workspace lints](../../Cargo.toml).
  Fix warnings. Use `allow` or `expect` only when the code cannot satisfy
  the lint, with a `reason` explaining why.
- Keep each tracked file within 500 lines, including documents and skills.
  Split by responsibility. Handwritten code has no exemptions. Only the
  generated workspace lockfile currently qualifies for an exception
  under [decision 14](../decisions.md#14-file-size-and-lints).
- Only a tagged release establishes a compatibility baseline. Keep no
  migrations or compatibility code for intermediate builds. Preserve released recordings
  byte for byte. The next release must read them and destroy a live staging
  from its bundle at expiry. Follow the [upgrade checks](../release.md#upgrade-checks)
  for Store and version changes.

## Check and commit

From the repository root, use `mise run test:unit -- <filter>` or
`mise run test:acceptance -- <filter>` with a test name substring.
Use `mise run docs:check` for the handbook. Let the commit hooks format
and stage fixes. Use `git add` followed by `git commit` without paths or
`-a` so those fixes reach the commit.

Leave full suites and Clippy to [the gate](../../scripts/ci.sh). The
review loop runs it between sessions. Do not run it again, request it in
`checks` or wait for a whole suite. Only the gate log with the final
clean commit and exit status counts as CI evidence. See
[budgets and failures](rules/testing.md#gate-results).
