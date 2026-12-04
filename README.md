# sandcastle

Throwaway staging environments for projects that live in several GitHub
repositories. An agent calling the `create_staging` MCP tool, a CLI call, or a
comment like `sandcastle create api=#76` on an issue or pull request builds the chosen branches of each repository, applies your OpenTofu
stack, runs migrations and health probes, and answers in one status comment
edited in place (or straight back to the agent, failures included).
`sandcastle destroy`, a TTL or closing the issue washes it away.

Sandcastle is a Rust service and GitHub App you run yourself: this repository publishes the
image, and each project installs its own instance in its own cloud account (Google Cloud first; the cloud is an adapter). Nothing runs on GitHub Actions minutes.

Status: builds and bundles (roadmap milestone 5). The product requirements are in
[docs/PRD.md](docs/PRD.md), the order of work in [docs/roadmap.md](docs/roadmap.md).

## Local instance

Tools are pinned in `mise.toml`; Docker must be running.

```sh
EPIC_ID=mine ./scripts/stack-up.sh    # builds if needed, starts in the background
```

It prints `SANDCASTLE_REST_URL`, `SANDCASTLE_MCP_URL` (streamable HTTP MCP),
`SANDCASTLE_TOKEN` (the bearer token `/mcp` requires), `SANDCASTLE_GITHUB_URL`
(the fake GitHub serving `fixtures/github`), `SANDCASTLE_DATA_DIR` and
`SANDCASTLE_INSTANCE`. MCP tools: `create_staging` (`name`,
`overrides: ["hello=<branch or SHA>", "world=<branch or SHA>"]`, `request_id`), `get_staging`,
`wait_staging` (`name`, `seq`, `timeout` in seconds), `destroy_staging`,
`list_stagings`. `get_staging` and `wait_staging` also answer `starts`: the
executions started for the current seq.
`EPIC_ID=mine ./scripts/stack-down.sh` removes the instance, its stagings and
its data directory. Without `EPIC_ID` the key is `local`; an `EPIC_ID` outside
`[a-z0-9][a-z0-9-]*` (40 characters at most) is stripped to those characters
and gets `_` and a hash of the whole ID appended, so distinct IDs never share a
key.

A stand started before milestone 5 keeps its old one-service configuration
(`stack-up` never rewrites `config.yaml`): recreate it with `stack-down.sh`
then `stack-up.sh` (same `EPIC_ID`).

### The fixtures

Two services, each in its own fixture repository and deployed by its own
OpenTofu module, `deploy/` in that repository (config `module: deploy`): sandcastle
takes the module at the service's pinned SHA and lays it out at
`svc/<service>` beside the stack, which uses it as `../svc/<service>`. Each
container answers `GET /health` (the URL in the result's `urls`) with the
commit SHA the staging pinned for its service.

- `hello` (`sandcastle-fixtures/hello`), default `main` (it starts 3 s late,
  so a create is still converging a second after). Branches with trees of
  their own: `feature`, `blue`; `broken-build` fails to build; `empty` is
  `main` plus an empty commit: the same tree under another SHA.
- `world` (`sandcastle-fixtures/world`), default `main`. Branches with trees
  of their own: `feature`, `red`, `green`, `yellow`.
- The stack (`sandcastle-fixtures/infra`, path `stack`), default `main`.
  `undestroyable` holds a stack no staging can be destroyed (or created)
  from: it needs a variable sandcastle never passes. `one-service` holds the
  stack of milestone 4 (`hello` alone, no modules).

### Builds and bundles on the stand

Below, `DATA` is the printed `SANDCASTLE_DATA_DIR`.

- **Built or reused.** `get_staging` and `wait_staging` show in the result's
  `builds`, per service, what this seq used: `{digest, status, log}`, where
  `digest` is the image (the Docker image id `sha256:…`), `status` is `built`
  (this seq built it; a later start of the same seq still says so) or
  `reused` (taken from the build index), and `log` is the path of its build
  log when built (else `null`). The top-level `digest` stays `null`.
- **The build index**: `$DATA/store/builds/<key>`, one per build key (a hash
  of the context's git tree, the Dockerfile, target, build arguments, output
  kind and `buildx version`; no commit, no service name). It holds
  `{"claim": {execution, attempt, name, seq}}` while a build runs, then
  `{"hit": {image, log, attempt, name, seq}}`; a failed build leaves
  `{"failed": {attempt, log}}`, which the next create claims and builds again.
  Build images are tagged `sandcastle-build:<instance>.<attempt>`.
- **Build logs**: `$DATA/logs/build-<key>-<attempt>.log`, one per build
  attempt, holding the `buildx` output: `ls "$DATA"/logs/build-<key>-*` lists
  the builds of one key.
- **Waiting on a claim.** An execution that needs a key another live
  execution claimed waits for it and says so once in its converge log:
  `grep 'waiting for build' "$DATA"/logs/converge-<name>-*.log` shows
  `converge <name>: waiting for build <key>, claimed by execution <id>
  (attempt <attempt>)`. A claim whose execution is dead is taken over and
  built again.
- **Bundles**: `$DATA/store/bundles/<name>/<digest>`: the keys under a
  staging's name are its bundles. A bundle is a gzipped tar (`tar -tzf`):
  `bundle.json` (the tfvars and the IaC binary and version), `stack/` (the
  stack's files as applied) and `svc/<service>/` (the modules). The journal
  `$DATA/store/journal/<name>` names them in `bundles: {last_good, pending}`.
  Destroy removes them by renaming the directory to
  `$DATA/store/bundles/<name>.deleting` and removing that; one left by a cut
  destroy is removed when the destroy resumes.
  Destroy runs the pending bundle, else the last good one, unpacked into a
  fresh directory, with the IaC version it names; it reads no branch and no
  working directory.
- **The rest of a staging**: OpenTofu state in `$DATA/state/<name>/`, its
  working directory (checkouts, the stack it was applied from) in
  `$DATA/work/<name>/`, receipts in `$DATA/store/receipts/<request-id>`,
  converge logs in `$DATA/logs/converge-<name>-<seq>-<execution>.log`. After
  `destroyed` there is no labelled container, no state, no working directory
  and no bundle of the staging; its journal, its receipts and the build index
  stay.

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
  under the data directory (recreated from `fixtures/github` when it
  starts). With `G="git --git-dir=$DATA/github/sandcastle-fixtures/infra/.git"`
  and `OLD="$($G rev-parse main)"` noted first,
  `$G update-ref refs/heads/main "$($G rev-parse undestroyable)"` moves the
  stack's `main` to the undestroyable stack, and
  `$G update-ref refs/heads/main "$OLD"` moves it back. `git branch -f`
  refuses the checked-out `main`; `update-ref refs/heads/<branch> <sha>`
  works for any branch.
  `$G branch <new> main` adds a branch, `$G branch -D <name>` removes one
  (the same with `hello` or `world` in the path).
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
  its process not yet spawned), `claim-build` (a build key claimed in the
  build index, its build not yet submitted: a converge killed there leaves a
  claim of a dead execution, which the next start needing the key takes
  over), `build` (while `buildx` builds), `apply`
  (while `tofu apply` runs), `probe` (before the probes). A release build
  ignores all of this: `./scripts/check-release-kill-points.sh` builds one and
  shows it contains no kill-point code.

License: [Apache-2.0](LICENSE).
