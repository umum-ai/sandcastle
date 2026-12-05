# Roadmap

## Goal

Sandcastle ([PRD](PRD.md)): a self-hosted Rust service and GitHub App that
creates, updates and destroys throwaway stagings composed of chosen refs of
several repositories — builds the images, applies the adopter's OpenTofu stack,
migrates, probes, and reports over MCP, REST, CLI and GitHub comments. It
survives crashes mid-deploy, runs stagings in parallel, trusts only approved
infrastructure code, has a cloud-agnostic core (Google Cloud first, a local
adapter for development and tests) and also replaces Digger for long-lived
infrastructure roots.

## Owner's decisions

- 2026-12-04: the agent choices reported with milestones 2 and 3 stand.
- 2026-12-04: masking secrets in logs and tool output is a nice-to-have, not
  required; plan it when it is cheap, not before the features of the goal.
- 2026-12-04: once a staging is destroyed, its logs and run history may be
  wiped. Keeping them (as now) is allowed too; nothing has to change for it.
- 2026-12-04: authentication of the links to full output is a matter of the
  deployed instance, not a mandatory function: if easy, an optional simple
  password check, disabled by default. Until then links stay capability URLs.
- 2026-12-04: the Google Cloud project `fixmate-r0` may be used for
  experiments and the paid contract tests through `gcloud`.
- 2026-12-05: the agent choices reported with milestones 1 to 5 stand.
- 2026-12-05: OAuth 2.1 tokens for MCP and REST (§11.2) are mandatory; only
  the password on links to full output is optional (disabled by default).
- 2026-12-05: nothing is shared between stagings: each staging is autonomous
  and isolated, and reuses builds only of its own (across its updates). This
  replaces the cross-staging reuse of §9.3 and §6.6 (`from` another staging).
- 2026-12-05: a destroyed staging takes with it everything of its build:
  images, asset artifacts (the registry's stored blobs included), build index
  entries and bundles. Its events and logs may stay (they are Sandcastle's
  record of the run).
- 2026-12-05: the builder's layer cache (BuildKit) stays shared: isolation
  is of a staging's artifacts and resources. Removal on the next reconciler
  pass after destroy or expiry is soon enough. The artifact removal of
  milestones 11 and 12 is accepted as planned.
- 2026-12-05: release tags carry the prefix `v`; every assumption the runs
  left to the owner so far stands.
- 2026-12-05: every note to the owner gives a forecast of how many
  milestones remain (rough; it may change).
- 2026-12-05: Sandcastle's tokens need no revocation of a single token and no
  scopes for now: a token lives its hour, and access ends by removing the
  account from `allow`, checked on every call. A token exchange by an account
  not in `allow` gets an OAuth error, not a token: accepted.

## Done

1. **Skeleton** (passed QA, 15/15). Cargo workspace (`core`, `github`, `iac`,
   `local`, `server`, the binary, an `xtask` CI runner), `scripts/ci.sh` with the
   time budget (warm run: 44 tests in 7 s), the GitHub workflow, a fake GitHub
   serving `demo/repos`, `stack-up`/`stack-down` keyed by `EPIC_ID`. MCP
   `create_staging` / `get_staging` / `wait_staging` with local bearer tokens;
   one service (`hello`) built with `buildx`, applied with `tofu` and the Docker
   provider, probed for its SHA. Learned:
   - in the skeleton, creating an existing name was refused and seq was always 1;
     milestone 2 continues a destroyed staging's journal at the next seq, and
     supersession of a live staging comes with milestone 4;
   - staging images run by tag, not digest (digests come with build keys,
     milestone 6);
   - published ports are reached as `host.docker.internal` by default;
     `SANDCASTLE_PUBLISH_HOST` overrides it where that does not resolve;
   - the HTTP client has no TLS yet: real GitHub and HTTPS probes need it
     (the GitHub App and the Google Cloud adapter, milestones 18 and 20);
   - QA's browser is headless Chromium (T3's built-in browser was blocked on
     the host); cold CI on a fresh GitHub runner is still unverified.

