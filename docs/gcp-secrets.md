# Google Cloud: the adopter's secrets

How the `gcp` adapter ([gcp](gcp.md)) reaches the secrets a staging's IaC run
holds in its environment: the config's `env_secrets` (PRD §12), a map of an
environment variable to the name of a secret. They are no instance secret
(those are [the secrets](gcp.md#the-secrets) `serve` mounts).

## Secret Manager as `Secrets`

The `Secrets` trait (`sandcastle-core`'s `providers/secrets.rs`) is
implemented by `SecretManager` (`secrets.rs`). The secrets are those of
Secret Manager in the instance's project, and the settings'
`cloud.gcp.env_secrets` lists the ids that `bootstrap/gcp` granted:

- `reach(name)` is judged without a value: the name is in that list, then
  `versions.get` of `latest` answers the state `ENABLED` (404: the secret does
  not exist or has no version; 403: denied). Google not answering is a
  problem too, never a reach taken for granted.
- `read(name)` is `versions/latest:access` with the process's own token.
- `shell(name)` is none: no import command holds a secret (below).

`serve` and the reconcile job run as the service identity, which holds only
`roles/secretmanager.viewer` on each listed secret (metadata: `versions.get`),
so no pass and no approval reads a value ([trust](trust.md#config-approval)).
The converge job runs as the deployer, which holds
`roles/secretmanager.secretAccessor` on each: every execution reads each
secret of its bundle's mapping again ([bundles](bundles.md#the-env-secrets)) and
gives the value to the IaC process alone. `sandcastle import` reads them with
the operator's own credential, which needs `secretAccessor` on those secrets
([recovery](gcp-recovery.md#remnants)).

## In `bootstrap/gcp`

The variable `env_secrets` (list of secret ids, default `[]`; each 1-255 of
letters, digits, `_` and `-`) names the adopter's secrets in `var.project`
that a staging's `env_secrets` may name. The module makes no secret nor
version of them. It grants the deployer `secretAccessor` on each alone
(beside its grant on the settings secret) and the service identity `viewer` on
each alone; no other identity gets anything on them. The plan fails (a
`precondition` of the deployer's grant, `deployer_env_secrets`) for a name that
is one of the instance's own secrets, `<prefix>-<file>` of every key of
`local.secret_files`, the settings and the App key among them. The settings
list them as `cloud.gcp.env_secrets`, an output too.
