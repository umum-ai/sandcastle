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

- [1: masking secrets is a nice-to-have, when cheap](agents/decisions.md#L10)
- [2: a destroyed staging's logs and history may be wiped or kept](agents/decisions.md#L12)
- [3: links to full output are capability URLs, an optional password](agents/decisions.md#L14)
- [4: the GCP project `fixmate-r0` for experiments and contract tests](agents/decisions.md#L16)
- [5: OAuth 2.1 tokens for MCP and REST are mandatory](agents/decisions.md#L18)
- [6: nothing is shared between stagings](agents/decisions.md#L20)
- [7: a destroyed staging takes everything of its build](agents/decisions.md#L23)
- [8: the BuildKit layer cache stays shared](agents/decisions.md#L26)
- [9: release tags `v*`; choices reported up to 2026-12-05 stand](agents/decisions.md#L29)
- [10: every note forecasts the milestones remaining](agents/decisions.md#L31)
- [11: no single-token revocation or scopes; `allow` checked on every call](agents/decisions.md#L33)
- [12: trust choices of 20 confirmed; the architect decides what is open](agents/decisions.md#L37)
- [13: GitHub's CI failing where local runs pass is to be fixed](agents/decisions.md#L41)
- [14: a file of at most 500 lines, every clippy warning on; first](agents/decisions.md#L43)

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

## What still holds

- Only `root`. The full CI is `./scripts/ci.sh` (707 tests; budget 300 s); build loops tend to run raw Cargo instead: every task says so.
- A milestone passes only with GitHub's `ci` of its commit green, cold and with its cache restored (decision 13). A test writes only in a directory of its own; some tests still read the host's environment (unaudited).
- The only HTTPS to a real service is the IaC binary download, on the stand only; GitHub's API and metadata documents over TLS are unexercised until 39.
- QA's headless Chromium often cannot start (host libraries): pages are checked over HTTP, their look unseen.
- The stand runs `SANDCASTLE_TTL=2m`, expiry pass 30 s, 3 stagings; the TTL runs during approval waits; a task that needs QA to see expiry says so.
- Published ports are reached as `host.docker.internal` (`SANDCASTLE_PUBLISH_HOST`).
- Errors: an MCP code prefix, REST `{code, message}` per [REST's table](rest.md#errors); a refusal carries no request id.
- A basis comes only from a comment on an issue or (35) a pull request; over MCP, REST and the CLI: 36. The stack follows its default branch whatever the basis; no surface names its ref.
- Only `serve` publishes replies (one `serve` per Store); `reconcile` publishing, a claim across processes, redelivery of a delivery answered `github_unavailable`: 39.
- One live `serve` per Store and data directory is assumed until leases cover receipts and the signing key.
- A start lost with its launcher counts from the executor's mark; that window is held by tests only.
- A local build dies with its execution; recovery rebuilds it.
- Trust: no revocation, records never removed, sharing the Store (app-only area: 41); `diff_url` shows content, not a diff (38); approvals only over REST and the CLI (by comment: 38).
- `validate` checks nothing that needs the network (remote modules' contents, provider locks).
- The choices of 20 confirmed by decision 12 are those [trust.md](trust.md) describes; the agents' choices of 21–33, reported in their issues and described in the system documents, stand until the owner corrects them.
- `docs/system/overview.md` is in every prompt: keep it short (what Sandcastle is, the glossary); stand fixtures differ by a file, not a copied tree.
- A milestone that changes what every create goes through makes every test and stand walk that creates a staging meet it: plan that churn.
- Accepted leaks of removal: Store tombstones, sweep records of hand-moved tags, empty registry repositories, a removal line lost on a crash; a reclamation stops the stand's registry for seconds.
- MCP sessions are lost when `serve` restarts; one unreproduced `wait_staging` hang is watched.
- Tokens (decision 11): HS256, one hour, no key rotation; refresh families not revoked on reuse; pending authorizations in memory; metadata documents fetched uncached, private addresses not filtered.
- The CLI's surface mark is attribution, not authority; its `https` is unexercised; `login`'s loopback page is empty on a GitHub failure (39).
- The config has no history, rollback, diff or revocation; approving the current id again answers confusingly (repair with 38).
- A `tofu` shim first on `PATH` (the stand's mise) is what is recorded and replayed; `approve-config` into a closed pipe panics.
- Configured `env` values show in import commands, `attention` and events to every account in `allow` (masking: decision 1); import covers `docker_container` only.
- A reply lags `get` by about one pass (30–45 s on the stand) and may skip a state; an ended reply is never edited again.
- The fake GitHub's PRs of `demo/hello` (3 open, 4 closed, 5 a fork's, 6 merged) and pushes to 3 live in its memory: a restart forgets the pushes.
- A PR whose head branch was deleted is unseen: `#N` of it, and a basis PR without its branch (its repository's default branch, PRD §6.1 order); with real GitHub (39), whose `refs/pull/N/head` keeps the head.
- `#0` and `#03` are branches, answered as any unknown branch.
- Seen by no QA yet: separate stack- and module-change approval walks, REST's 5xx answers, an expired token on REST, a browser's prompt for the link password, a materialised service-module link.

## Ahead

Forecast on 2026-12-07 (after 34): about nine milestones (35 to 43), more if some split.

First, before 35 and anything else (decision 14): every file at most 500 lines, split by what it holds, and the
gate's check of it with only the exceptions the decision allows; clippy with `pedantic` and `-D warnings`, its
warnings fixed (868 on 2026-12-07 at `c0d8e97`), and the two `allow`s of the code (`dead_code` in the stand
tests' `common/mod.rs`, `too_many_arguments` on `Ops::new`) gone unless no code can satisfy them. The largest:
`server/tests/it/common/mod.rs` 3954 lines, `core/src/ops.rs` 3835, `sandcastle/tests/it/stack_lib.rs` 3147,
`local/src/fake_github.rs` 2897. It may take more than one milestone.

35. Commands by comment on pull requests, the PR as basis; composition from a PR basis by its head branch's name; a fork's PR refuses every command.
36. A basis given over MCP, REST and the CLI (name from the basis); open PRs linked to the basis in the composition. Open: what links a PR to a basis.
37. Mirroring a staging's status to a comment on its basis; `down` when the basis closes.
38. `approve`, `approve-config` and `unlock` by comment, a pending config announced by comment, diff links against approved content.
39. The watermark against redelivered old commands, redelivery of failed deliveries, replies published by `reconcile`, real GitHub over TLS (App JWT, installation tokens), the login page on a GitHub failure, a PR whose head branch was deleted.
40. MCP skills extension and the two skills.
41. Google Cloud adapter, `bootstrap/gcp`, example stack, contract tests on `fixmate-r0`; the trust area writable by the app only. Open: a remote build ending after its staging's removal leaves nothing behind.
42. Long-lived infrastructure roots (§14).
43. Release pipeline, documentation complete, the first `v*` release and scenario 6. Open: the owner's go-ahead for the tag.
