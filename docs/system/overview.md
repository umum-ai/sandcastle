# Overview

What Sandcastle is, the repositories and the area each owns, and the glossary
of its terms. The documents, each with when to read it:
[`CLAUDE.md`](../../CLAUDE.md#the-documents).

Sandcastle is a self-hosted Rust service and GitHub App. A developer can
try an API pull request with the web front end from another repository and a
worker pinned to a commit. An agent can do the same over MCP, wait for
working URLs, inspect failures and destroy the staging or let it expire.

Each project runs its own instance. An operator applies the bootstrap and
installs the App. Sandcastle never manages its own infrastructure. The
approved configuration in Git controls what the instance deploys. A human
approves privileged code, including changes to local and remote modules.

A staging runs the adopter's stack. Sandcastle pins commits at admission,
builds changed inputs, applies the stack, runs migrations and probes the
URLs. MCP, REST, the CLI and GitHub comments report the same result.
Different stagings run in parallel. Only the latest command for one name
wins, including after a crash. No adopter workflow or GitHub Actions
minutes are required. The builder may share its layer cache, but each
staging owns its artifacts and resources.

For [long-lived roots](../roots.md), Sandcastle plans a pull request's
merge commit, applies approved plans and advances the base branch.
It provides no production deployment or artifact promotion, hosted runtime,
dashboard, database or secrets service. The adapters are Google Cloud and
local Docker. OpenTofu is the default. Terraform can be selected through
the same runner without a separate maintenance commitment.

## The repositories

| Repository | Path | Area |
|---|---|---|
| `root` | `.` | sandcastle: the whole product in one Rust workspace — core, cloud adapters (gcp, local), GitHub App, REST, MCP, CLI, bootstrap modules, docs and skills |

## Glossary

- **access token**: Sandcastle's own signed JWT of one hour, the only
  credential of `/mcp` and `/v1` ([auth](../auth.md#access-tokens)).
- **`allow`**: the config's list of accounts that may run staging
  operations, checked on every call; approvers get tokens without it.
- **`applied_unmerged`**: the status of a root applied on its merge commit
  whose PR's base branch was not advanced to it
  ([base advancement](../root-runs.md#the-base-advanced-and-the-pr-merged)).
- **App manifest**: the description of the GitHub App, its webhook, callback,
  events and permissions, that `sandcastle` hands GitHub through the human's
  browser so that nobody fills in the App's form ([App creation](../app.md#creating-the-app)).
- **approval**: the act of an approver that records trust of every
  component of a pending manifest and restarts the stagings waiting on it;
  its **id** is 16 hex of the SHA-256 of that manifest
  ([trust](../trust.md#approvals)).
- **approver**: a GitHub login of `SANDCASTLE_APPROVERS` in `serve`'s
  environment ([trust](../trust.md#approvers)).
- **asset bundle** (an **asset**): a service's build stage exported as files
  and pushed as an OCI artifact, addressed by its digest
  ([builds](../builds.md#asset-bundles)).
- **build key**: the hash of an image's or asset's build inputs, never the
  commit SHA; the build index `builds/` maps it, within one incarnation, to
  what was built, and a **claim** reserves it while one execution builds
  ([builds](../builds.md#build-keys)).
- **backend lock**: the lock `tofu` or `terraform` itself takes on a root's
  state, in the backend the root's code declares (`gcs`: an object beside the
  state). See [backend lock recovery](../gcp-root-locks.md) for the
  difference from a **root lock**.
- **basis**: an issue or pull request, `owner/repo#N`, that a command names
  ([github](../github.md)).
- **bootstrap module**: an adapter's OpenTofu module that creates an
  instance in a cloud (`bootstrap/gcp`).
- **build secret**: a secret a service's build gets as a BuildKit secret,
  never a build argument ([builds](../builds.md)).
- **bundle**: exactly what one apply ran, stored as
  `bundles/<incarnation>/<digest>` before it runs; destroy, expiry and replay
  run from it ([bundles](../bundles.md)).
- **closure** (module closure): a component's entry directory and every
  directory its local and remote `module` calls reach, transitively
  ([trust](../trust.md#the-stacks-component)).
- **component**: a unit of infrastructure code that is trusted as a whole: the
  stack (role `stack`) or a service's module (role `service`), with its
  closure and digest ([trust](../trust.md)).
- **config**: the adopter's [configuration](../architecture.md#the-config), one file in the
  control repository, in effect only once approved; it has an **id**.
- **config approval** (`approve-config`): an approver's act that makes the
  pending config the current one.
- **control repository**: the repository, named in the instance settings,
  that holds the config file.
- **delivery**: one POST of a GitHub event to `serve`'s webhook, recorded in
  the App's delivery log; a **redelivery** posts it again.
- **drift issue**: the pinned issue of a repository holding roots where
  Sandcastle reports drift: PRs merged by hand before their roots were
  applied, and the daily drift plan's findings ([drift issue](../root-drift.md#the-drift-issue)).
- **drift plan** (daily): a plan of every root on the tip of its repository's
  default branch that saves no set, reported in the [drift issue](../root-drift.md#the-daily-drift-plan).
- **execution**: one run of `sandcastle converge` for a staging, the holder of
  its lease ([architecture](../architecture.md#the-path-of-a-request)), or a
  **root run**.
- **fake GitHub**: the stand's stand-in for GitHub and the GitHub App, serving
  `demo/repos` ([the stand](../../demo/README.md)).
- **hold**: in [removal](../removal.md#references-and-holds), a mark on an
  artifact's sweep record that a staging's seq uses it; in
  [reclamation](../reclaim.md#the-run-and-its-hold), the Store record of the
  run that holds the registry.
- **incarnation**: a staging's name from a create to the destroy that ends it,
  named by the name and the seq of that create; everything a build makes or
  the staging applies belongs to one ([builds](../builds.md#one-incarnations-artifacts)).
- **installation token**: the GitHub App's token for one installation, minted
  with an App JWT.
- **instance**: one installed Sandcastle, known by its public URL, the issuer
  and audience of its tokens.
- **instance settings**: the instance's own install-time file, local to
  `serve`, `reconcile` and `converge`.
- **journal**: a staging's record in the Store of its seqs, its lease and the
  bundles it references ([architecture](../architecture.md#the-path-of-a-request)).
- **`needs_attention`**: the status of a seq whose outcome Sandcastle cannot
  settle by itself ([playbook](../how-to/operations.md#recover-a-staging-in-needs_attention)).
- **kept binary**: an IaC binary the instance downloaded and verified, kept
  for later executions ([bundles](../bundles.md)).
- **lease**: the journal's record of the one execution a staging has at a
  time, taken by the execution and released in its terminal write.
- **link to full output**: a capability URL `/logs/<name>/<seq>/<id>` of a
  tool run's output; the **link password** optionally guards it
  ([auth](../auth.md#the-link-password)).
- **linked pull request**: a PR whose body names the basis after a GitHub
  closing keyword ([github](../github.md)).
- **mark**: the record of a removal in progress on a sweep record, naming what
  it saw ([removal](../removal.md#removing-an-image)).
- **outside the state**: a container labelled with a staging and the
  instance that no resource of the staging's IaC state is (matched by
  container id). See [replay](../bundles.md#running-from-a-bundle).
- **owed**, **eligible**, **unresolved**: digests whose stored bytes wait to be
  reclaimed, those with data stored and no link, and those whose links could
  not be read ([reclaim](../reclaim.md)).
- **merge commit** (of a root PR): the commit Sandcastle makes of a PR's head
  onto its base, used to [plan the roots](../root-runs.md#the-merge-commit).
- **pending config**: the control repository's config when it differs from
  the current one.
- **plan set**: saved plans of a PR's roots on one merge commit, under a
  [**plan-set id**](../root-runs.md#the-plan-set).
- **receipt**: `receipts/<request-id>`, one per create or destroy, holding the
  answer a retry with the same request id gets again; it records the
  **surface** (`api`, `cli`, `mcp`, `comment`).
- **reconciler**: the pass of `serve`'s loop and of `sandcastle reconcile` that
  resumes, restarts, expires, sweeps, removes and reclaims
  ([architecture](../architecture.md#the-reconciler)).
- **recorded data** (of a version): what that version writes into the Store
  and its bundles, kept in the repository
  ([rules](rules.md#release-compatibility)).
- **refresh token**: a rotating token of the browser flow, 30 days, kept in
  the Store as a hash ([auth](../auth.md#refresh-tokens)).
- **registry gate**: the docker-held object that excludes a collection of the
  local registry from a start of it ([reclaim](../reclaim.md#collection-on-the-local-adapter)).
- **reply** (reply comment): Sandcastle's comment answering a command on its
  basis ([github](../github.md)), or [a PR's roots on that PR](../roots.md#the-reply-on-the-pr).
- **release rehearsal**: a run on GitHub of the release's builds that
  publishes no release and no version ([rehearsal](../release.md#a-rehearsal)).
- **result block**: the `sandcastle-result/v1` answer of a seq, the same on
  every surface ([fields](../reference/results.md#result-block)).
- **root** (long-lived infrastructure root): an entry of the config's
  `roots`: a directory of a listed repository, the include patterns of its
  code and the roots it follows ([`depends_on`](../roots.md#the-configs-roots)).
- **root run**: an execution that plans or applies a PR's roots on its merge
  commit ([root runs](../root-runs.md#the-root-run)).
- **root lock** (a root's hold): the one PR that holds a root, from its
  apply's admission to its recorded merge or an approver's `unlock`
  ([root locks](../root-locks.md#the-holds)).
- **root approval**: an approver's approval of a PR's selected roots, its id
  bound to the PR's head and base, with a narrow [exception for a waiting
  PR](../root-locks.md#the-approval-carried).
- **roots identity**: on Google Cloud, the service account that root runs and
  the runs of drift plans run as, apart from the stagings' deployer
  ([grants](../gcp-roots.md#the-identity-and-its-grants)).
- **seq**: the number of an admitted command of a staging; the latest admitted
  one wins and older ones end **superseded**.
- **service module**: the directory `module: <path>` of a service, a component
  of its own that the stack calls as `../svc/<name>`
  ([trust](../trust.md#a-services-module)).
- **shipped binary**: the `tofu` the instance finds on its host, run when the
  config names no other binary or version ([bundles](../bundles.md)).
- **skill**: a directory of `skills/` in the Agent Skills format
  (`SKILL.md`), served over MCP's skills extension.
- **stack**: the adopter's OpenTofu or Terraform code; its entry directory
  is `stack.path` in `stack.repo`.
- **stand**: the local instance `stack-up` starts with the fake GitHub and the
  demo project ([demo/README.md](../../demo/README.md)); the **Google Cloud
  stand** is its counterpart in a project, applied from `bootstrap/gcp`.
- **staging**: a named throwaway environment composed of chosen refs.
- **Store**: the durable records under keys, every write conditional on the
  generation read ([provider contract](../how-to/cloud-adapter.md#1-add-a-provider-crate-and-test-its-store)).
- **sweeper**: the part of a reconciler pass that removes what a live
  incarnation no longer references ([removal](../removal.md#the-sweeper)).
- **trust record**: `trust/<digest>` in the Store: the component, its role, the
  approval and its approver ([trust](../trust.md#trust-records)).
- **`unlock`**: an approver's release of a lock on a staging's IaC state
  ([rest](../rest.md)), or of a root lock, naming the root's repository and
  name.
- **write token**: the installation token with contents write on the roots'
  repositories ([scope](../root-runs.md#the-write-token)).
- **watermark**: the journal's mark of its newest admitted command.
