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
[map of the documents](system/overview.md#the-documents).

## Owner's decisions

- 2026-12-04: masking secrets in logs and tool output is a nice-to-have, not
  required; plan it when it is cheap, not before the features of the goal.
- 2026-12-04: once a staging is destroyed, its logs and run history may be
  wiped. Keeping them (as now) is allowed too.
- 2026-12-04: links to full output are capability URLs; an optional simple
  password check on them, disabled by default, is wanted if easy.
- 2026-12-04: the Google Cloud project `fixmate-r0` may be used for
  experiments and the paid contract tests through `gcloud`.
- 2026-12-05: OAuth 2.1 tokens for MCP and REST (§11.2) are mandatory; only
  the password on links to full output is optional (disabled by default).
- 2026-12-05: nothing is shared between stagings: each staging is autonomous
  and isolated, and reuses builds only of its own (across its updates). This
  replaces the cross-staging reuse of §9.3 and §6.6 (`from` another staging).
- 2026-12-05: a destroyed staging takes with it everything of its build:
  images, asset artifacts (the registry's stored blobs included), build index
  entries and bundles. Its events and logs may stay.
- 2026-12-05: the builder's layer cache (BuildKit) stays shared: isolation
  is of a staging's artifacts and resources. Removal on the next reconciler
  pass after destroy or expiry is soon enough.
- 2026-12-05: release tags carry the prefix `v`; every choice the runs
  reported to the owner up to that day stands.
- 2026-12-05: every note to the owner gives a forecast of how many
  milestones remain (rough; it may change).
- 2026-12-05: Sandcastle's tokens need no revocation of a single token and no
  scopes for now: a token lives its hour, and access ends by removing the
  account from `allow`, checked on every call. A token exchange by an account
  not in `allow` gets an OAuth error, not a token.
- 2026-12-06: the agents' choices of milestone 20 (trust, below) are
  confirmed. The program runs on without asking the owner (about ten hours
  from then): the architect decides what is open and notes each pick over
  its judgment in its note; questions wait for the owner's return.

## Done

1. Skeleton: workspace, `scripts/ci.sh` with its budget, fake GitHub,
   `stack-up`/`stack-down`, MCP create/get/wait of one service — passed QA.
2. Destroy, two services, TTL expiry, `list_stagings` — passed QA.
3. Failures over MCP: migrations, events log, full output links, excerpts —
   did not pass (live expiry unseen), closed by 4.
4. Update and supersession, destroy while converging, parallel stagings,
   the staging limit, live expiry on the stand — passed QA.
5. Receipts and request ids, resumed at startup; `stack-up` restarts a dead
   `serve` — passed QA.
6. Execution recovery: leases, reconciler, three starts per seq, lock
   release, fault injection — passed QA.
7. Builds by key: build index with claims, images pinned by ID, reuse,
   recovery of a lost build — passed QA in run 2.
8. Bundles: every apply stored and replayed from the Store; destroy and
   expiry fetch nothing from GitHub — passed QA.
9. The sweeper of images, build entries and bundles — passed QA.
10. Asset bundles as OCI artifacts in the stand's registry — passed QA in
    run 2.
11. Sweeping asset artifacts — passed QA.
12. Isolated stagings part 1: artifacts per incarnation, removed after
    destroy or expiry — passed QA.
13. Isolated stagings part 2: the registry's stored bytes reclaimed — passed
    QA.
14. Sandcastle's own tokens by token exchange, metadata, 401 challenge —
    passed QA.
15. The browser flow part 1: pre-registered clients, consent, GitHub App
    upstream through the fake, single-use PKCE codes, the stand's demo flow
    — passed QA (25/25). Client ID Metadata Documents and refresh tokens
    left out: milestone 16.
16. The browser flow part 2: Client ID Metadata Document clients, rotating
    refresh tokens in the Store — passed QA (22/22), issue #60.
17. REST over the six staging operations, structured errors,
    `Idempotency-Key`, the optional link password — passed QA (28/28),
    issue #61.
18. The CLI over REST: `login` (browser flow with a loopback redirect, or
    `--github-token`), tokens per instance, the staging commands — passed QA
    (39/39), issue #62.
19. Trust of the stack, approvals — cancelled with no result, nothing
    merged; re-planned smaller as 20 (the local module closure moved to 21).
20. Trust of the stack's directory: `trust/<digest>` records,
    `awaiting_approval` with its `approval` block on every surface,
    approvers in `SANDCASTLE_APPROVERS`, `approve` over REST and the CLI
    (never MCP), the restart of waiting stagings on the same seq; the
    stand's approver, `diff_url` page and stack change — passed QA (25/25),
    issue #64.
21. The stack's local module closure in its component (digest, the
    approval's `directories`, escapes and remote sources refused at
    `trust`), only the closure's files in a bundle — passed QA (11/11),
    issue #65.
22. Service modules as components: `module` per service, read at the
    service's ref, called by the stack as `../svc/<name>`, approved and
    bundled; the remote-module message repaired — passed QA (13/13), issue
    #66.
23. Remote modules from repositories the config's `repos` lists, pinned to
    a commit, in the calling component's digest, approval and bundle; offline
    destroy and expiry — passed QA (25/25), issue #67.
24. Offline `sandcastle validate` (config, trust rules, stack contract over
    local checkouts, every problem in one run); `repos` binds the stack's
    and services' repositories — passed QA (17/17), issue #69.
25. The config in the control repository (`config/current`), pending until
    an approver's `approve-config` over REST or the CLI, split from the
    instance's install-time settings — passed QA.
26. First part: the OpenTofu version the config names (§9.2): the shipped
    `tofu` when the config names none or its version, else downloaded from
    the release source (instance setting `iac_releases`, OpenTofu's GitHub
    releases by default), verified against the published SHA-256 and kept
    by its executable's checksum; the checksum in the bundle and exactly
    that executable for replay, destroy and expiry; the step `iac`, the
    events `iac_downloaded` and `iac_reused`; the config's `iac` checked
    offline; the intermittent IaC approval test repaired — passed QA
    (17/17), issue #71. Terraform left out: milestone 27.
27. Terraform from HashiCorp's releases (setting `terraform_releases`),
    downloaded, verified and kept as OpenTofu is; trust, bundles and offline
    validation following the binary's files; a private provider cache per
    Terraform execution; deployed, updated, destroyed and expired on the
    stand — passed QA (19/19), issue #72.
28. Ambiguous outcomes, the foreign lock part: an unknown writer's lock
    ends the seq in `needs_attention` (`attention.lock`), cleared by an
    approver's `unlock`, update or destroy; never expired, keeps its slot —
    passed QA (16/16; the older stand walks only partly re-run), issue #73.
    Resources outside the state left out: milestone 29; the double-crash
    gap: milestone 30.
29. Labelled containers outside the IaC state: create, update and replay
    stop in `needs_attention` (`outside_state`) with the import command on
    every surface and in events; import or removal and an approver's update
    recover — passed QA (32/32, the older stand walks re-run), issue #74.
30. The double-crash gap of the three-start count: a launch begins when the
    executor durably marks it before the spawn (`LocalExecutor`: an empty
    `launches/<key>`, synced with its directory entries, the id renamed
    over it after the spawn);
    `Executor::launched` tells an execution, a lost launch and one never
    begun; a lost start counts as a dead one and is logged `lost_start`;
    a launcher dead before the mark gets the same start again, uncounted.
    `FakeExecutor` keeps the mark, the child and the id record apart — passed
    QA (12/12; the window itself held by tests only), issue #75.
31. First part: `sandcastle status [name]` and `sandcastle list` by comment
    on the stand's fake GitHub ([github](github.md)): signed `issue_comment`
    deliveries; edits, bots, other senders, pull requests, authors outside
    `allow` or without write access (the collaborator permission) ignored,
    nothing recorded; one reply per comment, recorded first
    (`replies/<comment id>`, surface `comment`) and posted by `serve`, at
    once or by its pass; the fake's issue pages, demo bot, permissions and
    the switch of Sandcastle's comment writes — passed QA (13/13), issue
    #76. `create` and `destroy` by comment, a reply edited in place: 32.
32. `create` (and update) and `destroy` by comment on an issue of the
    stand's fake GitHub, the issue as basis and binding (`bound_elsewhere`),
    one reply edited in place by `serve`'s pass until its seq's result;
    recovery of lost posts and edits, the same delivery again — passed QA
    (25/25), issue #77. Its planned sequel (an ended reply turned
    `superseded` by a later seq) was dropped as not in the goal: the
    owner's to ask for.

