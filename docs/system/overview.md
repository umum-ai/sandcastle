# Overview

Sandcastle builds throwaway staging environments from chosen refs of several
GitHub repositories: it resolves each ref to a commit SHA, builds the images,
applies the adopter's OpenTofu stack, probes the URLs the stack declares and
reports the result block over MCP (later REST, CLI and GitHub comments). What
the product must be is `docs/PRD.md`; what is built and what comes next is
`docs/roadmap.md`.

- One repository, one Cargo workspace, one binary `sandcastle` (`serve`,
  `converge`, later the CLI). The crates are those of PRD §7.1; a crate is
  added when a milestone first needs it.
- The core (`sandcastle-core`) depends only on the provider traits of PRD §8
  and on an injected clock; an adapter (`sandcastle-local` now, `sandcastle-gcp`
  later) implements them.
- `serve` admits commands and records them in the Store; one `converge`
  execution per staging does the work (build, apply, probe) and records the
  terminal status.
- The local instance is started by `scripts/stack-up.sh` and stopped by
  `scripts/stack-down.sh` (the `stack-up` / `stack-down` scripts of `t3.json`):
  `serve` on the local adapter, a fake GitHub serving a demo project, all of it
  keyed by `EPIC_ID`.
- The `ci` script of `t3.json` runs fmt, clippy with warnings denied and the
  tests, within the budget of time; the GitHub workflow runs the same.
