# Overview

What Sandcastle is, the repositories and the area each owns, the documents
and when to read each, and the glossary of its terms.

Sandcastle builds throwaway staging environments from chosen refs of several
GitHub repositories: it resolves each ref to a commit SHA, builds the images,
applies the adopter's OpenTofu or Terraform stack, probes the URLs the stack declares and
reports the result block over MCP, REST and the CLI. It trusts only approved
infrastructure code, survives a crash mid-deploy and shares nothing between
stagings.

## The repositories

| Repository | Path | Area |
|---|---|---|
| `root` | `.` | sandcastle: the whole product in one Rust workspace — core, cloud adapters (gcp, local), GitHub App, REST, MCP, CLI, bootstrap modules, docs and skills |

## The documents

| Document | What is in it | Read it when |
|---|---|---|
| [`docs/system/rules.md`](rules.md) | the rules binding every change: tests, time budgets, toolchain, no compatibility before a release | always |
| [`docs/PRD.md`](../PRD.md) | what the product must be | a requirement is in question |
| [`docs/roadmap.md`](../roadmap.md) | the milestones done and ahead, the owner's decisions, the agents' choices, what still holds | planning, or a choice is in question |
| [`docs/architecture.md`](../architecture.md) | the parts (crates, scripts, the demo), which depends on which, the path of a request, the reconciler, the gate | a change crosses parts, or you need to know where something lives |
| [`docs/trust.md`](../trust.md) | components, local module closures, remote modules, digests, what fails at `trust`, service modules, trust records, waiting for approval, approvals and approvers | a change touches the stack's or a module's code, trust or approvals |
| [`docs/builds.md`](../builds.md) | incarnations, build keys and claims, asset bundles in the registry | a change touches builds or assets |
| [`docs/bundles.md`](../bundles.md) | what a bundle holds, its layout and materialising, running destroy, expiry and replay from it | a change touches applies, destroy or replay |
| [`docs/removal.md`](../removal.md) | the sweeper, holds and marks, removing images and assets, removal with the staging | a change touches what a reconciler pass removes |
| [`docs/reclaim.md`](../reclaim.md) | the blobs an incarnation pushed, reclaiming the registry's stored bytes, the registry gate | a change touches the registry or its storage |
| [`docs/auth.md`](../auth.md) | access tokens, the token exchange, the browser flow, clients, codes, refresh tokens, the signing key, the link password | a change touches authentication or the links to full output |
| [`docs/rest.md`](../rest.md) | REST's calls, requests, idempotency and the one table of error codes | a change touches REST or an error code |
| [`docs/cli.md`](../cli.md) | the CLI's commands, output and exit codes, the instance URL, `login`, the token store | a change touches the CLI |
| [`docs/github.md`](../github.md) | the GitHub App: the webhook and its signature, commands by comment and who may run them, the basis and binding, reply comments and how they are published | a change touches webhooks, comments or writes to GitHub |
| [`demo/README.md`](../../demo/README.md) | the stand (`stack-up`, `stack-down`, what they print, the fake GitHub, the registry, the approver), the demo project's refs, and every walk on the stand | a change touches the stand or the demo, or you walk the product on it |

[`docs/README.md`](../README.md) points here.

## Glossary

