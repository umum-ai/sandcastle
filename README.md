# sandcastle

Throwaway staging environments for projects that live in several GitHub
repositories. An agent calling the `create_staging` MCP tool, a CLI call, or a
comment like `sandcastle create api=#76` on an issue or pull request builds the chosen branches of each repository, applies your OpenTofu
stack, runs migrations and health probes, and answers in one status comment
edited in place (or straight back to the agent, failures included).
`sandcastle destroy`, a TTL or closing the issue washes it away.

Sandcastle is a Rust service and GitHub App you run yourself: this repository publishes the
image, and each project installs its own instance in its own cloud account (Google Cloud first; the cloud is an adapter). Nothing runs on GitHub Actions minutes.

Status: recovery without lock release (roadmap milestone 4). The product requirements are in
[docs/PRD.md](docs/PRD.md), the order of work in [docs/roadmap.md](docs/roadmap.md).

## Local instance

Tools are pinned in `mise.toml`; Docker must be running.

```sh
EPIC_ID=mine ./scripts/stack-up.sh    # builds if needed, starts in the background
```

It prints `SANDCASTLE_REST_URL`, `SANDCASTLE_MCP_URL` (streamable HTTP MCP),
`SANDCASTLE_TOKEN` (the bearer token `/mcp` requires), `SANDCASTLE_GITHUB_URL`
(the fake GitHub serving `fixtures/github`), `SANDCASTLE_DATA_DIR` and
`SANDCASTLE_INSTANCE`. The configured service `hello` has the branches `main`,
`feature` and `broken-build`. MCP tools: `create_staging` (`name`,
`overrides: ["hello=<branch or SHA>"]`, `request_id`), `get_staging`,
`wait_staging` (`name`, `seq`, `timeout` in seconds), `destroy_staging`,
`list_stagings`. `get_staging` and `wait_staging` also answer `starts`: the
executions started for the current seq.
`EPIC_ID=mine ./scripts/stack-down.sh` removes the instance, its stagings and
its data directory. Without `EPIC_ID` the key is `local`; an `EPIC_ID` outside
`[a-z0-9][a-z0-9-]*` (40 characters at most) is stripped to those characters
and gets `_` and a hash of the whole ID appended, so distinct IDs never share a
key.

### Recovery on the stand

Nothing has to act after a crash: a reconciler pass resumes commands stuck
between their receipt and the journal, and starts an execution for every
staging whose converge died, from the refs pinned at admission (never
resolved again). A seq whose third start died ends `failed` ("crashed
repeatedly"); a new command on it counts from 1 again. Below, `DATA` is the
printed `SANDCASTLE_DATA_DIR`.

- **The tick.** `serve` runs a pass at its start and then every
  `SANDCASTLE_RECONCILE_EVERY` seconds (`stack-up` default: 3; `serve`'s own
  default: 300). `SANDCASTLE_RECONCILE_EVERY=3600 EPIC_ID=mine
  ./scripts/stack-up.sh` starts a long-tick stand. A new value applies only
  when `serve` starts again: a `serve` already running keeps its tick.
- **One pass on demand.** `EPIC_ID=mine ./scripts/reconcile.sh` runs
  `sandcastle reconcile` against the stand's data, with the `tofu` and
  `buildx` paths a converge needs, so what it starts reaches `ready`. It
  prints `started <name> seq <seq> start <n>` for each execution it started
  (and `resumed receipt …` lines), or `started nothing`.
- **A killed `serve`** (`kill -KILL "$(cat "$DATA/serve.pid")"`) comes back by
  running `stack-up` again with the same `EPIC_ID`: it starts `serve` on the
  same data, and the pass at its start resumes what was stuck. Running
  executions are separate processes and go on.
- **A converge's process group.** Each converge leads its own process group
  (its pid is the group's id); its `tofu` and `buildx` run inside it.
  `pgrep -f "converge --data-dir $DATA .*--name demo"` finds the one of
  staging `demo`; `kill -KILL -- -<pid>` kills the whole group.
- **Moving a fixture branch.** The fake GitHub serves the git repositories
  under the data directory. With
  `G="git --git-dir=$DATA/github/sandcastle-fixtures/hello/.git"`,
  `$G branch -f main "$($G rev-parse broken-build)"` moves `main` to the
  commit of `broken-build`; `$G branch <new> main` adds a branch,
  `$G branch -D <name>` removes one.
- **Kill points** (debug builds only, as the binary `stack-up` builds).
  `mkdir -p "$DATA/faults" && echo 'kill 1' > "$DATA/faults/<point>"` makes
  the next process reaching `<point>` die (`kill N`: the next N); a converge
  dies with its whole process group, `serve` and `sandcastle reconcile` die
  alone. `echo 'hold 1' > "$DATA/faults/<point>"` makes it wait there
  instead, until `rm "$DATA/faults/<point>.held"` releases it (or its group
  is killed). Each hit appends `<point> <pid> [<child pid>]` to
  `$DATA/faults/hits`. Points: `after-receipt` (a create or destroy right
  after its receipt is written), `receipt-journal` (admission decided, the
  journal not yet written), `journal-receipt` (the journal written, the
  receipt not yet settled), `reserve-spawn` (a start reserved in the journal,
  its process not yet spawned), `build` (while `buildx` builds), `apply`
  (while `tofu apply` runs), `probe` (before the probes). A release build
  ignores all of this: `./scripts/check-release-kill-points.sh` builds one and
  shows it contains no kill-point code.

License: [Apache-2.0](LICENSE).