2. **Destroy, two services and TTL expiry** (passed QA, 18/18). Scenario 1
   whole on the stand: two services (`hello`, `web` wired to hello's URL) with
   distinct pinned SHAs; MCP `destroy_staging` and `list_stagings`; destroy
   runs `tofu destroy` from the stack SHA and inputs recorded before the apply,
   then checks that the state is empty and no labelled container remains, and
   names the remnants when not; a destroyed name is created again at the next
   seq; `serve` queues one automatic down per create at its TTL on the injected
   clock. Learned:
   - a failed staging shows empty `urls` even when its containers run, which
     makes it hard to inspect: milestone 3 keeps the URLs the apply gave;
   - a destroy repeated on a destroyed staging answers its handle; after
     destroy the URLs are cleared, composition and expiry stay visible;
   - the reviewers' note that the GitHub workflow bypasses `scripts/ci.sh` is
     stale: the workflow has run `./scripts/ci.sh` since `86467da`.

3. **Failures over MCP** (QA 16 of 17: did not pass; merged). Migration jobs
   the stack declares, run in order after the apply; the events log
   `events/<name>/<seq>` and MCP `get_staging_logs`; full output of every tool
   run kept and served read-only at `/logs/<name>/<seq>/<id>` as capability
   URLs; a failing build, apply, migration and probe (and a failed executor
   launch) each come back with step, message, an excerpt within 40 lines and
   4 KiB, and links; a failed staging keeps the URLs its apply gave. Left
   open: criterion 17, a staging expiring on its own on the stand, was never
   observed — the stand ran with the default 72 h TTL and 5 min interval; the
   acceptance tests of expiry pass. Learned:
   - a check that waits on a TTL needs the stand started with a short one
     (`SANDCASTLE_TTL=2m SANDCASTLE_EXPIRY_INTERVAL=30s` for `stack-up`, which
     prints the values in effect; a running stand keeps its values): the
     task says so whenever QA must see expiry;
   - output links are `/logs/<name>/<seq>/<id>`, each migration job is its own
     timed step, a failed launch is a timed `start` step, a shortened probe
     excerpt keeps the start of the body.

4. **Admission and concurrency, live expiry on the stand** (passed QA, 23/23;
   only its first part was built). Closes milestone 3: a staging expiring on
   its own was seen on the stand, which the `stack-up` entry of `t3.json` now
   starts with `SANDCASTLE_TTL=2m SANDCASTLE_EXPIRY_INTERVAL=30s
   SANDCASTLE_STAGINGS=3`. Update of a live staging, also while it converges
   (refs resolved again, next seq, TTL restarts, latest wins; an older
   converging seq ends superseded after its current step); destroy of a
   converging staging; one execution per staging; parallel stagings; the
   staging limit (`staging_limit`, failed ones count). Learned:
   - the milestone was planned in two parts and the epic built only the first:
     receipts and request ids were never built. A milestone is planned as one
     part from now on;
   - a superseded seq names the next admitted seq; a `wait` on it answers at
     once with the MCP error `superseded`, which a client checking only
     `isError` takes for a failure (changed in milestone 5); a `wait` on an
     older seq that ended normally answers `not_found` with a history hint;
   - the journal keeps the highest reserved seq per name; a failed apply keeps
     the earlier bundles so a destroy can retry while the IaC state holds
     resources;
   - a crash can leave the execution mark (`running`) or a reserved slot stuck
     until execution recovery (milestone 6);
   - `./scripts/ci.sh` at `d01b244`: 122 tests in 14 s warm, far inside the
     300 s budget.

5. **Receipts and request ids** (passed QA, 24/24). Create and destroy take a
   request id (or get one generated, 32 hex digits) and a receipt is written
   before admission (`received`, `admitted`, `rejected`); a retry with the same
   id and command answers the same handle, across accounts too; `serve`
   resumes receipts left `received` at startup and on every background pass;
   `stack-up` starts a dead `serve` again on the stand's address, config and
   token, and QA restarted it during a convergence; `wait` on a superseded seq
   is a normal result naming `superseded_by`. Learned:
   - executions launched by a `serve` that died run on and finish; nothing yet
     restarts an execution that died itself: a crash still leaves the mark
     (`running`) or a reserved slot stuck — milestone 6;
   - one live `serve` per Store is assumed until leases; two could disagree on
     a receipt;
   - a refusal carries no request id; errors over MCP are a code prefixed to
     the message text, which a client must parse (structured codes come with
     REST, milestone 15);
   - the loop did not run `./scripts/ci.sh` itself; run by the architect at
     `3d48c52`: 138 tests in 16 s warm, inside the 300 s budget.

6. **Execution recovery** (passed QA, 21/21). Leases and the liveness of
   executions (a local execution is its PID with the process start time),
   also those an earlier `serve` launched; the reconciler (in `serve` and
   `sandcastle reconcile`) starts a dead seq again, three starts per seq,
   then `failed`; stuck marks, slots and receipts recovered; a dead
   execution's state lock released by generation and the same apply replayed;
   a migration found running is awaited or rerun; recovery events in the dead
   seq's log; fault-injection points behind a test-only feature; `slow-build`
   and `slow-probe` demo refs (about 30 s, inside the stand's 2 min TTL).
   CI: 13 s warm. Left open, planned below:
   - when launcher and child both die before either records the child, the
     launch can reuse a start number and escape the three-start count (a
     double crash; milestone 17);
   - `sandcastle reconcile` run from a shell outside the repository lacked the
     repository's tool setup (`buildx`) and its recovered build failed
     (milestone 7);
   - a `slow-probe` staging answered with `slow-build`'s greeting at the right
     SHA: a staging ran an image not built from its ref (milestone 7);
   - destroy and expiry leave the built images behind (milestone 9: once
     images are shared by key, only the sweeper may remove them);
   - repeating a slow build needs `docker builder prune --force`, which drops
     the daemon's whole build cache; with a build index a repeat is a hit, so
     milestone 7 gives the stand its own way to a fresh slow build.

7. **Builds by key** (passed QA in run 2, 18/18). Build key and the index
   `builds/<key>` with claims (create-if-absent), one build for concurrent
   needs of a key, waiters retry after a failed build; images run pinned by
   image ID; only what changed is built (reuse across updates, stagings and
   recreation, visible in the events); build provenance (name, seq, link);
   a lost or killed build recovered; `sandcastle reconcile` carries the
   stand's tool environment from any directory (`SANDCASTLE_RECONCILE`). CI:
   204 tests in 4.6 s. Learned:
   - the image mix-up of milestone 6 was BuildKit's incremental context
     transfer meeting identical path endings with zero mtimes: build contexts
     now end in a path of their own and fetched files take the fetch's time;
   - a local build dies with its execution, so recovery rebuilds an absent
     attempt; live recovery of a still-running local build is not possible
     with this adapter and was not checked on the stand;
   - the reconcile command shown in the stand's startup description looks
     wrongly escaped when copied literally (the one in `stack.env` works):
     fixed in milestone 8;
   - a resumed receipt can be missing from a pass summary when a later Store
     operation of the pass fails (the error is on stderr): accepted;
   - the loop ran raw Cargo checks instead of `./scripts/ci.sh` (run after:
     green); a workflow matter, not the product's.

8. **Bundles** (8a of the plan; passed QA in run 1, 7/7). Every apply stored
   as `bundles/<digest>` (the stack's files as applied, inputs, the apply's
   IaC environment, the IaC binary's name and version), referenced by the
   journal (pending, last good, earlier ones whose state still holds
   resources); destroy, expiry and the replay of a dead apply run from it
   and fetch nothing from GitHub; a successful apply stays pending until
   recorded good; the stand has a documented stop and restore of the fake
   GitHub; the printed reconcile command runs as copied (through a symlink
   under `TMPDIR` or `/tmp` when the stand's path needs quoting). CI run by
   the architect at `9e99256`: 216 tests in 17 s. Learned:
   - the sweeper (8b) was not built: images, index entries and bundles
     still stay after destroy — milestone 9;
   - a bundle records the IaC binary's name and reported version, not its
     bytes or checksum (checksums come with §9.2, milestone 16); bundle
     files are regular files with UTF-8 paths;
   - the loop again did not run `./scripts/ci.sh` itself and wrote the
     first round's acceptance tests after the code: workflow matters, not
     the product's.

9. **The sweeper** (passed QA in run 1, 18/18). The last part of every
   reconciler pass (`serve` and `sandcastle reconcile`): an image (only this
   instance's, only the tags Sandcastle issued for it), its `builds/<key>`
   entries and a `bundles/<digest>` removed once unreferenced for more than
   twice the TTL, each removal one line naming what and its last holder.
   Sweep records per image ID and bundle digest keep holds, the last holder
   and the time first seen unreferenced, in the Store; every path that gives
   an artifact to a journal takes a hold first; removals are marked, bound to
   the generations they read, and lose to a hold; a failed staging not
   destroyed still pins its artifacts. Learned:
   - a build's attempt tag is deterministic (`Builder::tag`); `FsStore` keeps
     a tombstone per deleted key so generations never repeat (tombstones
     accumulate: accepted);
   - an image whose issued tags were all removed or moved by hand keeps its
     sweep record and build entries (a leak, accepted);
   - Docker removes a tag by name: a tag moved by hand between the check and
     the removal would be removed from its new image (residual risk of the
     local adapter);
   - the last holder a removal names can be an update's seq, not only a
     create's or a destroy's;
   - the stand overwrites `serve.log` when it restarts `serve`, so earlier
     lines (sweep lines among them) are lost: fixed in milestone 10.

10. **Asset bundles** (passed QA in run 2, 25/25; part 1 of the plan). The
    `assets` output kind exported with `--output type=local`, pushed as an OCI
    artifact (`oci-client`, archive entries sorted so identical exports give
    one digest) to the stand's registry container (`registry:3.0.0`, its data
    kept across restarts), one repository per instance, tagged with the
    attempt; keyed, claimed, recovered by tag and reused like images; pulled
    by digest before apply, destroy and replay; the demo service `site`
    serves staging-specific static assets; `serve.log` appended across
    restarts; the stand pins the Docker daemon it was made on. Learned:
    - asset artifacts and their `builds/` entries are never swept yet: the
      registry only grows (milestone 11);
    - the demo templates `{name}` into the asset's build argument, so reuse
      shows on a same-name recreation and an update, not across names (kept,
      put to the owner as a decision);
    - rustls uses AWS-LC: a C toolchain is needed on a cold build;
    - the loop had no scripted walk of a live stand: registry and demo were
      seen only by QA.

11. **Sweeping asset bundles** (passed QA in run 1, 19/19). Asset artifacts
    get sweep records and holds like images: unreferenced for twice the TTL,
    the artifact is deleted from the registry with its `builds/` entries,
    never one a holder still needs (a removal marks the record *deleting*,
    holders wait it out; every hold is followed by a presence check in the
    registry); swept by `serve` and `sandcastle reconcile`. Learned:
    - the registry's stored blobs stay after a manifest is deleted (the
      registry's own garbage collection was out of scope); the owner has
      since decided a destroyed staging takes all of its build with it
      (milestone 12);
    - accepted residual risk: a dead remover's DELETE executed by the
      registry more than one expiry interval late, after the same digest was
      pushed again; registry answers have a 20 s deadline on the clock;
    - QA's browser was blocked by AppArmor: pages were checked with curl;
      QA left `qa/copy-of-a` and `qa-hand-tag` in the stand's registry.

12. **Isolated stagings** (part 1 of 2; passed QA in run 1, 18/18). Builds
    reused only within one staging incarnation (its name from a create to its
    destroy); builds, bundles, sweep records and the registry repository per
    incarnation; destroy and expiry remove the incarnation's images, asset
    manifests with their tags, the blobs it pushed (unlinked in its own
    repository), build entries and bundles, on the next reconciler pass;
    recovery of an interrupted removal; recreation under the same name;
    live and pending artifacts, foreign registry content and the shared
    builder cache untouched. CI run by the architect at `677a19f`: 324 tests
    in 32 s. Learned:
    - unlinked blobs answer 404 in their repository, but the registry keeps
      their bytes: milestone 13;
    - left behind, accepted: the Store's hidden deletion markers under
      `builds/` and `bundles/` (they keep generations from repeating), empty
      registry repositories, some sweep records; a crash between deleting a
      removal record and writing its line can lose that line (later passes
      still finish the removal); recovery after a crash waits for the
      claim to expire;
    - the loop again ran Cargo directly, not `./scripts/ci.sh` (its
      per-test watchdog unexercised there; green when run after).

13. **Isolated stagings** (part 2 of 2; passed QA in run 1, 19/19). The
    registry's stored bytes of a removed incarnation are freed: a push
    records its manifest's digest apart from its blobs; a removal owes every
    digest of its blob record to the instance's reclamation record before
    the record goes; a step after the sweep in every reconciler pass (`serve`
    and `sandcastle reconcile`) claims the owed digests as its batch, asks
    the `Registry` which are eligible (data stored, no `link` in any
    repository's `_layers` or `_manifests`) and, when some are, holds the
    registry through one conditional Store record (holder, batch, what was
    eligible with its bytes, a counter raised before the stop), frees them
    and retires only its batch. On the local adapter the collector's script
    runs in a container of the registry's own image and volumes: read-only
    to check while the registry runs; to delete, under the instance's
    registry gate, the registry stopped, then started and probed; never
    `registry garbage-collect`. A run that failed or whose holder died is
    resumed through its end by the first pass that sees it, reporting what
    was eligible at its start. Its lines (start, freed blobs and bytes, end,
    a named failure) are written as they happen. Executions dispatch no
    registry call while a hold exists and repeat whole a call a reclamation
    cut; the wait counts in no deadline. `stack-up` prints the blob command
    and the byte count of the blob data, and starts a stopped registry only
    holding the gate. Learned:
    - a digest whose links cannot be read stays owed and is named on every
      pass until it can; a copy of an artifact in another repository keeps
      its data, as the link rule wants;
    - a reclamation stops the registry for a few seconds (pulls fail then);
      a failed one keeps its hold, so the registry may stay stopped until
      the next pass; a live `stack-up` gate defers it to the next pass;
    - QA did not provoke a failed reclamation: its retry is held by tests
      only. QA saw stale `serve` PID details after a restart, MCP sessions
      lost when `serve` restarts (a client initializes again) and one
      `wait_staging` hang it could not reproduce: watched, not planned;
    - the loop again did not run `./scripts/ci.sh`; run by the architect
      at `30392e6`: 363 tests in 34 s, inside the 300 s budget.

14. **Sandcastle's own tokens, headless** (passed QA in run 1, 14/14). Token
    exchange (RFC 8693) of a GitHub token at `POST /oauth/token`, issued only
    to an account in `allow` (the GitHub token only identifies the account,
    never stored, logged or echoed); signed HS256 JWTs of one hour on the
    injected clock, issuer and audience the config's `public_url` (required
    by all three commands); a persistent random key in the data directory;
    Protected Resource Metadata and Authorization Server Metadata; a 401
    `WWW-Authenticate` challenge on `/mcp`; `allow` re-checked on every call;
    the static tokens of the config gone. `stack-up` prints the instance URL,
    a Sandcastle token got by exchange, the fake GitHub's tokens of an allowed
    and a not-allowed demo account and a ready exchange command. CI run by
    the architect at `61adc5e`: 379 tests in 33 s, green. Learned:
    - no key rotation and no revocation of a single token (the owner agrees);
      one `serve` per data directory, so two first starts could disagree on
      the key; a GitHub outage at exchange answers 503
      `temporarily_unavailable`, a repeated parameter `invalid_request`;
    - the metadata advertises no response types yet: the browser flow
      (milestone 15) adds `code`, PKCE and the authorization endpoint;
    - a repeated `stack-up` prints the saved token, which may have expired;
      the printed exchange command gets a fresh one;
    - the loop again ran raw Cargo checks, not `./scripts/ci.sh`.

## Ahead

Forecast on 2026-12-05: about ten milestones (15 to 24), more if some split.

15. The browser flow: `/authorize` with PKCE through the GitHub user
    authorization (the fake GitHub's on the stand), clients by Client ID
    Metadata Documents or pre-registered in the config, refresh tokens.
16. REST over the core operations with structured error codes and
    `Idempotency-Key`; the optional password on output links, disabled by
    default.
17. The CLI over REST: the commands of §6.4 so far built, `login` (browser
    flow with a loopback redirect, or `--github-token`), tokens kept per
    instance, `SANDCASTLE_TOKEN`.
18. Trust and approvals: component digests, service modules (`../svc/<name>`)
    in the bundle, `awaiting_approval`, `approve`, config from the control
    repository with `approve-config`, `validate`; approvers and their test
    token on the stand; IaC binary versions downloaded with checksum
    verification (§9.2).
19. Ambiguous outcomes: `needs_attention` for a resource created but not in
    state (with the import command), cleared by an approver's command;
    `unlock`; the start-count gap of a double crash (milestone 6).
20. GitHub App: comments, mirroring, basis resolution, refusals (bot, edit,
    fork), the watermark against redelivered old commands, webhook redelivery;
    TLS for the real GitHub.
21. MCP skills extension and the `use-sandcastle` / `adopt-sandcastle` skills.
22. Google Cloud adapter, `bootstrap/gcp` and the example stack (signing key
    in the secret store); contract tests against the project `fixmate-r0`.
    To settle: a remote build (Cloud Build) that outlives its execution and
    ends after its staging was removed must not leave an image or artifact
    of it.
23. Long-lived infrastructure roots (§14).
24. Release pipeline (binaries, multi-arch image), documentation complete, the
    first `v*` release and scenario 6. Open: the owner's go-ahead for the tag.
