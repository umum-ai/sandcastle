# Roadmap

See the [owner's decisions](agents/decisions.md)
before changing behavior. The following questions remain open. The current
implementation does not settle them.

## Interfaces and upgrades

- Should the result have a [top-level digest](rest.md#staging-results)?
  The API reports individual commit SHAs and artifact digests.
- Should another allowed account get the original answer when it repeats
  [the same request id and command](rest.md#requests-and-idempotency)?
  Today it does, without admitting a second command.
- Should REST, CLI, config keys and bootstrap variables stay compatible
  across releases? The [upgrade checks](upgrades.md#what-the-gate-holds)
  cover the preceding release's records and teardown.
- Should an end-to-end test install `v0.1.1` on Google Cloud and upgrade
  an instance from `v0.1.0`? This requires an explicit owner request.

## Operations and roots

- Should applying the bootstrap alone propagate a change or removal of
  the link password? Follow the [operator steps](concepts/security.md#protect-links-to-full-output)
  for now.
- May the deployer continue to read the GitHub read token of a roots
  execution? See [current access](gcp-roots.md#what-the-deployer-and-the-service-can).
- Should a direct push to the base branch set a failing status too?
  [Drift reporting](root-drift.md#a-pr-merged-by-hand) covers manual merges.
- Should a Google Cloud root get credentials for other providers? It
  currently has only its Google identity.
- Should REST and CLI report why a PR cannot merge onto its base? They
  return `waiting_for_plan`. Only the PR reply explains the conflict.

## Verification gaps

- Investigate an intermittent `wait_staging` hang if it recurs.
- The [IaC runner](bundles.md#the-state-lock) lacks the ten-minute
  shutdown margin. The [event log](rest.md#staging-results) can exceed
  its size budget if retained events alone are too large.
- Scheduler retries have no live verification. The [contract test
  results](gcp-tests.md#the-contract-tests) cover the other API assumptions.
- The checksum command on macOS still needs verification. Browser
  downloads of the unsigned binary may be blocked.

## Owner's directions

Directions expire with the program they govern. See the [test rules](system/rules.md#tests)
and the owner's project and budget limits (decisions 4, 18, 22 and 23).
The 2026-12-11 estimate for `fixmate-r0` was $4.48 of $10 and may
undercount because the billing export was unreadable. The owner's
`fixmate-r0-tfstate` bucket is off limits. Never leave a stand running
between milestones.
