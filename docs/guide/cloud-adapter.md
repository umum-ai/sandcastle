# Writing a cloud adapter

Sandcastle runs on Google Cloud and on one machine's Docker. This page is for
a Rust developer who brings it to another cloud. An adapter is three things: a
crate that implements the provider traits, the wiring of it in the binary, and
a bootstrap module that installs an instance. What each trait has to mean is
[PRD §8](../PRD.md#8-cloud-adapter); how the parts fit together is
[architecture](../architecture.md#which-depends-on-which).

The core, `crates/sandcastle-core`, knows no cloud. It depends on traits and on
a clock, and an adapter crate depends on the core alone.

## The traits

All are in `crates/sandcastle-core/src`. Their documentation comments are the
contract: read the trait before you implement it.

| Trait | File | What it does | Google Cloud's |
|---|---|---|---|
| `Store` | `store.rs` | durable records, every write conditional on the generation read | Cloud Storage, `storage.rs` |
| `Executor` | `providers.rs` | starts an execution of `converge`, of a root's run or a drift plan; tells whether one lives and what became of a launch | Cloud Run jobs, `executor.rs` |
| `Builder` | `providers.rs` | builds one image or asset bundle, found again by its attempt's tag | Cloud Build, `build.rs` |
| `Images` | `providers.rs` | lists, untags and deletes the instance's images | Artifact Registry, `images.rs` |
| `Registry` | `providers/registry.rs` | pushes, finds, pulls and deletes asset bundles by digest | Artifact Registry, `assets.rs` |
| `StateBackend` | `providers.rs` | takes and releases the lock record of a staging's state | a bucket, `state.rs` |
| `Jobs` | `providers/jobs.rs` | runs a migration job the stack declared, to its end | Cloud Run jobs, `jobs.rs` |
| `Remnants` | `providers.rs` | finds what the stack left outside its state, by labels | Cloud Run, `remnants.rs` |
| `Secrets` | `providers/secrets.rs` | says whether a named secret is in reach, and reads it | Secret Manager, `secrets.rs` |
| `SharedStates` | `providers/read_state.rs` | judges and reads the long-lived states of `read_state` | Cloud Storage, `read_state.rs` |

`Secrets` and `SharedStates` have a ready "reaches none" form (`NoSecrets`,
`NoSharedStates`), so they can come last. These are needed only where the cloud
asks for them:

- `Remover` and `Passes` (`providers.rs`): where the service has no background
  loop or may not delete images itself, they launch the removal and the
  reconciler's pass as executions ([passes](../gcp-passes.md));
- `LeftLocks` (`providers/iac.rs`): releases the lock a dead run left in the
  backend of a long-lived root.

The rest is there already. GitHub is `crates/sandcastle-github`; the HTTP probes
and the download of IaC binaries are in `crates/sandcastle-local`. Running
`tofu` or `terraform` is `crates/sandcastle-iac`: implement its `IacRunner` for
your state backend beside `gcs.rs`, on the same `Tofu`.

## What is easy to get wrong

- **Generations are opaque.** `Store::put` with generation 0 creates only while
  the key is absent, and a key deleted and written again must get a generation
  it never had. A store without compare-and-swap cannot carry Sandcastle.
- **A launch may lose its answer.** `Executor::start` writes a durable mark
  under the launch key before anything may run, and `launched` finds the
  execution by that key later. Never answer "nothing was started" when you do
  not know.
- **The platform's "it ended" may be wrong.** Where a container can outlive the
  report of its end, executions renew their lease (`renews` of `Converge`), as
  on Google Cloud ([recovery](../gcp-recovery.md#recovery)).
- **Delete only what you read.** A lock goes by its generation, a container by
  its id, an image by its tag, never forced: another process may have replaced
  it meanwhile.
- **Absent is not unknown.** A registry or a job service that does not answer
  is an error, never `false` or "gone".
- **A passing fault is told apart.** A fault that may be over the next time (a
  request that ended without a whole answer, or the status 408, 429 or any
  5xx) puts a `providers::Passing` in the error: `answer::whole` does so. The
  core asks the three reads of `Registry` and the `Fetch` of an IaC binary
  again for that error alone; every other read a run makes is wrapped by the
  adapter in `again::read` or `again::download`, which repeat it for up to
  three minutes in a run and nowhere else. Never wrap a request that changes something
  ([builds](../builds.md#the-reads-of-a-run)).
- **No secret in an error.** Name the secret, never its value.
- **All time is the injected `Clock`'s.** No `tokio::time::sleep`, no
  `SystemTime::now` in an adapter.

## Wiring it in

1. Add the settings: a struct like `GcpCloud` in
   `crates/sandcastle-core/src/config/settings.rs`, its key under `cloud`, and
   its rows in the [configuration reference](configuration.md). The gate fails
   for a key the reference does not name.
2. Start it: `crates/sandcastle/src/serve.rs` picks the adapter by
   `cloud.adapter`, and `crates/sandcastle/src/gcp.rs` is the pattern: `start`
   puts the traits into `Ops` for `serve` and `reconcile`, `gcp/converge.rs` into
   `Converge` for an execution, `gcp/root_run.rs` for the long-lived roots.
   `main.rs` sends those commands to the adapter by the settings.
3. Give every record of your own in the Store a kind in
   `crates/sandcastle-core/src/kinds.rs` ([upgrades](../upgrades.md)).
4. Write the bootstrap module, `bootstrap/<cloud>`: the identities, buckets,
   registry, secrets, `serve`, the jobs and the schedule of a pass every five
   minutes. Keep the split of identities of
   [PRD §11.3](../PRD.md#113-identities-gcp-adapter): the one that runs approved
   stacks can write neither trust nor the config. `bootstrap/gcp` and
   [its document](../gcp.md#the-bootstrap-module) show each grant and why.

## The contract suites

An adapter is held by four, from the cheapest to the dearest.

1. **The Store's contract.** `sandcastle_core::store::contract(&store)` is one
   function every Store passes, the in-memory one of the tests included. Call it
   from a test of your crate; `crates/sandcastle-gcp/tests/it/storage.rs` runs it
   on a double of Cloud Storage that hands out generations out of order and
   lists in pages.

   ```sh
   mise run test:acceptance -- keeps_the_contract
   ```

2. **Each trait on a double of the provider's API.** The other traits have no
   shared suite: each adapter tests its own in `tests/it`, on an in-process
   double of the API (`crates/sandcastle-gcp/src/double`, feature `double`). A
   double does what the provider documents and nothing more, a lost answer, a
   refused write and a second page included.

3. **The product on your adapter.** The scenarios of
   `crates/sandcastle/tests/it`, `gcp_*.rs`, run the real `serve`, `reconcile`
   and `converge` on those doubles with a clock the test moves: create to
   destroy, a crash at each step, removal, secrets, the long-lived roots. Their
   world is `gcp_world/`; give your adapter one and the same scenarios. Its
   recorded data of the current version joins them, so that the next release
   can read it ([upgrades](../upgrades.md#the-recorded-data)).

   ```sh
   mise run test:acceptance -- gcp_recovery
   ```

4. **What you assume of the provider, asked of the provider.** The doubles are
   only as right as your reading of the documentation. Each assumption becomes a
   point with a verdict in an example of the crate
   (`crates/sandcastle-gcp/examples/contract`), run by hand against a real
   project, never by the gate. It costs money and removes what it made.

   ```sh
   SANDCASTLE_GCP_TEST_PROJECT=<project> mise run contract
   ```

   How it is run and what Google answered:
   [the contract tests](../gcp-tests.md#the-contract-tests).

Tests run with a filter while you work; the whole gate is `./scripts/ci.sh`. No
test of the gate starts a container, a tool or the network, or waits for real
time ([rules](../system/rules.md)).
