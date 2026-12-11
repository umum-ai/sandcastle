# The end-to-end tests

What only the assembled product shows: its scenarios run against a stand that
is up, with the real tools (Docker, buildx, OpenTofu, Google Cloud). The gate
builds and lints them and never runs them; they run on the owner's request
alone (decisions 22 and 23). What an acceptance test holds, none of them tests
again.

```sh
EPIC_ID=… SANDCASTLE_GCP_TEST_PROJECT=fixmate-r0 mise run e2e                          # all of them
EPIC_ID=… SANDCASTLE_GCP_TEST_PROJECT=fixmate-r0 mise run e2e -- local_failures_told   # the ones named
mise run e2e -- --list                                                                 # the names; runs nothing
```

`EPIC_ID` is the key the stand was started with ([the
stand](../demo/README.md), [the Google Cloud stand](../demo/gcp.md)). The task is
`scripts/stack-e2e.sh`, the `stack-e2e` of `t3.json`. It starts no stand and
stops none. The tests run one at a time, in the table's order. Each prints its
steps and its end, and a failure says what was expected and what came. The last
lines of a run name every test that did not pass, the contract points among
them, each with one line of cause, or say that all passed. The exit is 0 when
all passed, 1 when one failed or the stand is not up, 2 for a name that is no
test, and 75 when nothing was run for lack of what no code here gives: a tool of
the host, `gcloud`'s login, or the project's budget, which is measured as before
a start of the stand.

| Test | What it shows |
|---|---|
| `local_mcp_two_services` | an agent creates a staging of two services over MCP; both URLs answer with the chosen refs; its destroy leaves no container, network, volume or state, and its history still reads |
| `local_comment_cli_rest` | a comment creates a staging, one reply is edited in place up to `ready` by the passes; the CLI reads it and waits on it; REST destroys it, and it is gone for all three |
| `local_failures_told` | three stagings at once fail at `build`, `migrate` and `apply`, each with the real tool's error in its excerpt and behind its link |
| `local_stack_change_approved` | a changed stack runs nothing until an approver's comment; MCP offers no approval |
| `local_roots_interrupted_apply` | a pull request of two roots whose first apply is interrupted midway: told in the reply, planned again after `unlock-root` with no push, both applied, merged |
| `gcp_mcp_two_services` | the first one on Google Cloud: Cloud Build, the migration's job, and nothing left after the destroy and the passes |
| `gcp_killed_apply_recovers` | an execution cancelled while its apply holds the state's lock: the next one releases the lock and ends `ready`, with no person's action. A staging that ends before the cancel fails the test at once, saying how it ended |
| `gcp_roots_to_merge` | the pull request of two roots approved, applied and merged on Google Cloud; then, the example put back, another from the same branch approved and planned, so merged onto the base put back, and closed with no root held |
| `gcp_release_installs` | the published release `v0.1.0` installed by [the install guide](how-to/install-gcp.md) under a prefix of its own with [a link password](auth.md#the-link-password): it answers its version, a link to full output answers 401 without the password and lets it past under any user name; removed by [the operations guide](how-to/operations.md#remove-an-instance) |
| `contract_execution_cancelled`, `contract_stale_etag`, `contract_stale_job_delete`, `contract_job_tag` | points of [the contract tests](gcp-tests.md#the-contract-tests), which need no stand |

## What a test leaves

Each works on a staging of its own name (`e2e-…`), or on the roots' example,
and removes what it made and puts back what it changed, also when it fails. A
run killed midway leaves that to the next one of the same test, which begins by
doing so. So a test runs again on the same stand, with two exceptions a stand
keeps by its nature:

- An approval of infrastructure code holds as long as the stand.
  `local_stack_change_approved` therefore pushes the ref `module-change` with a
  comment of its own in the changed file, and puts the file back.
- A merged pull request stays merged. The two tests of roots push a text of
  their own to the branch `network-app-change`, whose pull request they merge;
  one that failed closes it, as `gcp_roots_to_merge` does its second one, which
  it only plans. If one was open before the test, it opens another from the
  branch put back, under a number of its own: the stand's printed
  `…ROOTS_BOTH_…` lines name the old one until its next start.

The two tests of roots put back (`restore.rs`) the files of `main` and of that
branch, each as a commit on top, and both roots' states, to the byte, or to none
where there was none. They keep what they found in `e2e-roots.json` beside the
stand's `stack.env` or `gcp.env` until it is back. Before that they interrupt and unlock
what a pull request from `network-app-change` holds since they kept it.

Anyone else's work on the roots they leave alone. While any pull request holds a
root, or the local stand's slow apply is armed, a test of roots fails at its
start, naming it, and changes nothing: let that apply end in its merge, or unlock
the root (`…ROOTS_UNLOCK_…`), and run the test again. A hold another pull request
takes during the test fails the putting back the same way, and the next run does
it. The Google Cloud stand does not tell whether its slow apply is armed: the
first apply after it takes it, the test's too.

`gcp_release_installs` lists the project before and after
(`crates/sandcastle/examples/e2e/inventory.sh`). A listing Google answers 429 or
5xx is asked again for four minutes; one that failed fails the test, and is
never read as nothing left. The test keeps tofu's state in
`~/.local/state/sandcastle/e2e/<project>` until the instance is removed; its
prefixes begin with `sc-e2e-`. While that directory is there, so may the instance
be: run the test again, or `tofu destroy` in the `bootstrap/gcp` it holds. The
App it installs is made up (a key made for the run, at `github.invalid`).

## Writing one

The tests are the example `e2e` of the crate `sandcastle`
(`crates/sandcastle/examples/e2e`): no test target, and the xtask refuses a
workspace where it would be one, and runs no test there
(`xtask/src/contract.rs`). A new test is a name in
`TESTS` of its `main.rs`, a module, and a row above.

- It goes through the doors, the logins and the scripts the stand's start
  prints (`stand.rs`), and takes the state behind them only to show that nothing
  is left, or to put it back.
- It waits for an event under a limit (`shell.rs`, `until`), never for a fixed
  time, and never for a timer of the product: a pass is run by the stand's
  script. One wait has no shorter way: a cancelled execution counts dead
  [90 s after its last renewal](gcp-recovery.md#recovery), so
  `gcp_killed_apply_recovers` runs passes until one finds it so.
- Its failure says first what came, with the status and the error of a staging
  (`staging.rs`, `ended`), and a contract point's first what does not hold
  (`Verdict::of`): the one line of cause at the end of a run is cut at 400
  characters.
- It needs no image of its own: the product builds the demo's services.
