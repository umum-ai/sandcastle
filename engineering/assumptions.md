# Open questions and verification gaps

These questions do not change the [owner's decisions](decisions.md).

## Access and recovery

- Should the deployer retain access to a root execution's GitHub read
  token? Should roots receive credentials for other providers in addition
  to their [Google identity](gcp.md#access-boundaries)?
- Should applying the bootstrap alone propagate a changed or removed
  link password? Use the [operator procedure](../docs/concepts/security.md#protect-links-to-full-output)
  until then.

## Interfaces and upgrades

- Should the [result](../docs/reference/results.md) include a top-level
  `digest`? Its inputs and algorithm are undefined. The existing values
  identify commits and individual artifacts.
- Should a different allowed account get the original answer for an
  identical command and request ID? [Command::same](../crates/sandcastle-core/src/receipts.rs)
  omits the actor. The retry returns that answer without another admission.
- Should a direct push to the base branch set a failing status as a
  [manual merge](roots.md#drift) can? Should REST and CLI explain a merge
  conflict? They report `waiting_for_plan`. Only the PR reply explains it.
- Should REST, CLI, config keys and bootstrap variables remain compatible
  across releases? [Upgrade checks](release.md#upgrade-checks) cover
  the preceding release's records and teardown.
- Should a live test install `v0.1.1` on Google Cloud and upgrade an
  instance from `v0.1.0`? This requires an explicit owner request.

## Known gaps

- Verify on a stand whether the tool and provider save state before
  Cloud Run ends the task after the [staging interruption](gcp-recovery.md#staging-task-timeout).
  A signal alone cannot establish this.
- Investigate the intermittent `wait_staging` hang if it recurs.
- The cause of occasional Scheduler 401 responses is unknown. Scheduler
  retries lack live verification. See the [API evidence](contracts.md#api-assumptions-and-evidence)
  for the two false Artifact Registry hypotheses and the
  [stand estimate](../demo/gcp.md#operator-setup) for billing limitations.
- The checksum command on macOS still needs verification. The browser
  may block downloads of the unsigned binary.