## What still holds

- Only `root`: one repository. The loop and its reviews tend to run raw
  Cargo, not `./scripts/ci.sh` (so its per-test watchdog and budgets go
  unexercised, and a failing test binary hides the ones after it); the
  architect runs it at merge (on 2026-12-07 after 32: 691 tests, 21 s of tests, green; budget 300 s). A task says so: the full CI is `./scripts/ci.sh`.
- A cold build needs a C toolchain (rustls uses AWS-LC). Cold CI on a fresh
  GitHub runner is unverified.
- reqwest has rustls through feature unification with `oci-client`; the
  only HTTPS calls to a real service are the downloads of an IaC binary from
  OpenTofu's GitHub releases or HashiCorp's (`HttpFetch`, a GET following
  redirects), and they run only on the stand (`demo/README.md`, "The IaC binary on the
  stand"): `ci` replaces the fetch with a double. GitHub's API and a
  client's metadata document over HTTPS are still unexercised.
- The intermittent failure of
  `trust::an_execution_whose_wait_lands_after_an_approval_goes_on_by_itself`
  (about one `ci` in 35, staging `bb` failed at `probe`): the tests' driver
  (`Harness::driven`) moved the `ManualClock` again as soon as any sleeper
  ended later than now, so on a pre-empted thread it moved a probe's
  timeout past its end between the sleep's registration and its first read
  of the time, and the timeout won over an answer already there. Repaired
  in `ManualClock`: each sleeper records the time it last read, and
  `until_sleeping` waits until every sleeper has seen the current time
  (`clock::tests::the_clock_moves_again_only_once_its_sleeper_has_seen_the_time`
  replays that order on one thread).
- QA's browser is headless Chromium; it was blocked by AppArmor once and
  could not start for missing host libraries in 31: pages were checked over
  HTTP, their look and buttons unseen. Session machines have been replaced
  mid-run without Git or the locale configured.
- The stand (`stack-up` of `t3.json`) runs with `SANDCASTLE_TTL=2m
  SANDCASTLE_EXPIRY_INTERVAL=30s SANDCASTLE_STAGINGS=3`; a running stand
  keeps its values. A task that needs QA to see expiry says so.
- Published ports are reached as `host.docker.internal`
  (`SANDCASTLE_PUBLISH_HOST` overrides).
- Errors over MCP are a code prefixed to the message text (`OpError` codes of
  `sandcastle-core::ops`); over REST they are JSON `{code, message}` under
  the HTTP status of [REST's one table](rest.md#errors). A refusal carries no request
  id. Only a `create` by comment gives a staging a basis (32); MCP,
  REST and the CLI in 34. A `#<PR>` ref (`svc=#N`) resolves at admission
  to the PR's head on every surface (33). GitHub is now written to: `serve` posts reply comments with the
  bot's token (31, first part), beside reading contents, users, the OAuth
  flow and collaborator permissions. Only `serve` publishes replies (one
  `serve` per Store); `sandcastle reconcile` publishing them too (§7.5's
  on-demand pass), with a claim on a reply across processes: 37.
- Links to full output are capability URLs; an optional link password (one
  per instance, HTTP Basic, any user name) guards them when set. No
  per-user passwords.
- One live `serve` per Store and data directory is assumed (receipts, the
  signing key's first start) until leases cover them.
- A start lost with its launcher (30), agents' choice open to the owner,
  counts from the executor's mark on:
  a launcher killed between the mark and the spawn costs its seq a start
  that never ran. The double-crash window cannot be reached on the
  stand (no fault points); `recovery.rs` and `LocalExecutor`'s unit tests
  hold it.
- A local build dies with its execution; recovery rebuilds it.
- Trust (§11.1) covers the stack's local module closure, and a bundle holds
  only its files (21), and remote modules pinned to a commit of a
  repository the config's `repos` lists, from GitHub only, in the calling
  component (23). A remote source in a test file's `run` block is refused
  (an override cannot redirect it). The config's `repos` binds the stack's
  and every service's own repository too: a config that leaves one out has
  a problem, and a config with problems is not approved. `sandcastle
  validate` checks a config and checkouts of the stack's and the module
  services' repositories offline (the config, the trust rules, the stack
  contract), every problem in one run (24); remote modules' contents and
  commits, provider locks and anything else needing the network are not
  checked. A service's `module` (22) is a
  component of its own beside the stack's. Without a basis the stack
  follows its default branch, and no surface names the stack's ref: on the
  stand only its fake GitHub can change what the stack is
  (`SANDCASTLE_STACK_CHANGE`). No revocation of trust, and a trust record
  is never removed. `diff_url` links the component's content at its
  commit, not a diff against approved content (36). Approvals only over
  REST and the CLI (by comment: 36). The trust records share the Store with
  everything else; the app-only trust area is 39.
- Trust (20), agents' choices, confirmed by the owner (2026-12-06): the component's digest is
  SHA-256 over JSON of its role and its files' paths (relative to the
  entry directory) and contents, not their exec bits; the approval id is
  the first 16 hex of SHA-256 over the JSON array of the untrusted
  components' digests; the check fetches the stack before any build (the
  bundle is made from that fetch), and a stack that cannot be fetched fails
  the seq at the step `trust`; the events `awaiting_approval` (id and
  components, before the terminal write) and `trusted` (the seq goes on);
  a restart by an approval is a new execution launched as `approval <id>
  by <login>`, counted as start 1 of its seq; `wait` exits 1 on
  `awaiting_approval`; the approvers' variable is read once at `serve`'s
  start; every reconciler pass also restarts a staging waiting on content
  now all trusted (an approval whose `serve` died between its trust
  records and its restarts), naming the pass as its launcher, before it
  checks expiry (a staging past its TTL is restarted, then expired); an
  approval id presented again once nothing waits on it is refused as
  stale; the stand's lock file pins the Docker provider at 3.9.0.