- **access token**: Sandcastle's own signed JWT of one hour, the only
  credential of `/mcp` and `/v1` ([auth](../auth.md#access-tokens)).
- **`allow`**: the config's list of accounts that may run staging
  operations, checked on every call; approvers get tokens without it.
- **approval**: the act of an approver over REST or the CLI that records trust
  of every component of a pending manifest and restarts the stagings waiting
  on it; its **id** is 16 hex of the SHA-256 of that manifest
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
- **basis**: the issue (`owner/repo#N`) a command by comment came from; a
  staging created from one is **bound** to it for its incarnation, and
  commands from another basis cannot create, update or destroy it
  ([github](../github.md)).
- **bundle**: exactly what one apply ran, stored as
  `bundles/<incarnation>/<digest>` before it runs; destroy, expiry and replay
  run from it ([bundles](../bundles.md)).
- **closure** (module closure): a component's entry directory and every
  directory its local and remote `module` calls reach, transitively
  ([trust](../trust.md#the-stacks-component)).
- **component**: a unit of infrastructure code that is trusted as a whole: the
  stack (role `stack`) or a service's module (role `service`), with its
  closure and digest ([trust](../trust.md)).
- **config**: the adopter's configuration (PRD §12), one file in the
  control repository, in effect only once approved; it has an **id**.
- **config approval** (`approve-config`): an approver's act that makes the
  pending config the current one.
- **control repository**: the repository, named in the instance settings,
  that holds the config file.
- **execution**: one run of `sandcastle converge` for a staging, the holder of
  its lease ([architecture](../architecture.md#the-path-of-a-request)).
- **fake GitHub**: the stand's stand-in for GitHub and the GitHub App, serving
  `demo/repos` ([the stand](../../demo/README.md)).
- **hold**: in [removal](../removal.md#references-and-holds), a mark on an
  artifact's sweep record that a staging's seq uses it; in
  [reclamation](../reclaim.md#the-run-and-its-hold), the Store record of the
  run that holds the registry.
- **incarnation**: a staging's name from a create to the destroy that ends it,
  named by the name and the seq of that create; everything a build makes or
  the staging applies belongs to one ([builds](../builds.md#one-incarnations-artifacts)).
- **instance**: one installed Sandcastle, known by its public URL, the issuer
  and audience of its tokens.
- **instance settings**: the instance's own install-time file, local to
  `serve`, `reconcile` and `converge`.
- **journal**: a staging's record in the Store of its seqs, its lease and the
  bundles it references ([architecture](../architecture.md#the-path-of-a-request)).
- **`needs_attention`**: the status of a seq whose outcome Sandcastle cannot
  settle by itself ([PRD §10](../PRD.md#10-failure-and-restart-behaviour)).
- **kept binary**: an IaC binary the instance downloaded and verified, kept
  for later executions ([bundles](../bundles.md)).
- **lease**: the journal's record of the one execution a staging has at a
  time, taken by the execution and released in its terminal write.
- **link to full output**: a capability URL `/logs/<name>/<seq>/<id>` of a
  tool run's output; the **link password** optionally guards it
  ([auth](../auth.md#the-link-password)).
- **mark**: the record of a removal in progress on a sweep record, naming what
  it saw ([removal](../removal.md#removing-an-image)).
- **outside the state**: a container labelled with a staging and the
  instance that no resource of the staging's IaC state is (matched by
  container id) ([PRD §10](../PRD.md#10-failure-and-restart-behaviour)).
- **owed**, **eligible**, **unresolved**: digests whose stored bytes wait to be
  reclaimed, those with data stored and no link, and those whose links could
  not be read ([reclaim](../reclaim.md)).
- **pending config**: the control repository's config when it differs from
  the current one.
- **receipt**: `receipts/<request-id>`, one per create or destroy and per command by comment, holding the
  answer a retry with the same request id gets again; it records the
  **surface** (`mcp`, `api`, `cli`, `comment`; for a comment the request id is the comment's id).
- **reconciler**: the pass of `serve`'s loop and of `sandcastle reconcile` that
  resumes, restarts, expires, sweeps, removes and reclaims
  ([architecture](../architecture.md#the-reconciler)).
- **refresh token**: a rotating token of the browser flow, 30 days, kept in
  the Store as a hash ([auth](../auth.md#refresh-tokens)).
- **registry gate**: the docker-held object that excludes a collection of the
  local registry from a start of it ([reclaim](../reclaim.md#collection-on-the-local-adapter)).
- **reply** (reply comment): the one comment Sandcastle writes in the basis
  for a command by comment, edited in place until it ends with the result
  block; published again by `serve` until it is, without anyone acting
  ([github](../github.md)).
- **result block**: the `sandcastle-result/v1` answer of a seq, the same on
  every surface (PRD §6.6).
- **seq**: the number of an admitted command of a staging; the latest admitted
  one wins and older ones end **superseded**.
- **service module**: the directory `module: <path>` of a service, a component
  of its own that the stack calls as `../svc/<name>`
  ([trust](../trust.md#a-services-module)).
- **shipped binary**: the `tofu` the instance finds on its host, run when the
  config names no other binary or version ([bundles](../bundles.md)).
- **stack**: the adopter's OpenTofu or Terraform code; its entry directory
  is `stack.path` in `stack.repo`.
- **stand**: the local instance `stack-up` starts with the fake GitHub and the
  demo project ([demo/README.md](../../demo/README.md)).
- **staging**: a named throwaway environment composed of chosen refs.
- **Store**: the durable records under keys, every write conditional on the
  generation read (PRD §8).
- **sweeper**: the part of a reconciler pass that removes what a live
  incarnation no longer references ([removal](../removal.md#the-sweeper)).
- **trust record**: `trust/<digest>` in the Store: the component, its role, the
  approval and its approver ([trust](../trust.md#trust-records)).
- **`unlock`**: an approver's release of a lock on a staging's IaC state
  ([rest](../rest.md)).
