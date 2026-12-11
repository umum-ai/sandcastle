# Upgrades

Each release must read the previous release's Store and destroy its live
stagings when their TTL expires. Keep journal changes additive so a running
execution can finish on its own image during an upgrade. A later execution
must be able to resume from that journal and run the recorded bundle.
The `recorded::a_staging_of_a_release_outlives_the_upgrade_` tests exercise
expiry on both adapters using the versioned data in the repository.

## The kinds of records

Each Store record belongs to a kind listed in `KINDS`
(`crates/sandcastle-core/src/kinds.rs`): the form of its keys, whether only the
Google Cloud adapter writes it, and how the code reads it: with the type the
code itself uses, or as bytes (logs, saved plans, lock files). The Google Cloud
adapter's own (`launches/`, `processes/`, `roots/launches/`) are read by
`sandcastle_gcp::records`.

A new record gets its kind there: the in-memory Store of the tests and the
Store's bucket of the Google double take no key of a kind the list lacks.

## The recorded data

`recorded/<version>/<adapter>/` holds what one scenario writes on the adapter,
as the adapter stores it, at least one record of every kind it writes:

- `local/`: the data directory's `store/` (each file whole, its generation on
  the first line, and the tombstones) and `state/`, the IaC states; `registry/`,
  the layer of each asset bundle.
- `gcp/`: the objects of the Store's bucket (`store/`) and of the state bucket
  (`state/`), `generations.json`, the generation of each, and `registry/`, the
  manifests and blobs of the asset bundles.

The scenario (`crates/sandcastle/tests/it/recorded/`) leaves the staging `kept`
live; what its destroy reads is in the recording: its journal, its bundle, its
state and its asset bundle. No secret is there: refresh tokens are kept as
hashes, and a test looks for the doubles' tokens. The hooks that
fix files leave `recorded/` as it is; those that look for secrets read it, and
`.gitleaks.toml` allows one finding there: a run's launch key, an id.

## Making it

`mise run record` makes the recording of the version in `Cargo.toml` again, in
that version's directory alone. The recording follows the code until the
version is released. Raising the version right after the release freezes it: the
command then writes another directory, and no test writes one. The new
version's recording does not exist yet: make it in the change that raises the
version.

## What the gate holds

Tests of `recorded::`:

- The code writes what the recording of its own version holds: the same kinds
  and, of each, the same fields with the same types of values. Ids, times,
  tokens and digests differ at each run and are not compared; a map's key with
  a character other than a letter or `_` reads `*`. A field absent from every
  record of the scenario (an `Option` left out of the JSON) is not seen: a
  change that adds one makes the scenario write it.
- The code reads every record of its own version's recording and of the previous
  release's, the highest version below its own. It reads none older: an instance
  is upgraded one release at a time.
- A staging of each outlives the upgrade: an instance that starts on the recorded
  files, shipping another `tofu`, destroys it past its TTL with the binary its
  bundle names, downloaded.

When the comparison fails, it names the kind, the field and the command. If the
change of the record is meant, run `mise run record` and commit the directory
with it. If the previous release's recording is no longer read, the code must
read it: a released recording is never made again.
