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
- [22: criteria are acceptance criteria; end-to-end tests only on the owner's request](agents/decisions.md#L105)
- [23: an image only when a stand asks, asked for ahead; end-to-end tests are the root's, after the milestone, on its stand](agents/decisions.md#L119)

## Owner's directions

What the owner told this program to do: no decision and no rule of the
product. Each is in force until what ends it, and its line goes then.

- 2026-12-05: every note to the owner gives a forecast of how many milestones remain, rough («в следующих ответах дай прогноз сколько вех осталось до завершения»). Ends with the program.
- 2026-12-07: a milestone takes up to 13,000 changed lines, a small overrun is acceptable, and the roadmap fills milestones to that size, unrelated steps taken together when one alone falls short («подними лимит еще, до 13к строк (если будет небольшое превышение - не страшно). тебе надо переделать роадмэп под эти реалии»). Ends with the program.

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
46. Google Cloud, the instance itself: the GCS Store, `serve` and `reconcile` on `gcp` settings, `bootstrap/gcp`, the keyed Cloud Run stand (`gcp-up`/`gcp-down`), the same-second walk repaired — passed (8/8), #95; its one-service staging, image removal, the tick, recovery and the contract tests left out (now 47).
47. Google Cloud, a one-service staging from create to `ready` and destroy (executions, the scoped token, Cloud Build by digest, `gcs` state and Sandcastle's lock, the example stack) — passed (QA run 1), #96; its second and third epics left out (now 48), the post-teardown inventory unwalked.
48. Google Cloud, 48's first epic: images removed by the deployer's remover execution, the reused build's link, the changed-module approval, the 5-minute scheduled `reconcile` and expiry, `serve` from zero, the smaller sizes, the spend measured by the stand, the fake GitHub's state in a bucket — passed in QA run 2 (criteria 1–15), #97; its second epic left out (now 49).
49. Google Cloud, 48's second epic: a destroy dead midway, refused tokens and the fake's revocation, two installations refused at `approve-config`, recovery with no manual action, the remnant's `sandcastle import`, the contract tests and their run on `fixmate-r0` — failed: QA 20 of 21 in 2 runs (a create cancelled while Cloud Run still started its container ended `needs_attention`), merged, #98; the approval's compare link from the approved commit left out (now 50). The stand's estimate after it: $2.11, inventory empty.

## What still holds

- Only `root`. The full CI is `./scripts/ci.sh` (998 tests and the doctests; budget 300 s); build and review loops tend to run raw Cargo instead, which skips the script's tracked-file scan and budgets: every task says the gate's evidence is the script's own run on the committed state after the last change, its log kept with the commit it ran on.
- Decision 14: every member under the workspace lints, every tracked file at most 500 lines but `Cargo.lock` and `docs/PRD.md` (the decision's exceptions); the gate skips symlinks and untracked files and counts an unterminated last line. A file near 500 is split by subject before it grows. A moved line counts twice in a milestone's 13,000 ([the owner's direction](#owners-directions)); a split that leaves a file's own part in place counts only what moves. Splitting moves code and changes no behaviour: `ci` holds it, and QA has nothing new to see. The layout of a split test file is the one [architecture](architecture.md) describes (41).
- GitHub's `ci` is no gate, `./scripts/ci.sh` is: a run red where `./scripts/ci.sh` is green is an anomaly, read from the checks of the program's pull request and repaired like any defect. A test writes only in a directory of its own; some tests still read the host's environment (unaudited).
- The only HTTPS to a real service is the IaC binary download, on the stand only; GitHub's API and metadata documents over TLS are unexercised until a real App (53).
- QA's headless Chromium often cannot start (host libraries): pages are checked over HTTP, their look unseen.
- `scripts/gcp-cancel.sh` and `demo/infra-gcp`'s branch `slow` (apply and destroy held open 90 s) are fixtures for provoking a fault, not timers; both stands of `t3.json`'s `stack-up` take the product's TTL and expiry interval (decision 21). The stand's installation tokens live 8 minutes.
- Published ports are reached as `host.docker.internal` (`SANDCASTLE_PUBLISH_HOST`).
- Errors: an MCP code prefix, REST `{code, message}` per [REST's table](rest.md#errors); a refusal carries no request id.
- A basis comes from a comment or from a create or destroy over MCP, REST or the CLI (with its comment on the basis); a refused command writes no comment. A seq of a bound staging from a command without a basis is mirrored nowhere. The stack follows its default branch whatever the basis; no surface names its ref.
- The fake GitHub's page of a PR shows an asynchronous reply only after a reload; the first create on a fresh stand waits for approval over the CLI.
- The App acts as itself with installation tokens; `serve` and `sandcastle reconcile` both publish replies, one at a time by a claim in the reply's record; every reconciler pass redelivers the failed deliveries of the App's log (three days back); the watermark answers a late old command `superseded` (45). The installation and its tokens are kept in each process's memory: a restart looks them up and mints again.
- One live `serve` per Store and data directory is assumed until leases cover receipts and the signing key.
- A start lost with its launcher counts from the executor's mark; that window is held by tests only.
- A local build dies with its execution; recovery rebuilds it.
- Trust: no revocation, records never removed, sharing the Store (app-only area: 46); `diff_url` is GitHub's compare view against the default branch (45); approvals over REST, the CLI and by comment.
- `validate` checks nothing that needs the network (remote modules' contents, provider locks).
- The owner accepted the agents' choices reported up to 2026-12-05 and those of 20, which [trust.md](trust.md) describes: an acceptance, so they stay agents' choices. The agents' choices of 21–49 (49's "Needs the owner" list in #98 included; 45's: the stack's compare link against its own default branch, a reply POST retried after two minutes, the App's credentials required at startup, the watermark across surfaces; 43's error codes of a basis; 44's `already_current` on approving the current config, linked PRs read in pages of 100, approvers commanding by comment outside `allow`, a claimed command lost in a crash not rerun, among them), reported in their issues and described in the system documents, stand until the owner corrects them.
- `docs/system/overview.md` is in every prompt: keep it short (what Sandcastle is, the glossary); stand fixtures differ by a file, not a copied tree.
- A milestone that changes what every create goes through makes every test and stand walk that creates a staging meet it: plan that churn.
- Accepted leaks of removal: Store tombstones, sweep records of hand-moved tags, empty registry repositories, a removal line lost on a crash; a reclamation stops the stand's registry for seconds.
- MCP sessions are lost when `serve` restarts; one unreproduced `wait_staging` hang is watched.
- Tokens (decision 11): HS256, one hour, no key rotation; refresh families not revoked on reuse; pending authorizations in memory; metadata documents fetched uncached, private addresses not filtered.
- The CLI needs a login on the stand and takes `--url` after the subcommand. Its surface mark is attribution, not authority; its `https` is unexercised; `login`'s loopback page shows the command's error on a GitHub failure (45).
- The config has no history, rollback, diff or revocation.
- A `tofu` shim first on `PATH` (the stand's mise) is what is recorded and replayed; `approve-config` into a closed pipe panics.
- Configured `env` values show in import commands, `attention` and events to every account in `allow` (masking: decision 1); import covers `docker_container` only.
- A reply lags `get` by about one pass (30–45 s on the stand) and may skip a state; an ended reply is never edited again.
- The fake GitHub's PRs of `demo/hello` (3 open, 4 closed, 5 a fork's, 6 merged, 9 and 10 open, 11 merged with its head branch deleted), pushes to 3, its installation tokens and the App's delivery log live in its memory: on the local stand a restart forgets the pushes, the tokens and the log; on the Google Cloud stand they are kept in its state bucket (`--state-bucket`, 48's follow-up), each change a write conditional on the generation it read and made again on a conflict, so two instances at once (an old one draining while its replacement starts) keep each other's changes and give no id twice.
- `#N` of a PR whose head branch was deleted deploys its last head by its SHA, as GitHub's `refs/pull/N/head` keeps it (45); a basis PR without its branch composes each service not overridden from a linked PR or its default branch, no branch having its head branch's name (PRD §6.1 order).
- No test or walk talks to real GitHub: the client's HTTPS (rustls) to `api.github.com` is unexercised until the owner gives a real App (open, 53).
- `converge` reads the App's private key on the local adapter; on Google Cloud the execution's identity may not (PRD §11.3): its GitHub access there is a short-lived installation token reading contents only, limited to the config's repositories, minted by `serve` or `reconcile` when it starts the execution and given as an override of that execution's environment (the architect's pick, 46: no endpoint to authenticate; whoever may read the project's executions may read that token for its hour).
- `fixmate-r0` (decisions 4 and 18) has billing on and the stand's `gcloud` account is its owner; the stand's `bootstrap/gcp` enabled Cloud Run, Cloud Build, Artifact Registry, Secret Manager and IAM there and leaves them enabled, Cloud Scheduler too since 48 (the Billing Budget API not); after 48's walk nothing of the stand remained, spend $1.56 all estimated (checked 2026-12-07: the billing export is unreadable to the account, the estimate's SKUs and units are unverified and may undercount, an unknown high-CPU SKU first; `gcp_spend` run alone needs `GOOGLE_OAUTH_ACCESS_TOKEN`; the bucket `fixmate-r0-tfstate` is the owner's, never touched). The host is `aarch64`, Cloud Run runs `amd64`. Decision 18's $10 is read as the program's whole spend on that project, stand and contract tests together; the stand measures the spend itself since 48 (below) and no Cloud Billing budget is set. The workflow takes the stand down after QA (decision 21: no criterion asks for `gcp-down`), and a stand is never left running between milestones; `gcp-down` prints the inventory left and the spend. Artifact Registry's Data Access audit log is off: a version's deletion is seen by listing. The owner (2026-12-07, a wish): the instance needs far smaller hardware than 47's (`serve` and the fake GitHub each a whole vCPU always allocated, `converge` 2 GiB), and the agents watch the spend themselves (48). The instance's image is built by GitHub Actions for `linux/amd64` and pulled from ghcr, the same for every stand (decision 20).
- The agents' choices of 46's first epic ([gcp](gcp.md)): the GCS Store blocks its thread per call (`block_in_place`: a multi-threaded runtime); `cloud.gcp.secrets` names the directory of the mounted secret files; the APIs' doubles sit behind `sandcastle-gcp`'s feature `double`; the fake GitHub's stand mode gates its `/_stand/` routes, the sign-in form and the issue and PR pages; the GitHub client sends `Content-Length: 0` on its bodyless POSTs (Cloud Run's front end answers 411 without it) and MCP accepts the `public_url`'s host besides loopback; `gcp-up.sh` builds the image under a tag of its inputs' hash and applies step 2 again when a plan still differs (`cpu_idle` held only on a second apply).
- The agents' choices of 47's first epic ([gcp](gcp.md)): Sandcastle's lock record `<name>/sandcastle.lock` beside the native lock's object (which `tofu` takes, `-lock` or not, to create a missing state), every `tofu` command with `-lock=false`; a process's liveness a 90 s record renewed every 30 s (a successor waits up to 90 s for a dead one's claims; a `serve` stalled longer while alive may have a launch claim taken over, the lease's one holder still deciding who runs); an uncovered handoff logs no event of its own and waits for the next pass; a failed mint fails the seq at `start`, a destroy mints nothing; one App installation per config (judged at `approve-config` on `gcp` since 49); one image path `<images_repository>/build`, tagged by attempt; a failed build links a kept note holding `statusDetail` and the `logUrl`; `launches/` records are never removed and a dead execution's context stays in the source bucket; the sweeper's Cloud Build `find` runs in the deployer's remover execution since 48; the import command of a service outside the state stands alone since 49 (`sandcastle import`, from the staging's recorded bundle). Checked against Google by 49's contract run on `fixmate-r0` ([gcp](gcp.md#the-contract-tests)): the `Execution` in the metadata of `jobs.run`'s `Operation`, the overridden `args` in `Execution.template`, `builds.list`'s filter `tags="…"`, `CLOUD_RUN_EXECUTION` being the short name, `init -lock=false` and an override file's backend standing where the stack declares none all hold.
- The agents' choices of 48's first epic ([gcp](gcp.md), [the stand](../demo/gcp.md)): the stand's spend is the Cloud Billing export to BigQuery (`SANDCASTLE_GCP_BILLING_TABLE`, else the first `gcp_billing_export_v1_*` in a dataset of the project), cost with credits, in USD only, and an estimate of all of Cloud Run and Cloud Build since 2026-12-07, each charge counted once: the billed dollars all count, and only the measured usage that the billed usage of the same billing window (`usage_start_time`'s hour) and unit (`usage.unit`: `seconds`, `byte-seconds`; Cloud Build's of each machine class, `standard`, `medium`, `highcpu-8`, `highcpu-32`, read from the SKU's description by its size, unverified, and from the history's `machineType`) does not reach is estimated, the billed usage taken for the key's cheapest builds, a build spread over the hours it ran in, Monitoring summed by the minute; `bq query --max_rows`, each row carrying the count of all, fewer rows refused: Cloud Monitoring's vCPU and GiB allocation time of `cloud_run_revision` and `cloud_run_job` at request-based prices, and each build's minutes rounded up at its machine's price (the global history and the region's), no free tier deducted, rounded up to the cent; storage, registry, secrets, Scheduler and logging not estimated; a failed read of Monitoring or the build history, or a Monitoring answer in part, is an unmeasured spend. The image is built by GitHub Actions (decision 20); `SANDCASTLE_GCP_IMAGE_BUILD_ID` is the Actions run of a start that had it built. The deployer's `run.admin` holds under a condition excluding what carries the instance's tag (`<prefix>-instance` = `own`, the project's tag key, bound to `serve` and both jobs; `resource.name` lists no Cloud Run type), with `run.viewer` beside it for reads; whether Cloud Run's executions inherit the job's tag is unverified and needs nothing of the deployer; the tag key is removed by `gcp-down` as the kind `tags`, and whether its short name is free again at once after a delete is unverified; it deletes images through `artifactregistry.repoAdmin` on the images repository. The reconcile job: 600 s, no retries, the Scheduler's retries 0, `serve`'s secrets and `SANDCASTLE_APPROVERS`. Removal on `gcp`: a judging pass (the service's) removes nothing, bundles included, and launches the remover when anything is owed; a remover is relaunched every pass while a destroyed incarnation's claimed build still runs or a live record's issued tags were moved by hand; a version deleted while another staging pushes the same digest has only Artifact Registry's non-forced delete as its guard. `serve` on `gcp`: liveness renewed before each request's handler (`awake`) and by `keep` while requests are open, so a handler stalled past 90 s with its CPU starved may still lose a claim; a request dropped midway leaves its claims to `serve` until its record expires (90 s with no request); a pending config shows up to 5 minutes after the control repository changed. 48's follow-up: the reconcile job has `serve`'s secrets and approvers; the fake GitHub's state is one object, so writes past about one a second throttle. Found by 49's contract run: Artifact Registry accepts a tagged version's delete (200) and ends its operation in `FAILED_PRECONDITION`, the version kept (not the 400 assumed: the adapter takes that end as done, its double answers so), and that operation is never done in its first answer (3 of 3; the adapter polls it).
- The agents' choices of 49's first epic ([gcp](gcp.md), [trust](trust.md), [rest](rest.md)): the contract tests are the example `contract` of `sandcastle-gcp` (no test target; `xtask/src/contract.rs` refuses a workspace where the gate's tests would run it), run by `mise run contract -- [point…]` (`scripts/contract.sh`, the gate's own build), their log kept as `docs/contract/<UTC time>-<commit>.log`; all they make carries `sc-contract` (a job of `mirror.gcr.io/library/busybox`, a repository its images pushed with `crane`, a bucket), their builds staying in Cloud Build's history; `CLOUD_RUN_EXECUTION` is read from the execution's line in Cloud Logging. `Credentials` take the `authorized_user` ADC file of `GOOGLE_APPLICATION_CREDENTIALS` in the product too, after `GOOGLE_OAUTH_ACCESS_TOKEN` and before the metadata server. A refused token is a flag of the execution's GitHub client: any failure of the seq after a 401 or 403 to it ends the execution as a crash; the in-process 403 comes from a layer of the test harness (the fake answers no 403 to a read). The fake's second installation holds owner `demo-second`'s repositories (`demo-second/hello`, a `.variant` of `demo/hello`), the stand's two-installation config the control repository's branch `two-installations`; `approve-config` on `gcp` reads the installation of each of the config's `repos` as the App, a failed lookup (an App not installed there among them) answered `github`, not `config_problems`; the local adapter asks nothing. The import command is `sandcastle import --settings <path> --name <staging> --bundle <digest> '<address>' <service>`, run with the instance settings and Google credentials, its tree `./sandcastle-import`, Sandcastle's lock not taken; its alternative is `gcloud run services delete`. A replay of a pending bundle mints no token on any adapter. `sandcastle import` runs the bundle's binary at its version built for the host, not its checksum (the converge job's `amd64`; QA's host is `aarch64`).
- The agents' choices of 50's first epic ([gcp recovery](gcp-recovery.md), [trust](trust.md)): an execution on `gcp` renews its lease every 30 s and counts dead 90 s after its last renewal (as the processes' records); the seq's first start is the lease's `first`, to the clock's full precision (docker's creation time read to the nanosecond with `docker container inspect`, as `docker ps` cuts it to the second), reset by a wait on approval (a later start is the stricter bound); what a dead start created outside the state is deleted, never imported (the address is not inferred), on `gcp` at the `uid` found and the `etag` a `GET` answered (Cloud Run's refusal of a stale `etag` taken as `409`, unverified against Google), on the local adapter by the full container id; a refused removal ends the seq `needs_attention` with all that is outside then. An approval's directory records are `trust/dirs/<hash>`, written before the components' trust records.
- The agents' choices of 50's second epic ([builds](builds.md), [bundles](bundles.md), [gcp](gcp.md), [the stand](../demo/gcp.md)): a run's assets are pulled and unpacked at the step `iac`, before its binary is resolved (a failed or refused pull fails `iac`, no longer `apply`; a replay holds its pinned assets first; a destroy pulls each bundle's assets after its state check); a hard link to a symbolic link is checked, and followed on the way of other links, as that link read from the hard link's directory; a published asset build that ended `SUCCESS` with nothing at its tag is built again under a fresh claim, one whose tag cannot be read keeps its claim for a takeover; the example's `site` is busybox `httpd` from `mirror.gcr.io`, its files one env var each (Cloud Run's 1000 vars of 32 KB); an `import` of a bundle with assets needs `roles/artifactregistry.reader` on the images repository (narrower unverified).
- Two scheduled ticks of 49's walk got 401 from Google; what was found of the cause and what stays unknown is in [gcp recovery](gcp-recovery.md#the-two-401s-of-49s-walk); since 50 the Scheduler retries a refused run and the reconcile job a failed execution. Bootstrap's token refresh between apply attempts has no retry test; 49's contract log lacks the tagged delete operation's final error.
- On `gcp` `Jobs` (migrations) refuse by name (50). The asset publishing step of Cloud Build (`publish.sh`) is unproven against Google until the stand (50). `env_secrets`, `build_secrets` (with package tokens) and `read_state` are built on no adapter; their side (config or settings) is settled with their milestone (51).
- `#0` and `#03` are branches, answered as any unknown branch; `#0` as a basis is `invalid_basis`.
- A pending config is announced nowhere but `GET /v1/config` and `sandcastle config`: the PRD asks no comment for it.

## Ahead

Forecast on 2026-12-08 (after 49): about four milestones (50 to 53).

50. Google Cloud: recovery after a cancel at any moment (and the local adapter's same gap), refused ticks retried, the approval's compare link from the approved commit, decision 21's cleanup, assets in Artifact Registry and migrations as jobs, the two-service example staging. In two epics: the first closes 49's failure and its left-out part (the late container fenced and the earlier start's remnant recovered on both adapters, the ticks retried, the compare link from the approved commit) with decision 21's cleanup; the second built assets in Artifact Registry and the two-service example with assets on `gcp`; migrations as jobs remain for an epic of their own.
51. Secrets and shared state on every adapter: `env_secrets`, `build_secrets` and package tokens, `read_state`. Open: a remote build ending after its staging's removal leaves nothing behind.
52. Long-lived infrastructure roots (§14).
53. Release pipeline, documentation complete (the install guide's App by the manifest flow), the first `v*` release and scenario 6. Open: the owner's go-ahead for the tag; a check against a real GitHub App.