- The closure (21), agents' choices, open to the owner: the calls are read
  with the `hcl-rs` crate (HCL) and `serde_json` into a value that keeps
  a repeated member (JSON, every object or array form); the files read
  are those the config's binary selects (27): under OpenTofu, those
  OpenTofu 1.13's `dirFiles` selects (hidden files and editors' backups
  ignored; a `.tf…` file skipped beside its `.tofu…` form, test files
  too; an override known by its name without the extension), while the
  digest and the bundle hold every regular file of the closure's
  directories, a shadowed `.tf` included; under Terraform, every `.tf…`
  file under the same ignore rules gives the calls, and only `.tofu`,
  `.tofu.json`, `.tofutest.hcl` and `.tofutest.json` files are left out
  of the digest and the bundle; a
  `source` given twice in one block is refused; a `source` holding `${`
  or `%{` is refused in HCL too, even escaped (`$${`); a local source is
  one starting `./` or `../` once each `\` is read as `/` (OpenTofu's
  normalization; the edge keeps the source as written), anything else is
  remote; a directory reached through a symbolic link is refused as naming
  no directory of the repository; the digest is SHA-256 over JSON of the
  role, the files (repository paths, contents as hex) and the sorted,
  deduplicated edges; a module's file is named in a message with the
  first call (breadth first) that reached its directory; module
  directories' own test files are not read. The stand's notice module
  serves its page with the stack's busybox image (passed in as a variable).
- Service modules (22), agents' choices, open to the owner: the stack's
  edge of `../svc/<name>` reaches `service:<name>` in its digest; a
  service's component lists its `path` as the module path normalized
  (`./deploy/` is `deploy`); a module service's name must be one path
  component without `/` or `\`, `.` or `..`, checked at `trust` (not when
  the config is read); a file of the stack's closure at
  `<parent>/svc` itself is refused as well as one at or under
  `<parent>/svc/<name>`; the trust check fetches each module service's
  repository on its own (the build fetches it again); the bundle keeps
  the modules under the first free of `sandcastle-modules`,
  `sandcastle-modules-2`, … and a stack at the root under `stack/`; the
  link is relative; the stand's module service is `web` (`deploy/`,
  `urls.web_module`), its code-only ref `feature`; `stack-change` takes
  its repository and ref in either order, and moves the line it rewrites
  to the end of the file.
- Remote modules (23), agents' choices, open to the owner (with the refusal
  in test files' `run` blocks above): the approval
  lists them per component as `remote_modules: [{repo, commit, path,
  diff_url}]`, one entry per directory reached; the digest's JSON gains
  `remotes: [{repo, commit, files}]`; a pin is lowercased; a source of the
  GitHub form with an invalid owner or name (`github.com/demo`) is refused as
  not accepted; the bundle keeps the copies under the first free of
  `sandcastle-remote`, `sandcastle-remote-2`, … and Sandcastle's override
  file is `sandcastle_override.tf.json`, or `<last override's
  stem>_sandcastle_override.tf.json` when one sorts after it, the same step
  repeated while an approved directory has that name; the fake
  GitHub derives a ref from the one its file `.base` names (a ref holds only
  the files it changes; the existing refs stay whole); the stand's remote
  module `banner` declares only an output, and `demo/infra`'s
  `modules/notice` calls it and shows its text through an override of its
  `local.text`.
- QA (20, 21): `stack-up` prints the approver's variables, not the
  approver's login and approve command lines (those are in its header and
  `demo/README.md`). The stand's two-minute TTL can expire a staging while it
  waits for approval: an approval walk is time-sensitive. A failed seq
  stays live and holds its slot of `limits.stagings` until destroyed or
  expired. A bundle's digest differs between stagings of the same content
  (its inputs name the staging). The IaC test double differs from OpenTofu
  for `\` in sources and ignored files, and collapses a `module` key
  repeated in one JSON object: the closure's unit tests hold those.
- Milestone 23's first attempt (issue #67) was cancelled with nothing merged:
  its coder's prompt passed 120,000 characters, `docs/system/overview.md`
  (in every prompt) being 72,000 of them. Keep `overview.md` the map and the
  glossary only; stand fixtures differ by a file, not by a copied tree.
- A milestone that changes what every create goes through (trust does) makes
  every existing test and stand walk that creates a staging meet it: plan
  that churn into the milestone, it is not free.
- Accepted leaks and residual risks of removal: Store tombstones, sweep
  records of hand-moved tags, empty registry repositories, a removal line
  lost on a crash, Docker removing a tag by name, a dead remover's late
  registry DELETE. A reclamation stops the stand's registry for seconds; a
  failed one may keep it stopped until the next pass.
- MCP sessions are lost when `serve` restarts (clients initialize again);
  one unreproduced `wait_staging` hang: watched.
- Tokens: HS256, one hour, no key rotation, no single-token revocation, no
  scopes; `allow` re-checked on every call. Refresh tokens (30 days, rotated
  on use, kept in the Store as a hash) have no revocation of a family when a
  used one is presented again, no absolute session lifetime, and expired
  ones never presented stay in the Store. Pending authorizations and codes
  live in `serve`'s memory: a restart loses them. A client's metadata
  document is fetched at every `/authorize`, uncached, from any address its
  URL resolves to (no filtering of private addresses). The consent page
  shows a document's host without its port. A repeated
  `stack-up` prints its saved token, which may have expired.
- The CLI (18): the surface `cli` is a declared mark (`Sandcastle-Surface:
  cli`), attribution and not authority: any REST caller may send it. Two
  CLI processes renewing one stored token at once both present the same
  refresh token: one rotation wins, the other is refused (`invalid_grant`)
  and says to log in again; the file is replaced whole, so it is never torn.
  The CLI's `https` to an instance is unexercised (tests and the stand use
  plain `http` on loopback). When GitHub fails during the browser login,
  `login` fails as it should but the browser's loopback page gets an empty
  answer: fix with real GitHub (37). Agents' choices, open to the
  owner: loopback is
  an address literal (`127.0.0.0/8`, `[::1]`), not the name `localhost`;
  the CLI uses no proxy; a stored token with a refresh token is renewed 60 s
  before its expiry, one without is used up to its expiry;
  the token directory's variable is `SANDCASTLE_TOKEN_DIR`, its files are
  named by the SHA-256 of the instance URL; the mark is the header
  `Sandcastle-Surface`; the built-in client id is `sandcastle-cli` with the
  callback path `/callback`; `login` opens no browser and waits for its
  redirect without a time limit; a command without any token says so
  before it reaches the instance.
- Validate (24), agents' choices, open to the owner: problems are stderr
  bullets with exit 1, success a stdout summary; config problems first,
  a missing checkout at its component, contract problems last, the
  repositories missing from `repos` in one diagnostic; extra checkouts are
  ignored; a service module is checked even when its service's name is
  invalid; the one directory walk (configured paths, local sources, pinned
  modules' paths) refuses symbolic links.
- The config (25), agents' choices, open to the owner: the pending config
  and the ids once pending share the one record `config/current` with the
  approved config, so an approval's check and promotion, and a pass's
  write, are each one conditional write (a pass writes only at the
  generation it read before the file, so a slower read never wins, and
  writes after every successful read, changed or not, so that even a pass
  that changes nothing fences the reads older than it); the
  control read times out after 30 s on the clock (`READ_DEADLINE`); the
  journal records the approved config each seq was admitted under, and
  every execution of the seq (a first start, a restart, a handoff to it)
  takes the seq's sources (the stack, `repos`, the services) from it, so
  pins and service definitions never come from two configs, and its
  runtime settings (`env`, `iac`) from the config current when the
  execution starts, read once before any step and kept across its
  handoffs to newer seqs;
  `no_config` is 409, and while nothing is approved any live token of the
  instance passes the staging routes' bearer check, to be refused
  `no_config`; `get`, `list`, `wait` and `logs` count as staging operations
  refused `no_config`, beside create and destroy; a pending config's
  problems are `validate`'s checks of the config alone (no checkouts, so
  neither the code's trust rules nor the stack contract); the tests' GitHub
  double does not count the control repository's reads in its call count;
  on the stand, `SANDCASTLE_UNAPPROVED=1` makes `stack-up` approve nothing
  (its `SANDCASTLE_TOKEN` empty), and `serve`'s log does not print the
  pass's config lines (`sandcastle reconcile` does); with no approved
  config the reconciler runs at the default 300 s interval (its first pass
  at start reads the control repository at once), so a pending config
  shows up to one pass late; the local adapter's settings (`cloud.local`)
  are the instance's.
- IaC binaries (26), agents' choices, open to the owner: the shipped binary
  is the first executable `tofu` on `serve`'s and `converge`'s `PATH` (a
  file without the execute permission passed over, as a launcher does),
  run by that path made absolute;
  a kept binary is the file `<data>/iac/<binary>/<version>/<checksum>`,
  written under another name and renamed there, so executions of separate
  processes need no lock (two downloading at once both download, and one
  copy stays), and a kept file whose bytes do not hash to its name is not
  run and never unlinked: the download renames the verified bytes over it,
  so an execution that read it damaged cannot remove the copy another one
  just verified; the sums file is fetched before the archive, so a missing
  release names the sums file's URL; each fetch is bounded at 120 s on the
  clock (`FETCH_BOUND`); the archive is the `.zip`, read by the product's
  own reader of its central directory (stored or deflated, through
  `flate2`), no zip crate added; a release whose executable is not a
  bundle's is neither kept nor run; with no shipped `tofu` found, a config
  with no `iac` fails at `iac`; a destroy resolves each bundle's binary in
  a step `iac` within its step `destroy`, and a staging with no bundle
  resolves none and reads no state (no bundle, no apply ever ran); the
  shipped binary logs no event; the release source is one setting per
  binary: `iac_releases`, a URL under which `v<version>/<file>` lies, as on
  OpenTofu's releases, and `terraform_releases`, under which
  `<version>/<file>` lies, as on HashiCorp's (27); downloads target Linux
  amd64 and arm64 and Darwin arm64 (not Darwin amd64); OpenTofu before 1.10
  shares the provider cache with no guard of its own; a download event
  names the archive's checksum, a bundle and `iac_reused` the executable's.
- Terraform (27), agents' choices, open to the owner: downloaded and kept as
  OpenTofu's are, never stood in for by the shipped `tofu` (a Terraform
  config at its version downloads Terraform); a bundle's binary names and
  drives its teardown and replay (events, messages, cache); each Terraform
  execution has its own provider cache, `<work>/plugins`, set over any
  inherited `TF_PLUGIN_CACHE_DIR`, while OpenTofu's stay on the shared
  `<data>/plugins`; the closure's files and calls are those the config's
  binary reads ([trust](trust.md#the-files-each-binary-reads)): under
  Terraform the `.tf…` files give the calls and `.tofu…` files are left
  out of the digest and the bundle, so content both read the same keeps
  its digest across a switch and other content needs a new approval; a
  reached directory left with no file is kept empty in the bundle. The
  stand offers the configs `terraform` (1.17.3), `terraform-missing`
  (0.0.1) and `terraform-tampered` (1.17.2), and the ref `tf-module` of
  `demo/infra`, whose `stack/calls.tf` calls `modules/tf-only` and whose
  `stack/calls.tofu` does not; `demo/README.md` walks them. The
  stand's lock file pins the Docker provider under both registries with one
  version and set of hashes (whether HashiCorp's registry serves the same
  hashes is seen only on the stand). An approval lists directories and
  `diff_url` links, not the files the binary selected (those are seen in
  the bundle): a file list is the owner's to ask for. QA ran on Linux arm64
  and did not inspect the concurrent executions' cache directories.
- Ambiguous outcomes (28, the foreign lock part), agents' choices, open to
  the owner: the block's field is `attention: {cause, lock: {id, holder}}`
  (`cause` `lock`, room for later causes beside `lock`); the local record is
  `<data>/state/<name>.lock`, JSON `{id, holder}`, its id 16 random hex, its
  holder the execution's id, guarded by `flock` of `<name>.guard` (kept
  after a destroy), its generation a SHA-256 of the file's device, inode,
  size and modification and change times (a delete and a re-create with the
  same content, inode and time within one tick of the file system's clock
  would repeat a generation; Sandcastle's own takes never repeat an id); a
  record that does not parse fails the step; the journal names the
  execution as `locker`; one dead-locker release is tried per hold, and a
  record found after a release that lost (its generation changed) is a
  foreign one; the REST route is `POST /v1/stagings/{name}/unlock/{lock}`,
  passing the bearer check as the approval routes do; the refusals
  `not_waiting_on_lock`, `wrong_lock` and `stale_lock` (409, beside
  `not_approver` 403 and `not_found` 404), and `approver_required` (409) for
  a non-approver's update or destroy; an `unlock` restart is start 1 of its
  seq, launched as `unlock <lock> by <login>`; a new command supersedes a seq
  in `needs_attention` (as one waiting for approval); the events
  `needs_attention`, `unlocked` and `lock_released`; the fault points
  `after-lock`, `mid-destroy` and `after-unlock`. A non-approver's refusal is decided from the journal before
  any ref is resolved, so after a lock removed by hand it still names the
  recorded lock (its wording repaired in 29).
- Resources outside the state (29), agents' choices, open to the owner: the
  check runs under the apply's lock within the step `apply` (its start and
  end events come before `needs_attention`), after the bundle's assets are
  pulled and before `apply_bundle`; a new apply's bundle it stops is
  stored and referenced by the journal (no pending), as a failed apply's
  is, so an approver's destroy runs from it once a container is imported
  with its command, a first create's included; the containers are listed with
  `docker ps --all --no-trunc --format '{{.ID}} {{.Names}}'`; a state file
  that is not JSON of format version 4 fails the step `apply`; `message`
  and `resources` appear only with `outside_state`; the import command is
  `init -input=false && import -input=false -state=… -var … '<address>'
  <id>`, each half run by `env` with the whole environment the apply's
  runs get (`TF_IN_AUTOMATION=1` and the plugin cache too) as `NAME=value`
  operands, so a name no shell assigns (`TF_VAR_external-port`) passes, a
  word left bare only when it holds nothing but `A-Za-z0-9_./=:,@%+-`
  (else single-quoted); a Terraform execution's own cache directory
  is made at the check, so the command finds it; a non-approver's refusal
  names each container by name and id; the recovery test stops at the
  existing `mid-apply`, the IaC double's `unrecorded` making the apply wait
  between a container's creation and its state write (no new fault point);
  the acceptance harness's IaC double reads its v4 state through
  `sandcastle-iac`'s own reader and import command (a dev-dependency), and
  `shlex` (already in the lock file) splits the command in its unit test.
  The stand's notice container is imported without its `upload`, so the
  update after the import may replace it.
- Commands by comment (31, first part), agents' choices, open to the owner
  (listed in issue #76's report, unanswered):
  a command is the first word `sandcastle` of the body's first line
  (leading whitespace aside), the rest of the body ignored; its record is
  `replies/<comment id>`, apart from `receipts/` (one per create or
  destroy), holding the reply's body computed when the command is taken;
  the webhook answers a command 202, an ignored or repeated delivery 204, a
  permission it cannot read 502 `github_unavailable`; GitHub's calls are
  bounded at 10 s on the clock; owed replies are posted after each pass of
  `serve`'s loop (every `limits.expiry_interval`), each found first among
  the issue's comments by its last line `<!-- sandcastle-reply: <id> -->`
  and its author, the bot account the settings name in `github.bot`
  (required with a bot token: the login cannot be asked of GitHub with an
  installation token), so that a post whose answer was lost is not
  repeated and another bot's comment never stands for the reply; a reply longer
  than 60 000 characters is cut. The fake GitHub refuses the bot's writes
  503 while switched (`/_stand/comment-writes`), its permission API knows
  only `demo/hello`, and its demo bot is `demo-bot[bot]`.
- Commands by comment (32, create and destroy), agents' choices, open to
  the owner: a comment's create or destroy is refused at the webhook,
  nothing admitted and no receipt written, for a word not `svc=ref`, an
  invalid name, a service the config lacks and a service given twice (a
  `#<PR>` ref no longer, since 33); anything else the core refuses is stored in the comment's
  receipt and is its reply's answer. The refusal of another issue is the
  new code `bound_elsewhere` (409 in REST's table, never answered over
  REST or MCP). A bound staging shows its basis also once destroyed (the
  binding ends with the destroy all the same). The reply's body is its
  quoted command and the seq's whole result block as YAML (no summary line);
  it is computed again by every pass of `serve`'s loop (each
  `limits.expiry_interval`, 30 s on the stand) and edited only when it
  changed; before each edit the pass lists the issue's comments (one read
  per owed edit) to settle an edit whose answer was lost. The journal keeps
  a commented seq's ended block in `kept` (and marks commented seqs in
  `commented`) until its reply took it. The receipts' `command` carries
  `basis`, so the same request id with another basis is another command:
  a comment whose id another surface used is refused `request_id_reused`.
  The first body of a reply whose seq its comment admitted is the block the
  admission wrote (handed back by the admission, not read again), and the
  execution the comment's admission launches starts after that body is
  recorded, so the first reply always shows `converging`, even when the
  reconciler's pass launched the seq first; a destroy by comment of a
  destroyed staging keeps that block in the journal's `answered` under the
  comment's id (one per comment) until its reply took it, and a lost
  receipt answer admits it again from there, destroying nothing. The walk of demo/README.md signs its repeated
  delivery with `openssl dgst -hmac` and reads replies with `jq`; the
  fake's replay of a stored delivery is `/_stand/deliveries/{comment_id}`.
