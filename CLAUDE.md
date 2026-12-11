# sandcastle: for agents

Sandcastle builds throwaway staging environments from chosen refs of several
GitHub repositories. This file is the map of its documents: read what the task
needs, not everything.

## The documents

Each document has its row here, and no other file lists them all: a new
document gets its row in the change that brings it. The README alone leads
an adopter to the documents written for adopters.

| Document | Read it when |
|---|---|
| `docs/system/rules.md` | always: the rules binding every change |
| `docs/system/overview.md` | always: what Sandcastle is, the repositories, the glossary of its terms |
| `docs/PRD.md` | a requirement is in question |
| `docs/agents/decisions.md` | a behaviour, a setting or an interface changes: the owner's decisions, not revisited; or the owner said something: what of it is a decision, and what becomes of the rest |
| `docs/roadmap.md` | planning: the owner's directions to the program, the milestones done and ahead, what still holds |
| `docs/architecture.md` | a change crosses parts, or you need to know where something lives |
| `docs/trust.md` | a change touches the stack's or a module's code, trust or approvals |
| `docs/builds.md` | a change touches builds or assets |
| `docs/bundles.md` | a change touches applies, destroy or replay |
| `docs/upgrades.md` | a change touches a record of the Store or the form of one, `mise run record`, or the version is raised |
| `docs/removal.md` | a change touches what a reconciler pass removes |
| `docs/reclaim.md` | a change touches the registry or its storage |
| `docs/auth.md` | a change touches authentication or the links to full output |
| `docs/rest.md` | a change touches REST or an error code |
| `docs/cli.md` | a change touches the CLI |
| `docs/github.md` | a change touches commands by comment, their composition or binding |
| `docs/roots.md` | a change touches long-lived roots: the config's `roots`, a pull request's selection, its record and approval id, its reply |
| `docs/root-locks.md` | a change touches a root's lock: the holds an apply's admission takes, a PR waiting for a hold, the approval a hold's end carries, a closed PR's holds |
| `docs/root-runs.md` | a change touches the write token, a PR's merge commit, its root runs, plan sets and dependent sets, or the advance of its base |
| `docs/root-applies.md` | a change touches an approver's apply of a plan set, the live revision a pass reads, the apply run, an interrupted apply |
| `docs/root-drift.md` | a change touches the status of a PR merged by hand, the drift issue, the daily drift plan or its output's read |
| `docs/root-tests.md` | you add or change an acceptance test of long-lived roots: which helper builds which world, which double to script for which fault, where the scenarios are |
| `docs/staging-tests.md` | you add or change an acceptance test of a staging's run, on either adapter: which helper builds which world, which double to script for which fault, what moves the clock, where the scenarios are |
| `docs/app.md` | a change touches the GitHub App: its creation, its credentials, webhook deliveries or replies |
| `docs/release.md` | you rehearse or make a release, raise the version after one, or a change touches the release workflow, the image's recipe or the archive of the documents |
| `docs/gcp.md` | a change touches the Google Cloud adapter, its credentials, identities or settings, or `bootstrap/gcp` |
| `docs/gcp-passes.md` | a change touches who runs the reconciler on Google Cloud: `serve` without a loop, the tick, the passes launched at once by a request or a run's end, the passes of one execution |
| `docs/gcp-migrations.md` | a change touches the migrations on Google Cloud: the checks of a job before and after its start, the wait for its executions, its output, what those checks do not hold |
| `docs/gcp-tests.md` | a change touches how the Google Cloud adapter is tested: its doubles of Google's APIs, the contract suite against a real project |
| `docs/gcp-secrets.md` | a change touches the adopter's secrets on Google Cloud: Secret Manager as the `Secrets`, what reach reads and what no pass reads, the bootstrap's `env_secrets` and `build_secrets`, the builds' fetch steps and the builder's minted token, and the bootstrap's `read_state` grants |
| `docs/gcp-recovery.md` | a change touches how a pass recovers a dead execution on Google Cloud: when it counts dead, how a late container is fenced, the labelled services outside the state and their recovery |
| `docs/gcp-roots.md` | a change touches the long-lived roots on Google Cloud: their identity and its grants, who writes their records, the job and the runs, the launch marks, liveness and late containers, `root_states` |
| `docs/gcp-root-locks.md` | a change touches the backend lock a dead run of the roots left on Google Cloud: where the lock is, the user name of a start, its own record, when the lock goes, the wait |
| `docs/e2e.md` | you run the end-to-end tests of the assembled product, or add or change one |
| `docs/guide/install.md` | a change touches what a person does to install an instance, or the order of those steps |
| `docs/guide/configuration.md` | a change adds, drops or alters a key of the config or of the instance settings, a default of one, or an environment variable |
| `docs/guide/stack.md` | a change touches the stack contract or the Google Cloud example stack, as an adopter writes one |
| `docs/guide/commands.md` | a change touches a command of the CLI or by comment, an exit code or the result block, as a user sees them |
| `docs/guide/operations.md` | a change touches what an operator does or meets: upgrades, restarts, `needs_attention`, a failed apply, costs, removing an instance, the limits |
| `docs/guide/security.md` | a change touches who may do what, an identity, a secret or an accepted risk |
| `docs/guide/cloud-adapter.md` | a change touches a port of PRD §8 or the suites an adapter passes |
| `skills/use-sandcastle/SKILL.md` | a change touches what an agent does on Sandcastle: requests, results, failures, cleanup (served over MCP) |
| `skills/adopt-sandcastle/SKILL.md` | a change touches connecting a project: the stack, the config, what only a human does (served over MCP) |
| `demo/README.md` | a change touches the stand or the demo, or you walk the product on it |
| `demo/stacks.md` | you walk the stack, a module, the asset service, a slow build or GitHub down on the stand |
| `demo/config.md` | you walk the config or the IaC binary on the stand |
| `demo/validate.md` | you walk `validate`, the registry, removal or the sweeper on the stand |
| `demo/rest-cli.md` | you walk REST or the CLI on the stand |
| `demo/locks.md` | you walk a foreign lock, containers outside the state or the link password on the stand |
| `demo/comments.md` | you walk commands by comment on the stand |
| `demo/pulls.md` | you walk `#<PR>` refs or commands by comment on pull requests on the stand |
| `demo/roots.md` | you walk long-lived roots on the stand: the example's two PRs, a lock between them, an interrupted apply and its unlock, a merge by hand, drift |
| `demo/basis.md` | you walk a basis given over the CLI, REST or MCP on the stand |
| `demo/app.md` | you walk the GitHub App on the stand: installation tokens, redelivery, the newest command, replies by `reconcile`, compare links, a PR without its branch, the MCP skills, an App created on the fake GitHub |
| `demo/gcp.md` | you walk the Google Cloud stand: `gcp-up`, `gcp-down`, what they print, the converge identity's attempts, the fake GitHub's credential, a staging from create to destroy |
| `demo/gcp-roots.md` | you use long-lived roots on the Google Cloud stand: their bucket and repository, the lines the start prints, which access each script holds, the slow apply, the interrupt, drift, what the teardown removes |

A big reference is read by section: `grep -n '^##' <file>`, then that section.
