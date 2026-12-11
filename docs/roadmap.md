# Roadmap

## Goal

Sandcastle ([PRD](PRD.md)): a self-hosted Rust service and GitHub App that
creates, updates and destroys throwaway stagings composed of chosen refs of
several repositories — builds the images, applies the adopter's OpenTofu stack,
migrates, probes, and reports over MCP, REST, CLI and GitHub comments. It
survives crashes mid-deploy, runs stagings in parallel, trusts only approved
infrastructure code, has a cloud-agnostic core (Google Cloud first, a local
adapter for development and tests) and also replaces Digger for long-lived
infrastructure roots. What is built and how: [architecture](architecture.md), and the
[map of the documents](../CLAUDE.md#the-documents).

## Owner's decisions

Recorded once, in [agents/decisions.md](agents/decisions.md), under stable
numbers: a line of this roadmap that a decision bounds names its number.

- [1: masking secrets is a nice-to-have, when cheap](agents/decisions.md#L31)
- [2: a destroyed staging's logs and history may be wiped or kept](agents/decisions.md#L33)
- [3: links to full output are capability URLs, an optional password](agents/decisions.md#L35)
- [4: the GCP project `fixmate-r0` for experiments and contract tests](agents/decisions.md#L37)
- [5: OAuth 2.1 tokens for MCP and REST are mandatory](agents/decisions.md#L39)
- [6: nothing is shared between stagings](agents/decisions.md#L41)
- [7: a destroyed staging takes everything of its build](agents/decisions.md#L44)
- [8: the BuildKit layer cache stays shared](agents/decisions.md#L47)
- [9: release tags `v*`](agents/decisions.md#L50)
- [11: no single-token revocation or scopes; `allow` checked on every call](agents/decisions.md#L51)
- [14: a file of at most 500 lines, every clippy warning on](agents/decisions.md#L55)
- [18: the Google Cloud stand approved, on a budget of $10](agents/decisions.md#L64)
- [19: every local run of tests bounded like the gate](agents/decisions.md#L70)
- [20: public images built free on GitHub Actions, pulled from ghcr; free before paid](agents/decisions.md#L76)
- [21: QA a fast live smoke test, waiting for no timer of the product](agents/decisions.md#L90)
- [22: criteria are acceptance criteria; end-to-end tests only on the owner's request](agents/decisions.md#L103)
- [23: an image only when a stand asks, asked for ahead; end-to-end tests are the root's, after the milestone, on its stand](agents/decisions.md#L117)
- [24: QA through the doors a user goes through, with the stand's own logins; a stand not checked asks the owner](agents/decisions.md#L132)
- [25: a cold `stack-up` has no test in `ci`; the stand is where it starts for real](agents/decisions.md#L145)
- [26: `v*` tags may be pushed in this program, the first release `v0.1.0`](agents/decisions.md#L151)
- [27: a whole test suite runs only in the gate; formatting is the hooks', lint the gate's](agents/decisions.md#L154)
- [28: the budgets of time are the local machine's; 15 minutes for a run on GitHub](agents/decisions.md#L163)

## Owner's directions

What the owner told this program to do: no decision and no rule of the
product. Each is in force until what ends it, and its line goes then.

- 2026-12-05: every note to the owner gives a forecast of how many milestones remain, rough («в следующих ответах дай прогноз сколько вех осталось до завершения»). Ends with the program.
- 2026-12-09: an epic's task is sized to about 12,000 changed lines per repository, so that one epic builds the milestone whole in a loop of a few rounds; an epic that builds a part while the stand shows the task not done goes straight to the owner as a plan that did not fit, not built again (the owner, on the workflow: «An epic's task is sized to about 12,000 changed lines per repository. Size a milestone so that one epic builds it whole, in a loop of a few rounds.»). Replaces 2026-12-07's 13,000. Ends with the program.
- 2026-12-08: once every milestone is done, a set of separate end-to-end smoke tests, one per scenario, not all in one, showing that everything works (PRD criterion 13 and the contract tests of the newer APIs among them); a dummy image they need is built by the same GitHub Actions, run by hand, documented, its name saying it is for tests («после того как все вехи будут проделаны, отдельные е2е тесты будут желаемы на разные сценарии. не надо липить все в 1. это сет из smoke e2e, подтверждающие, что все работает. если для e2e надо сбилдить dummy образы - делаешь это через все те же gh actions … вызов этого ручной), документируя, явно в имени образа указывая, что это для тестов образы. gh для этого ок»). Ends when that set is written and run.
- 2026-12-09: that set holds no env secret on the Google Cloud stand («держит ли набор e2e env secret на стенде Google Cloud - нет»). Ends with that set.
- 2026-12-09: no check against a real GitHub App («тест на реальной gh app - нет»). Ends with the program.

## Done

1. Skeleton: workspace, `scripts/ci.sh`, fake GitHub, `stack-up`, MCP create/get/wait — passed.
2. Destroy, two services, TTL expiry, `list_stagings` — passed.
3. Failures over MCP (steps, excerpts, links) — did not pass (live expiry unseen), closed by 4.
4. Update, supersession, parallel stagings, the staging limit — passed.
5. Receipts and request ids, resumed at startup — passed.
6. Execution recovery: leases, reconciler, three starts per seq, fault points — passed.
7. Builds by key, images pinned by ID, recovery of a lost build — passed in run 2.
8. Bundles stored and replayed; destroy and expiry offline — passed.
9. The sweeper of images, build entries and bundles — passed.
10. Asset bundles as OCI artifacts — passed in run 2.
11. Sweeping asset artifacts — passed.
12. Isolated stagings 1: artifacts per incarnation, removed after destroy — passed.
13. Isolated stagings 2: the registry's stored bytes reclaimed — passed.
14. Own tokens by token exchange, metadata, 401 challenge — passed.
15. Browser flow 1: pre-registered clients, consent, PKCE — passed (25/25).
16. Browser flow 2: Client ID Metadata Documents, refresh tokens — passed (22/22), #60.
17. REST over the staging operations, `Idempotency-Key`, link password — passed (28/28), #61.
18. The CLI over REST with `login` — passed (39/39), #62.
19. Trust and approvals — cancelled, nothing merged; re-planned as 20 and 21.
20. Trust of the stack's directory, approvals over REST and the CLI — passed (25/25), #64.
21. The stack's local module closure in its component — passed (11/11), #65.
22. Service modules as components — passed (13/13), #66.
23. Remote modules from listed repositories, pinned — passed (25/25), #67.
24. Offline `sandcastle validate` — passed (17/17), #69.
25. The config in the control repository, `approve-config` — passed.
26. The OpenTofu version the config names, downloaded and verified — passed (17/17), #71.
27. Terraform from HashiCorp's releases — passed (19/19), #72.
28. A foreign lock ends in `needs_attention`, `unlock` — passed (16/16), #73.
29. Labelled containers outside the IaC state, import or removal — passed (32/32), #74.
30. The double-crash gap of the three-start count — passed (12/12), #75.
31. `status` and `list` by comment on issues — passed (13/13), #76.
32. `create` and `destroy` by comment on issues, the issue as basis — passed (25/25), #77.
33. `#<PR>` refs (`svc=#N`) on every surface, fork PRs refused — passed (21/21), #79.
34. GitHub's CI green on a restored cache, a `#N` past `u64` refused, merged PR `#6` on the stand — passed (14/14), #81.
35. Commands by comment on pull requests, the PR as basis and the source of its composition — failed only on GitHub's CI (branch unpushed; green after the merge, `c158c59`) and a partial regression walk; linked PRs and a basis over MCP, REST and the CLI left out (now 43 and 44), #82.
36. Every clippy group on for core, local, github, iac and the xtask, `-D warnings`, warnings fixed in the code — passed, #84; the server and the CLI, the server's test `dead_code` allow and the gate's check of every member left out (now 37).
37. The server and the CLI under every clippy group, the gate refusing a member without the workspace lints, `cli.rs` and `authorize.rs` split — passed, #86.
38. `fake_github.rs` split by what it holds (about 6,400 moved lines), largest file 380 — passed, #87.
39. `ops.rs` split into 18 files under `ops/` (8,611 changed lines), largest 436, public paths kept — passed, #88.
40. Every `src/` file at most 500 lines (eleven split, 12,143 changed lines), the length gate on every member's `src/` — passed, #89.
41. The three largest test files split by subject (`common/mod.rs`, `stack_lib.rs`, `cli.rs`; 14,773 changed lines), largest 483 — passed, #90.
42. The other 22 test files split by subject (largest 499, 731 tests kept), the length gate on every member's `tests/` — passed, #91.
43. Decision 14 finished (the gate on every tracked file), a basis given over MCP, REST and the CLI with its comment, `basis` in `list` — passed in run 2 (34/34), #92.
44. Open PRs linked to the basis in the composition, `down` when the basis closes, `approve`, `approve-config` and `unlock` by comment, 43's repairs — passed (19/19), #93; diff links and the watermark left out (now 45).
45. The App as itself (installation tokens), redelivery by the reconciler, the watermark, `reconcile` publishing replies, compare links, a PR without its branch, `login`'s error page, the MCP skills — passed (14/14), #94.
46. Google Cloud: the instance itself (the GCS Store, `serve` and `reconcile` on `gcp` settings, `bootstrap/gcp`, the keyed stand) — passed (8/8), #95.
47. Google Cloud: a one-service staging from create to `ready` and destroy — passed, #96.
48. Google Cloud: images removed by the deployer, the 5-minute scheduled `reconcile`, `serve` from zero, smaller sizes, the spend measured by the stand — passed in QA run 2, #97.
49. Google Cloud: recovery with no manual action, refused tokens, `sandcastle import`, the contract tests run on `fixmate-r0` — failed (20 of 21), merged, closed by 50, #98.
50. Google Cloud: a cancel at any moment recovered, assets in Artifact Registry, migrations as Cloud Run jobs, the two-service example — passed on doubles, #106.
51. `env_secrets` on both adapters — passed on doubles (10/10), #109.
52. `build_secrets`, `read_state` as outputs-only copies, late builds leaving nothing; 50's and 51's pages seen live — passed in QA run 2, #110.
53. Long-lived roots 1: the config's `roots`, a PR's selection, its record, approval id and reply — passed (10/10), #111.
54. Long-lived roots 2, local: approval, the merge commit, saved plan sets, apply by comment, REST and the CLI — the loops passed, merged by the owner with the stand unfinished, #112.
55. Long-lived roots 3, local: the base advanced and the PR merged, `applied_unmerged`, the roots' status — passed in QA run 2, #114.
56. Long-lived roots 4, local: holds, `unlock-root`, an interrupted apply, hand merges and the drift issue, the daily drift plan — passed in QA run 3, #115.
57. Long-lived roots on Google Cloud: an identity and a job of their own, the flow without the tick, a dead run's `gcs` lock released — the loops passed (1,450 tests), merged with QA unfinished, #117. Its gaps closed by 58.
58. All the release needs but its tag (the pipeline and its rehearsal on GitHub, the recorded data of 0.1.0, `create-app`, the adopter's guides), a failed apply planned again by `unlock-root`, the Google Cloud roots seen live to the merge — passed in QA run 1 (18/18), #118.
59. The release `v0.1.0` published and checked, GitHub's `ci` on its own budget of 900 s, a link password on Google Cloud, the version raised to 0.1.1, the owner's end-to-end set written — the loops passed (1,529 tests); the stand could not start, so no end-to-end test has run, #119.
60. The gate's test of overlapping passes judged by its outcome, a stand's image kept when only tests change, a migration job changed around its start counted as no migration, linked files on the fake GitHub — the loops passed (1,546 tests); the end-to-end set ran twice on a stand and is not green (what is left: 61), #120.

## What still holds

The process:

- Only `root`. The gate is `./scripts/ci.sh` (1,546 tests, budget 300 s); GitHub's `ci` runs the same on a budget of 900 s and is no gate ([rules](system/rules.md)).
- Clippy's automatic fixes show only in the gate, as a new commit: a release is rehearsed after a green gate, never before it (59 paid a second cold run on GitHub and a second rehearsal).
- The gate stops at the length check before lint and tests: a file over 500 lines hides their findings for a round (60).
- Sessions ran out of context on 54 and 56–58: one item of the plan a round, split by subject. 57's `ci` stopped twice at lint before any test ran. A `stack-up` that fails (not exit 75) goes to a short loop of the root first: a gate test running the script as the stand does, then the fix.
- An end-to-end run's issue shows only the end of its output, and the loop that repairs the tests is given the same: in 60 both missed two red tests. The whole is on the host, `/tmp/stand-<epic>/stack-e2e.out`.
- A milestone's epic may stop short of its task (53, 54): a task lists the whole of what it asks, so that what is left out is named.
- A milestone that changes what every create goes through makes every test and stand walk that creates a staging meet it: plan that churn.
- `docs/system/overview.md` is in every prompt: keep it short. Stand fixtures differ by a file, not a copied tree.
- The agents' choices of 20–60 (the "Needs the owner" lists of their issues) are described in the system documents and stand until the owner corrects them; those up to 20 the owner accepted as agents' choices. The owner has said nothing of those of 53–60 yet.

The stands:

- `fixmate-r0` (decisions 4 and 18): nothing of the stand left after 60's second; spend $4.35 of the $10 after it (2026-12-10), an estimate that may undercount (the billing export is unreadable to the account). The $10 is read as the program's whole spend there. The bucket `fixmate-r0-tfstate` is the owner's, never touched. A stand is never left running between milestones. A stand of 57's image or older goes by `gcp-down` before a new one (the fake GitHub's stored format changed).
- A stand's image needs a GitHub credential that pushes `stand/**`, or the image published; without it the stand stops for the owner (decision 24), as 59's did. On this host git's login for GitHub is `GITHUB_TOKEN` in the environment of what starts the stand; with it the push is accepted (tried without pushing, 2026-12-10, after the owner's restart of the server). The host is `aarch64`, Cloud Run runs `amd64`.
- On a fresh stand the first staging waits for the approval of its stack and module code; QA approves with the approver's login the start prints. Published ports are reached as `host.docker.internal`.
- What a Google Cloud stand's containers printed stays in the project's Cloud Logging after the stand is gone: the passes' lines (`sc-<key>-reconcile`) name what an end-to-end test only saw time out.
- The local stand's fake GitHub keeps its PRs, pushes, tokens and delivery log in memory; the Google Cloud one in its bucket. It invents what GitHub does not document: the error types of a refused `updateRefs`, PRs sharing a head branch.
- The only HTTPS to a real service on the local stand is the IaC binary's download; GitHub's own API stays unexercised: no real App in this program ([the owner's direction](#owners-directions)).

The product's known limits (those an operator meets are in [Operations](guide/operations.md#limits) and the [Security model](guide/security.md#accepted-risks), told once there):

- One unreproduced `wait_staging` hang is watched. Pending browser authorizations are in memory.
- The config has no history, rollback, diff or revocation, and a pending one is announced nowhere but `GET /v1/config` and `sandcastle config`.
- A root keeps its state where its own code declares it.
- Removal leaves Store tombstones, sweep records of hand-moved tags and empty registry repositories; a reclamation stops the local registry for seconds. `launches/` records are never removed.
- `validate` checks nothing that needs the network. Import on the local adapter covers `docker_container` only.
- Unproven against Google: the Scheduler's retries, and whether a job's delete is refused for a stale `etag` as a service's is. Cloud Run's `jobs.run` ignores the `etag` (2026-12-10): no call of Google's keeps a job changed since it was read from running. The other points have their verdicts ([the points](gcp-tests.md#the-contract-tests)).
- `v0.1.0`'s recorded data, its assets and its image never change: a fault found after it is repaired in a next version. Its archived install guide has wrong checksum instructions, repaired in 0.1.1, which is not released; the links of 0.1.1's skill open only once it is.
- The commit tagged `v0.1.0` is in this branch's history: the branch goes into `main` by a merge commit, never a rebase or a squash.
- Not checked: 0.1.1's macOS build, the checksum command on macOS. A browser's download of the unsigned macOS binary may be blocked.

## Ahead

Forecast of 2026-12-11: two milestones.

61. The check that the registry holds an asset bundle asked again: one lost or put-off answer of the registry to it no longer ends a staging `failed` (what made `gcp_killed_apply_recovers` red on 60's second stand: 20 s of silence, and the create ended `failed` at `build`). With it the owner's end-to-end set ([the directions](#owners-directions), [the tests](e2e.md)), all twelve, green in one run on a stand. Its own loop repairs the tests first:
    - `local_comment_cli_rest` runs a pass between its reads of the reply;
    - `gcp_killed_apply_recovers` ends at once when its staging ends before the cancel, saying how (it waited 25 minutes and hid the cause);
    - `gcp_release_installs` asks its inventory again at a 429 (the quota is that of `gcloud`'s own project, shared by all who use it);
    - the wait for a plan in `roots.rs` ends at once when the reply says the pull request cannot be merged, and `gcp_roots_to_merge` shows that a pull request is planned again after its merge and the putting back (what was red on 60's first stand, on the test's second run);
    - `contract_stale_etag` checks what the adapter compares around a job's start: `uid` and `generation`;
    - the last lines of `stack-e2e` name every test that failed, the contract points' among them.
62. The release `v0.1.1` (decision 26), once 61's set is green: the install guide repaired since `v0.1.0`, the skill's links that open only with it, and what 60 and 61 repaired.

Open, asked and unanswered; the assumption stands until the owner says otherwise:

- 62: whether `v0.1.1` is released within this program (asked with 60; assumed yes, since the guide in 0.1.0's archive has wrong checksum instructions).
- Whether REST, the CLI, the config's keys and the variables of `bootstrap/gcp` are a contract from one release to the next (asked with 59; assumed not: the next release reads the last one's records and destroys its stagings, no more).
- Whether a changed or removed link password on Google Cloud has to reach the service by `tofu apply` alone (asked with 59; assumed not: the guide gives the operator's steps).
- Whether the deployer may go on reading a roots execution's GitHub read token (asked with 57; assumed yes, as it reads converge's).
- Whether a direct push to a root's base turns the commit red too (asked with 56; assumed not).
- Whether a root on Google Cloud gets credentials of providers other than Google (asked with 57; assumed not: a root run has its Google identity alone).
- Whether the roots' status over REST and the CLI names the cause when a pull request cannot be merged onto its base (from 60; assumed not: it reads `waiting_for_plan`, and the pull request's reply alone says why).
- Whether the other outside requests of a staging's run are asked again after a passing fault (one 5xx, one 429, one silence) as 61 does the registry's check: the polls of a build, the tag and the pull of an asset bundle, a migration's job, secrets, shared states, GitHub's archives; and whether a fault of the Store inside a step recovers as a crash does instead of ending `failed` (asked with 61, which advises it for Google's reads; assumed not: each ends the staging `failed` at its step, as now).