- `#<PR>` refs (33), agents' choices, open to the owner: the form `#N`
  (`#[1-9][0-9]*`) names a PR in an explicit override only; any other
  override, and every default branch (one named `#3` too), is a branch or a
  SHA. A PR's head lives in a fork when GitHub's `head.repo` is null or is
  not `base.repo` (by id, else by full name in any case), refused with the
  new code `fork_pr` (422); a number of no PR (an issue's too) is the
  existing `unresolved_ref`. `list`'s entries carry each service's
  composition (`{requested, sha}`) on every surface. The stand's fake GitHub
  serves `demo/hello`'s PRs 3 (open), 4 (closed) and 5 (a fork's) and a push
  to 3's head (`/_stand/repos/demo/hello/pulls/3/push`), kept in its memory
  only: a restart of the stand forgets the pushes.
- Replies by comment, seen by QA (32): a reply lags `get` by about 30–45 s
  on the stand (one pass of `serve`'s loop) and may skip a state; the
  stand's TTL runs while a staging waits for approval, so an approval walk
  by comment may leave little time before expiry. A reply that ended
  `ready` still says `ready` after its staging was destroyed or expired
  (by the PRD: a reply shows its own run; `status` shows the present). QA read issue pages as HTML over HTTP (no browser).
- Resources outside the state (29), seen by QA, open to the owner: the
  update after an import replaced the notice container (new id), and the
  recovery counts as done once it is ready with nothing outside the state;
  the configured `env` values are printed in import commands, `attention`
  and events, visible to every account in `allow`, MCP agents included
  (masking: `env_secrets`, later); a failed `docker ps` fails the apply.
  The import command cannot carry an `env` key starting with `-` or holding
  `=`; `demo/README.md`'s IaC helper word-splits wrongly under zsh (bash
  works); an import with a downloaded binary, other resource types than
  `docker_container`, address inference and a check before a destroy are
  not built or not seen.
