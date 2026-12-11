# Local test stand

The stand runs Sandcastle with Docker and a fake GitHub server. Use it for
a focused smoke check of the assembled product. The
[testing guide](../engineering/testing.md) covers automated scenarios.

**The [T3 tasks](../t3.json) start and stop a paid [Google Cloud stand](gcp.md)
alongside the local one.** For Docker alone, use the shell commands below.

## Start a local instance

From the repository root, use a fresh Bash shell with Docker running and the
[pinned tools](../mise.toml) available. Replace `demo` in both commands with
a unique `EPIC_ID` matching `[a-z0-9][a-z0-9-]{0,39}`. The key identifies
the stand across checkouts. Reusing it can restore or replace an existing
instance.

```bash
unset SANDCASTLE_GCP_TEST_PROJECT SANDCASTLE_URL SANDCASTLE_TOKEN SANDCASTLE_TOKEN_DIR
settings=$(EPIC_ID=demo env SANDCASTLE_STAGINGS=3 ./scripts/stack-up.sh) && eval "$settings"
```

Only load output from a trusted checkout. Keep it private. It includes
tokens and paths to scripts that act as the demo accounts. If startup
fails, stop here and [clean up](#stop-and-recover). On success, the script
has checked GitHub, health and the MCP challenge. A fresh start approves
the initial config unless you set `SANDCASTLE_UNAPPROVED=1`. In that case
the agent gets no token until the approver approves the config.

## Check a change

QA uses only the printed user interfaces, logins and helpers. Check the
part that could fail live. Keep the default timers and cover timeouts,
expiry and retries with a controlled clock. Report any missing access to
the owner. The owner must explicitly request any end-to-end or paid
contract test. See [decisions 21–25](../engineering/decisions.md).

- Run `"$SANDCASTLE_LOGIN"` to log the agent into the stand's isolated CLI,
  then `"$SANDCASTLE_CLI" list`. Use `SANDCASTLE_REST_URL` or
  `SANDCASTLE_MCP_URL` with `SANDCASTLE_TOKEN` for API calls. Open
  `SANDCASTLE_ISSUE_PAGE` or `SANDCASTLE_PR_PAGE` for
  [commands by comment](../docs/reference/commands.md).
- To [request a staging](../docs/tutorials/first-staging.md#request-the-deployment),
  use `"$SANDCASTLE_CLI"` in place of `sandcastle`. The first request
  needs approval for the local stack and the `web` module together. Run
  `"$SANDCASTLE_APPROVER_LOGIN"` for the separate approver CLI. Review
  both components, set `id` to the current `approval.id` and run
  `"$SANDCASTLE_APPROVER_CLI" approve "$id"`. Check the same sequence again.
- Use `"$SANDCASTLE_RECONCILE"` for an immediate pass. To investigate
  cleanup, `SANDCASTLE_REGISTRY_GET` takes a full artifact reference.
  `SANDCASTLE_REGISTRY_BLOB` takes a digest and checks physical storage.
  Exit 1 means absent, 3 means unreadable. A missing manifest alone
  cannot establish that the registry reclaimed the bytes.

## Choose a fixture

The fake GitHub server loads [repos](repos/) at startup. Each `<owner>/<repo>/<ref>`
directory provides a tree. A `.base` file names the ref to overlay. Test
changes on a fresh stand so the binary and the trees agree.

| What to exercise | Fixture |
| --- | --- |
| Staging failures | `hello=broken-build`, `hello=broken-apply`, `hello=broken-migrate` or `web=broken` for a failed probe. |
| Interruption | `hello=slow-migrate` or `hello=slow-probe`. A new `hello=slow-build-<suffix>` changes the greeting before the slow step so both the build index and the Docker layer cache miss. Use a fresh suffix matching `[a-z0-9][a-z0-9-]*`. |
| Trust | `"$SANDCASTLE_STACK_CHANGE" module-change` changes a local module. `outside-change` only changes a file outside the closure. Use `remote-pinned` and `remote-pin-change` for pins, `web=module-change` for a service module. Restore the stack with `"$SANDCASTLE_STACK_CHANGE" main`. |
| Assets and secrets | `site=second` changes the asset bundle. The site's `proof.html` shows a digest prefix and `shared.html` shows the shared output. The web page shows the private package contents. |
| Ref resolution | `demo/hello` PRs 3, 4, 5, 6 and 11 cover open, closed, fork, merged and deleted head respectively. Issue 7 has two eligible linked PRs in `demo/web`. Issue 8 has none. |
| Config changes | `"$SANDCASTLE_CONFIG_CHANGE" no-agent` removes the agent after reconciliation and config approval. Switch back to `main`, reconcile and approve the restored config. |
| GitHub outage | `"$SANDCASTLE_GITHUB_STOP"` leaves stagings running. Destroy can use the recorded bundle. Restore GitHub with `"$SANDCASTLE_GITHUB_START"`. |

[stack-up.sh](../scripts/stack-up.sh) documents the remaining controls.
For offline validation use [complete checkouts](../docs/how-to/stack.md#5-check-the-edited-config-and-stack-together).
A directory with only an overlay lacks the files inherited from its base.

## Long-lived roots

After config approval, startup opens two PRs in the [generated repository](../scripts/stack-lib/roots.sh)
`demo/platform`. The PR at `SANDCASTLE_ROOTS_NETWORK_PAGE` changes `network`.
The one at `SANDCASTLE_ROOTS_BOTH_PAGE` also changes `app`, which depends on it.
Use the current PR reply for approval and plan set IDs. A push invalidates
the old approval. The printed apply command may still have a placeholder.

For an interruption check, arm `SANDCASTLE_ROOTS_SLOW_APPLY` before
applying a set with changes. Use `SANDCASTLE_ROOTS_INTERRUPT` once the
apply is running, then reconcile. An interrupted apply keeps the root
held. Follow [root recovery](../docs/how-to/roots.md#recover-a-failed-or-interrupted-apply).
The `SANDCASTLE_ROOTS_DRIFT_NETWORK` and `SANDCASTLE_ROOTS_DRIFT_APP`
helpers change state outside Sandcastle and invalidate earlier plans.
Use `SANDCASTLE_ROOTS_DRIFT_PLAN` to check drift immediately.

## Stop and recover

- Repeating the start with the same key can restore a failed `serve` or
  fake GitHub while the other still runs. The saved token can expire.
  Repeat the CLI login or use `"$SANDCASTLE_EXCHANGE" "$SANDCASTLE_GITHUB_TOKEN"`
  for a new API token. Local GitHub loses in-memory pushes on restart.
  Default branch selections persist.
- If both processes are gone, startup can rebuild the stand and discard
  its state. Keep any needed diagnostics private before restarting.
- **Teardown deletes all stagings, local state and labelled Docker resources
  for this key.** Stop the stand after use, including after a partial start.
  Never leave a stand running between milestones.

```bash
EPIC_ID=demo env -u SANDCASTLE_GCP_TEST_PROJECT ./scripts/stack-down.sh
```

Look for `stack-down: demo removed` with your key. If cleanup fails, keep the
state directory, restore access to the original Docker daemon and rerun
[stack-down.sh](../scripts/stack-down.sh) with the same key.
