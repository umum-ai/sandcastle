# Owner decisions

Only the owner can change these decisions. Record a new lasting choice,
permission or budget in the change that implements it. Keep the numbers
stable. Retire obsolete decisions without renumbering or reusing IDs.
Report conflicting code or guidance as a defect.

Temporary directions expire with their stated term or the work itself.
Acceptance of an agent's proposal leaves it an engineering choice. Explain
any later change to the owner. Fix reported faults, consider suggestions
and plan requests without turning them into rules. When unclear, state
your reading and prefer a request to a direction, a direction to a decision.

## 1. Secret masking

Masking secrets in logs and tool output is optional. Plan it when cheap
without delaying required features.

## 2. Retention

After destroy, logs and run history may be kept or deleted.

## 3. Full output

Use capability URLs. Provide a simple optional password check if easy,
disabled by default.

## 4. Test project

The owner permits `gcloud` experiments and paid contract tests in
`fixmate-r0`. Observe [stand limits](../demo/gcp.md) and
[explicit test authorization](#22-test-authorization).

## 5. API credentials

MCP and REST require OAuth 2.1 tokens. Only the password on full output
links is optional and off by default.

## 6. Isolation

Each staging owns its resources and artifacts. Updates may reuse builds
only within the same incarnation. A result's `from` always names that staging.

## 7. Destroy

Remove images, asset artifacts including stored registry blobs, build
index entries and bundles. Events and logs may remain.

## 8. Cache and cleanup

Share the BuildKit layer cache. Removing staging artifacts on the next
reconciler pass after destroy or expiry is soon enough.

## 9. Tags

Prefix release tags with `v`.

## 11. Token lifetime

Access tokens last one hour. No scopes or individual token revocation
are required for now. The operator's approvers and the current config's
`allow` are independent. Accept either role for token exchange, browser
login and refresh. Return an OAuth error if the account has neither role.
Before the first config approval only approvers can sign in.

Check the [permissions of each operation](../docs/concepts/security.md#github-accounts-and-permissions)
on every call. Removing an approver from `allow` ends the right to
create, update, destroy or inspect stagings, use MCP or read drift
output. The account can still approve, apply and unlock. Remove both
roles to end all authenticated access.

## 14. File size and lints

Enforce 500 lines per file in the gate, including documents and skills.
Split by responsibility. Handwritten code has no exceptions or allowlist.
Only externally constrained formats such as OpenAPI or a document a
reader needs whole can justify an exception. Enable every viable Clippy
group, including `pedantic`, and fail on warnings. Only allow a lint when
no code can satisfy it, with a reason.

## 18. Google Cloud stand

The owner approved a $10 budget for the stand to demonstrate real
deployment and operation using the supplied authenticated `gcloud` account.

## 19. Local test budgets

Limit each test to 20 seconds and each task including compilation to
five minutes by default. Apply the same budgets as the gate.
Leave full acceptance runs to the gate between agent sessions.

## 20. Build costs

Prefer a free alternative of acceptable quality unless the owner directs
otherwise. For public projects, build images publicly on free GitHub
Actions runners, including test images derived from `hello`. Publish to
GHCR and pull from there. Build the release matrix for releases and only
the required architecture for stands and QA.

## 21. Smoke tests

Use fast live QA for the new work that could fail on a real stand. Leave
regression coverage to automated tests. Never wait for product timers or
adjust stand settings to make them fire. Test time with a controlled clock.
Keep no scripts of manual walkthroughs.

## 22. Test authorization

Each milestone criterion names its acceptance scenario. QA reports on
the work and accepts no criteria. Write or run deterministic end-to-end
and Google Cloud contract tests only on explicit owner request, limited
to the named cases or all when requested. An agent may propose a test
and explain what cheaper tests cannot show.

## 23. Stand builds and end-to-end tests

Only a stand requests a stand image. A work branch push must never
trigger one. Request it ahead once a milestone needing a stand passes its
epic. Within the owner's request, the milestone architect selects new and
existing end-to-end cases. A separate root-repository loop writes them
after the milestone is built. Run them on the QA stand. Individual
repository loops neither write nor run them.

## 24. QA access

QA uses only printed user interfaces, stand credentials and named
scripts for privileged actions. No direct cloud console or `gcloud`
access. If credentials, spending limits or lack of visibility block
verification, ask the owner. Do not rebuild.

## 25. Cold start

Keep a real cold `stack-up` with Cargo, the product binary and Docker
out of CI. Exercise it on the stand.

## 26. Initial release

The owner authorized `v*` tags starting at `v0.1.0` only for the original
program. It grants no standing permission to publish.

## 27. Local checks

Require a filter for both unit and acceptance tasks. Full suites run
only in the gate. Commit hooks stage formatting fixes. The gate runs
Clippy, applies automatic fixes and returns outstanding findings together.

## 28. GitHub budget

Allow 15 minutes for the full GitHub run, including acceptance tests.
Keep the local budgets unchanged.

## 29. Transient reads

Retry short failures (5xx, 429 or silence) during staging runs. Cover
registry checks, Cloud Build polls, asset tags and downloads, Cloud Run
reads, secrets, shared state and GitHub archives.

## 30. Store failures

Recover a mid-step Store failure like a process death. Resume on the next
start, up to three starts in total.

## 31. Binary downloads

Apply [decision 29](#29-transient-reads) to OpenTofu and Terraform
downloads from the publisher.

## 32. Root runs

Apply [decision 29](#29-transient-reads) to plans and applies of
long-lived roots. For plans, follow [decision 30](#30-store-failures)
until the plan set is saved. Publish a saved set without replanning.

Root applies are an exception to decision 30. Allow one start per
admitted set. Retry Store I/O in the running process with a three-minute
budget per call. Never repeat an IaC apply to recover a Store write.
If the run dies, preserve recorded outcomes and mark every unfinished
root interrupted, including roots the tool never started. Keep their
holds until an approver checks the infrastructure and releases them.
On an open PR, [replan after unlock](roots.md#unlock) and require a
separate apply of the new set.

## 33. Staging execution timeouts

Both local and Google Cloud staging executions use the approved
`sandcastle.yaml` limits. Default `limits.hard_timeout` to one hour and
`limits.soft_timeout` to ten minutes before that limit. Both values
measure elapsed time from the same execution start. For example,
`soft_timeout: 30m` with `hard_timeout: 1h` gives the tool up to half
an hour to stop. Fix both values at launch across all sequences.

At the soft timeout, start no new staging apply or destroy and ask an
active tool to stop once. Hold the lock while waiting for exit. The hard
timeout ends the execution. Preserve [staging recovery](staging.md#the-apply-boundary)
and the separate [root policy](#32-root-runs).

## 34. Staging service images

GitHub Actions is the product default for service images, independent
of Sandcastle hosting and of the stack's deployment target. The operator
can select Google Cloud Build separately or explicitly use local Docker
Buildx. Name the builder once in the instance settings. Missing access
must never select another builder. Google Cloud is the current default
and only cloud adapter. Local operation remains available. Asset exports
and builds of Sandcastle itself are separate.

## 35. Roadmap, changelog and issues

Work from the documentation to the implementation. The handbook's
[roadmap](../docs/roadmap.md) is a numbered list of planned changes.
Its order is the order of the work. The [changelog](../docs/changelog.md)
lists what each release changed. A release moves the roadmap items it
ships to the changelog. GitHub issues track faults and feature requests,
apart from the planned work. Both pages stay in the handbook.

## 36. Releases and their channels

Tag and publish a release only when the owner asks for that release.
[Decision 26](#26-initial-release) gave no standing permission.

A release reaches GitHub releases, npm as `@umum-ai/sandcastle`,
crates.io as `sandcastle-cli` with the crates it depends on, and the
Homebrew tap `umum-ai/homebrew-tap`. mise installs from the GitHub
release and needs no registry entry. Publish to npm and crates.io through
trusted publishing, without a stored registry token. Sign no macOS binary.