- IaC binaries (26), seen by QA: a `tofu` first on `PATH` that is a shim
  (mise's) has the shim's checksum recorded and run on replay, so the
  version it resolves to then is the shim's, not the bundle's; the stand's
  `tofu` is mise's. Piping `approve-config` into a closed pipe panics. The
  config walk of `demo/README.md` expects a fresh stand (its approval
  already there on a used one).
- The config (25), seen by QA: approving the current id again, or an empty
  id, answers with a confusing message: repair with approvals by comment
  (36). Neither config history, rollback, a diff against the current config
  nor a revocation of an approval exists.
- Seen by no QA yet: since 31, the separate stack-change and module-change
  approval walks (only one approval walked); REST's `internal` and `github` 5xx answers, an expired
  token on REST, a browser's own prompt for the link password (checked with
  curl), a bundle's materialised service-module link (its metadata only),
  a stack calling a service without a module on the stand (no ref for it). Check them when an environment allows.
- The demo templates `{name}` into the asset's build argument: reuse shows
  on an update or a same-name recreation only.

## Ahead

Forecast on 2026-12-07 (after 32): about nine milestones (33 to 41), more
if some split. The GitHub App's remaining part is cut in five.

33. `#<PR>` refs (`svc=#N`) on every surface, resolved at admission to the
    PR's head commit, fork PRs refused. The architect's pick (owner away):
    a PR resolves whatever its state (open, closed, merged).
34. Comments on pull requests, the PR as basis; composition from the basis
    (open PRs linked to it, a same-named branch); a basis given over MCP,
    REST and the CLI.
35. Mirroring a staging's status to a comment on its basis; `down` when the
    basis closes.
36. `approve`, `approve-config` and `unlock` by comment, a pending config
    announced by comment, diff links against approved content.
37. The watermark against redelivered old commands, redelivery of failed
    deliveries and publishing of replies by `sandcastle reconcile`, real
    GitHub over TLS (App JWT, installation tokens), the login page on a
    GitHub failure.
38. MCP skills extension and the two skills.
39. Google Cloud adapter, `bootstrap/gcp`, example stack, contract tests on
    `fixmate-r0`; the trust area writable by the app only (IAM). Open: a
    remote build ending after its staging's removal must leave nothing
    behind.
40. Long-lived infrastructure roots (§14).
41. Release pipeline, documentation complete, the first `v*` release and
    scenario 6. Open: the owner's go-ahead for the tag.
