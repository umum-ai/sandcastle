# Rules for all work in this repository

The product is specified in [../PRD.md](../PRD.md); the order of work in
[../roadmap.md](../roadmap.md). Build only the milestone in progress: what a
later milestone owns is not started, and a field of a shared format that belongs
to a later milestone is present and `null`.

## Checks

- `ci` (in `t3.json`) passes before work is handed over: `cargo fmt --all
  --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo test --workspace`.
- `cargo test` includes the acceptance tests on the local adapter (PRD §13,
  §16); they use the real Docker daemon, `buildx` and `tofu` of the machine.
  They are not skipped or ignored to make `ci` pass.
- Fault injection: named kill points exist only in test and debug builds
  (`cfg(debug_assertions)`); a release build (`cargo build --release`) contains
  none. A test that kills an execution does it at a named kill point or by a
  signal to the execution's whole process group (so no `tofu` or `buildx`
  descendant lives on); a test of a `serve` restart may kill `serve` alone. It
  then waits on the state it expects (polling with a deadline), never on a
  fixed sleep.
- Commits follow Conventional Commits (`type(scope): description`).

## Tools on this machine (verified)

- Rust, OpenTofu and `buildx` are pinned in `mise.toml`. The mise shims resolve
  only with the working directory inside the repository. A script, test or
  child process that runs `tofu` or `buildx` from elsewhere (a data directory,
  a temp directory, a process spawned by `serve` or `converge`) runs them
  through `mise x --` from the repository or by the absolute path `mise which`
  gives; it never relies on the shim from an outside directory.
- `buildx` is the standalone binary; `docker buildx` (the CLI plugin) does not
  work here. Docker itself is on the machine; published container ports are
  reachable from the host, but not always at `127.0.0.1`: when the daemon
  runs in a VM (OrbStack here, Docker Desktop) they answer at
  `host.docker.internal`. `sandcastle published-host` finds the host by
  publishing a probe container; `stack-up` hands it to the stack as
  `TF_VAR_host`.
- `docker pull registry:2` (Docker Hub) works on this machine (verified
  2026-12-04); the stand's local OCI registry uses that image, pinned by
  digest. A path on this machine is not guaranteed to be visible to the
  Docker daemon for a bind mount (it may run in a VM): what a container must
  serve from a local path is copied into it, not bind-mounted.
- OpenTofu providers come from the network: point every `tofu init` at one
  shared plugin cache (`TF_PLUGIN_CACHE_DIR`) so a staging does not download
  them again.

## Isolation

- The machine runs containers and services that are not ours (ports 2222, 4096,
  5173, 7337, 8000, 8372, 8765 and others). Ports are chosen free at start, never
  hard-coded; cleanup removes only what carries our label or lives in our data
  directory, never by image or name pattern alone.
- Everything a local stack creates (ports, data directory, processes,
  containers) is keyed by `EPIC_ID` when it is set, so two stacks run side by
  side; every test keys what it creates by an id of its own, so tests run in
  parallel and with a stack up.
- The Docker daemon is shared by every stack and test, and staging names repeat
  across them (two stacks may each have a `demo`). So every resource a stack
  creates carries, besides `sandcastle=<name>`, the key of the instance that
  owns it (the stack's `EPIC_ID` or the test's id), in its label and in its
  name; teardown verification and cleanup select by both, never by the staging
  name alone.
- A container of the stand itself (the local registry) carries the instance's
  key label but never `sandcastle=<name>`: it belongs to no staging, so no
  staging's teardown or inventory sees it. `stack-down` removes it with its
  volumes.
- A test leaves nothing running behind it, also when it fails.

## Never

- A commit SHA as a build argument: it reaches a service at runtime through the
  stack's `refs` input (PRD §9.3).
- Secrets, tokens, data directories, `target/` or nested `.git` directories in
  git.
