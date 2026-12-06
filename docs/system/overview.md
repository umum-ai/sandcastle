# Overview

Sandcastle builds throwaway staging environments from chosen refs of several
GitHub repositories: it resolves each ref to a commit SHA, builds the images,
applies the adopter's OpenTofu stack, probes the URLs the stack declares and
reports the result block over MCP, REST and the CLI (later GitHub
comments). What
the product must be is `docs/PRD.md`; what is built and what comes next is
`docs/roadmap.md`.

- One repository, one Cargo workspace, one binary `sandcastle` (`serve`,
  `converge`, `reconcile` and the CLI, below). The crates are those of PRD §7.1; a crate is
  added when a milestone first needs it.
- The core (`sandcastle-core`) depends only on the provider traits of PRD §8
  and on an injected clock; an adapter (`sandcastle-local` now, `sandcastle-gcp`
  later) implements them.
- `serve` admits commands and records them in the Store; one `converge`
  execution per staging does the work (build, apply, probe) and records the
  terminal status. The latest admitted command wins: a staging has at most
  one execution at a time (the holder of its lease in the journal, taken by
  the execution and released in its terminal write), which reads the journal
  between steps and converges the newest seq; older ones end superseded.
  Different stagings converge in parallel, at most `limits.stagings` live.
- Trust of the stack and the services' modules (PRD §11.1, §7.3 step
  2). The stack is one component, role `stack`: its entry directory (`stack.path` in
  `stack.repo` at the SHA resolved at admission) with its local module
  closure, every directory that a `module` call's local source (`./…`,
  `../…`, resolved against the calling directory) names in the entry
  directory and, transitively, in the directories so reached. The calls
  are read from the OpenTofu files directly in each such directory
  (`*.tf`, `*.tofu` as HCL, `*.tf.json`, `*.tofu.json` as JSON) and, for
  the entry directory, from the test files `tofu init` reads
  (`*.tftest.hcl`, `*.tofutest.hcl` and their `.json` forms, in it and in
  its `tests/`), where a `module` block inside a `run` block is a call
  too: the files OpenTofu reads, no other (a `.tf…` file with the
  `.tofu…` file of the same name, a hidden file or an editor's backup is
  not read, as OpenTofu skips it). A local source's `\` is read as `/`,
  as OpenTofu reads it. A JSON file is read in every form HCL's JSON
  syntax allows (an object or an array at each level, a block type
  repeated in an object declaring the blocks of each); a form the reader
  does not recognise is refused, never skipped. Each `module`
  block with a `source` is an edge; a block in an override file
  (`override.*`, `*_override.*`, the name without its extension) may
  lack `source`, inheriting it, and one with a `source` is an edge as
  well (both sources stay in the closure). The
  component's files are every regular file under each of its directories
  (the entry directory's provider lock file included). Its digest is
  SHA-256 over the role, each file's path in the repository and contents,
  and the edges (calling directory, source as written, directory reached);
  nothing else of the repository enters it, so a change outside the
  closure leaves it trusted. The fetch fails the seq at the step `trust`
  for a closure that cannot be approved, its message naming the file by
  its path in the repository, the offending source when there is one,
  and, for a file of a module, the call that reached it: a local source
  that leaves the repository or names no directory of it; an OpenTofu
  file that cannot be read as one (with the parser's diagnostic); a
  `source` that is not a plain string (an expression, or a string holding
  a template sequence `${` or `%{`, in either syntax), or a `module` block
  outside an override file without one (saying so); and any other source
  (registry,
  git, URL: `<file>: <block> has the source "<source>": remote modules
  (registry, git, URL) are not supported yet; use a local source (./…,
  ../…).`).
  A service with `module: <path>` in the config has a component of its
  own, role `service`: the directory `<path>` of the service's
  repository at the commit the staging resolved for that service (the
  default branch, or the override's ref) with its local module closure
  in that repository, read and refused by the same rules, except that a
  service's module is never a root module, so no test file of it is read
  for calls (every file of its directories is still in its files). Its
  digest is the same SHA-256 with the role `service` and the paths in the
  service's repository: never the commit, so the same module content at
  another ref is still trusted. A service's refusal names the service
  and its repository first (`the service web (demo/web): …`), then the
  file and the source, or the path: a module path that is absolute,
  leaves the repository or names no directory of it; and before anything
  is fetched, a module service whose name is not one normal path
  component. The stack calls a service's module by the literal source
  `../svc/<name>` in a file of its entry directory: that call is an edge
  as written (reaching `service:<name>`), does not reach into the stack
  repository (its own `svc/<name>/…` is not read, digested or bundled for
  it), and fails at `trust`, naming the file and the source, when no
  service of that name exists or that service has no `module`. Any other
  spelling resolves as before (`./../svc/helper` is the stack
  repository's own directory); a stack at the repository's root may make
  that literal call although it leaves the repository, every other
  source leaving it stays refused. The place `<parent of the stack's
  path>/svc/<name>` of each module service is that service's alone: a
  file of the stack's closure at or under it (or at `<parent>/svc`)
  fails the seq at `trust` naming the file and the place. A component is
  trusted when the Store has
  `trust/<digest>` (the component, its role, the approval and its
  approver); no shortcut by branch. Trust records outlive a restart of `serve`, and no
  sweep, removal or expiry deletes one. An execution of a create or update
  fetches the stack, then each module service in name order, before
  anything else (the bundle is made from those fetches) and checks every
  component: any untrusted, it builds, applies and probes nothing
  and ends the seq at `awaiting_approval`, releasing its lease in the same
  write; the block then carries `approval: {id, components: [{repo, path,
  directories: [{path, diff_url}]}]}` (else `approval: null`; `path` is
  the entry directory, `directories` every directory of the closure, the
  entry directory included, sorted by path, each in its own repository
  at its own commit: the stack first, then the module services by name,
  each untrusted one listed), the id 16 hex of the SHA-256 of
  the pending manifest (the untrusted components' digests), so stagings
  waiting on the same content share it, and `diff_url`
  `<github.web>/<owner>/<repo>/tree/<sha>/<path>` (each segment
  percent-encoded). The events log records `awaiting_approval` with the id
  and components, then `finished`; a stack that cannot be fetched fails
  the seq at the step `trust`. Destroy and expiry skip the check (they run
  the recorded bundles), and so does the replay of a dead apply's pending
  bundle. `list` entries carry the block's `approval`. A waiting seq ends
  a `wait` at once; it is live (it holds its slot of `limits.stagings` and
  is listed), is not restarted by the reconciler while its content is
  untrusted, expires by its TTL, can
  be destroyed, and a newer command supersedes it as it does a converging
  seq (`wait` on it then answers `superseded`), the newer seq checked
  again. An approval (REST and the CLI only, below) records trust of every
  component of the manifest, each with its role, first, then turns every staging waiting on
  components now all trusted back to converging on the same seq (event
  `trusted`) and launches its execution (`approval <id> by <login>`), so a
  new `wait` on that seq follows it to its end. An execution that wrote
  its wait reads trust once more after that write and goes on itself
  (`trusted`) when its components are trusted by then; the journal's
  compare-and-swap lets one of the two restarts win. Every reconciler pass
  does the approval's restart too, for each staging waiting on components
  now all trusted, so an approval whose `serve` died after its trust
  records leaves none waiting (`sandcastle reconcile` prints `<name> seq
  <seq>: its content is trusted now`).
- Callers of `/mcp` and of REST under `/v1` authenticate with Sandcastle's own access
  tokens only (PRD §11.2): signed JWTs of one hour on the injected clock,
  whose issuer and audience are the instance's public URL (a key of the
  config). A caller gets one in one of two ways, each issuing only to an
  account in `allow`. Headless: by exchanging a GitHub token at `POST
  /oauth/token` (RFC 8693 token exchange): the instance asks the configured
  GitHub which account the token names; the GitHub token serves only that
  question and is never stored, logged or echoed. In a browser: by the OAuth
  2.1 authorization code flow with PKCE (S256 only) of a public client,
  identified by a Client ID Metadata Document or pre-registered. A client
  id that starts with `https://` or `http://` is the URL of the client's
  document (even where `clients` lists the same string); `http://` only
  where the config's `allow_http_client_ids` is true. Sandcastle fetches it
  at `/authorize` through the `Documents` port (its adapter follows no
  redirect and stops reading past 64 KiB) within 5 s on the injected clock,
  body included, and uses it only when it is JSON, its `client_id` is the
  URL exactly, its `redirect_uris` hold the requested redirect URI exactly,
  and it is a public client (no `client_secret`, and
  `token_endpoint_auth_method` `none`). The CLI's client id,
  `sandcastle-cli`, is built into every instance (section CLI, below:
  its loopback callback on any port). Any other client id, one with a
  colon such as `urn:…` included, is looked up in the config's `clients`
  (id, name, exact redirect URIs); one not there is unknown. `GET
  /authorize` shows Sandcastle's own error page, never a redirect, for an
  unknown client, an unregistered redirect URI, a scheme not allowed, a
  document that cannot be fetched in time or fails a check; other errors of
  the request go to the
  redirect URI as OAuth errors with the client's `state`; a valid request
  gets Sandcastle's consent page (the client's name, the host of a
  document client's URL beside it, a document's `client_name` or else its
  URL, and the redirect URI's host; framing refused), bound to the browser by an `HttpOnly`,
  `SameSite=Lax` cookie (`Secure` with an `https` URL). Approval sends the
  browser to the GitHub App's user authorization (`github.web`,
  `github.client_id`) with a PKCE and a state of Sandcastle's own; the
  callback `/oauth/callback` exchanges GitHub's code with the App's client
  secret (a secret of the adapter's secret area, never in the config or
  `serve`'s environment), asks GitHub's `/user` for the account and drops
  every GitHub code and token. An allowed account goes back to the client
  with a single-use code of five minutes on the injected clock, bound to
  the client, redirect URI, challenge and account; a decline (at Sandcastle
  or at GitHub) or an account out of `allow` gets `access_denied`, a GitHub
  failure `temporarily_unavailable`, never a code. Pending authorizations
  (ten minutes, used once by the consent and once by the callback) and
  codes live in `serve`'s memory: a restart loses them. `POST /oauth/token`
  with `grant_type=authorization_code` redeems a code on its first
  presentation, whatever its outcome (so concurrent ones give one token),
  and answers `invalid_grant` for any mismatch, a verifier that is wrong or
  not of RFC 7636's form, an expired or used code. Pending authorizations,
  codes and refresh tokens of a document client are bound to its URL as
  their client id. A redeemed code gives an access token and a refresh
  token (a token exchange gives none). `grant_type=refresh_token` with the
  same `client_id` uses the presented refresh token up and returns a new
  access token of one hour and a new refresh token; a refresh token lives
  30 days from its own issue on the injected clock. Refresh tokens are kept
  in the Store (`refresh/<SHA-256 of the token>`, base64url; the record
  holds the client, the account and the expiry, never the token), so they
  outlive a restart of `serve`; using one up is the delete of its record
  conditional on the generation read, so of two presentations at once one
  wins. `invalid_grant` answers a refresh token that is unknown, expired or
  used, presented by another client, or whose account is out of `allow` at
  the refresh; a refused presentation does not use the token up (once its
  account is back in `allow`, or its own client presents it, it works),
  and an expired record is dropped when presented. `scope` and `resource`
  are ignored: a token's audience is always the instance. `allow` is
  checked again at issue and on every call, so removing an account refuses
  its unexpired tokens. A missing or refused token gets 401 with a
  `WWW-Authenticate: Bearer` challenge pointing at the Protected Resource
  Metadata (RFC 9728); the Authorization Server Metadata (RFC 8414) names
  the authorization and token endpoints, response type `code`, PKCE `S256`,
  the grants `authorization_code`, `refresh_token` and the token exchange,
  client auth `none`, `client_id_metadata_document_supported: true`, and no
  registration endpoint. The signing key is made at the
  first start of `serve` and kept in the adapter's secret area (local: a
  file of the data directory readable only by its owner, as the App's
  client secret is), so tokens outlive a restart. `/v1/health`, the
  metadata and the links to full output need no token (a link needs the
  link password when the instance has one: below). The static tokens
  of the config are gone. A document is fetched at every `/authorize`,
  uncached; no revocation of a refresh token family, and no absolute
  session lifetime.
- Nothing is shared between stagings. A staging's incarnation is its name from
  a create to the destroy that ends it, named by the name and the seq of that
  create (the journal keeps seqs through a destroy, so a name created again is
  a new incarnation). Everything a build makes or the staging applies belongs
  to one incarnation and is reused only by it: its `builds/` entries, the
  image tags issued for its builds, its asset artifacts (in a registry
  repository of its own) and its `bundles/`. Another staging, or the same
  name created again, never hits them, even with identical inputs, and its
  removal never reaches what another incarnation made: an image ID two
  incarnations built alike goes only with its last tag, and a blob two
  artifacts share stays in the other's repository.
- Builds are keyed (PRD §9.3): an image's key hashes its build inputs (the
  context's contents, Dockerfile, target, templated args, output kind, builder
  version), never the commit SHA, within its incarnation. Only a `builds/`
  entry of the same incarnation that an execution wrote after a successful
  build is a hit (an update reuses what an earlier seq of it built: `from`
  names that seq); a miss is claimed create-if-absent and built once, others
  of the incarnation needing the key wait for it; a failed or abandoned
  claim does not block the key, a live one is never taken over. The stack
  runs each image by its digest, never by a reusable tag.
- A service whose build has `output: assets` (and a `target`) is built into an
  asset bundle (PRD §9.3): the stage's files exported with `--output
  type=local` and pushed as an OCI artifact to the instance's `Registry`
  (PRD §8; on the local adapter a registry container of the stand, spoken to
  with `oci-client` over plain HTTP at `cloud.local.registry`, by every
  execution whoever launched it), in a repository of its incarnation
  under the instance's (`sandcastle/<instance>-i/…`), addressed by its digest. It goes
  through the same index, claims, waiters, attempt tag and recovery as an
  image (the push is tagged with the attempt, and a claim taken from a dead
  execution finds its artifact by that tag in the registry, as a failed push
  does at once: its answer may be lost after the registry committed it, and
  with the registry not answering the claim stays for its next taker); the
  output kind
  is part of the key. The events show the asset as a miss or a hit
  (`asset`), its push (`asset_pushed`) and each pull (`asset_pulled`), each
  naming the full reference `<registry>/<repository>@<digest>`; the result
  block shows it under `builds` as an image, with that `reference`. Before an
  apply, a destroy or the replay of a dead apply, each asset is pulled by
  digest into a local directory, which the stack gets as `assets{svc}`; the
  bundle records the digest, never the path, so destroy and replay pull again
  and fetch nothing from GitHub. A failed push or pull fails its step naming
  the digest and the registry.
- Every apply first writes its bundle to the Store under its incarnation
  (`bundles/<incarnation>/<digest>`, the incarnation encoded as every Store
  accepts), and replay and destroy look it up there
  (PRD §9.4): exactly the files of the approved components and nothing
  else of any repository: the stack's at their paths in its repository
  (a stack at the repository's root under a directory `stack` of its
  own, so that `../svc` stays in the bundle), each module service's at
  their paths in its repository under `<area>/<name>/`, where `<area>` is
  the first of `sandcastle-modules`, `sandcastle-modules-2`, … that no
  stack file occupies, and the services' entry directories by name, from
  which materialising the bundle makes `<parent of the stack's
  directory>/svc/<name>` a relative directory link to that entry (OpenTofu
  follows it, and resolves the module's own calls, `../shared` say, from
  its target; links a repository holds are refused as before). The apply
  runs in the stack's directory of that tree, so a stack reading a file
  outside its closure fails at the apply. Also the inputs (name, refs,
  images by digest or ID, assets), the IaC environment of the apply and the
  IaC binary's name and version;
  identical content is one digest, stored once per incarnation. The journal references its
  bundles by digest (the pending one, the last good one, earlier ones whose
  state still holds resources). Destroy, expiry and the replay of a dead
  apply run from the stored bundle with the IaC binary and version it names
  and fetch nothing from GitHub (a replay of the seq whose apply died applies
  that seq's pending bundle without building again); a binary or version not
  available locally fails, naming the version.
- The sweeper is the last part of every reconciler pass (`serve`'s loop and
  `sandcastle reconcile` alike). It removes what a live incarnation made and
  no longer references (an update moved past it) once it has been
  unreferenced for more than twice `limits.ttl`; a destroyed incarnation's
  artifacts it removes at once (below, removal with the staging). Every
  sweep record, hold, mark and removal is of one incarnation; only a holder
  of that incarnation meets it. It removes: an image (by ID) with the
  tags Sandcastle issued for it, the `builds/<key>` entries naming that ID,
  a `bundles/` entry, an asset artifact (its manifest by digest, deleted
  from its incarnation's registry repository; its blobs stay linked there
  until the incarnation is removed) with the `builds/<key>` entries naming
  that digest. Only a staging that is not
  destroyed references anything: the bundles its journal lists (pending, last good, earlier ones
  whose state still holds resources), the images and assets those bundles
  name, and every artifact it holds. Every path that gives an artifact to a journal (a
  hit on an entry, a waiter on a claim, the index after a build of its own, a
  bundle written or found already stored) first takes a hold on the
  artifact's sweep record in the Store, naming its staging and seq (and, after
  a build, the tag it issued), and only then writes the journal; a hold counts
  until a later seq of its incarnation has ended `ready` (what that seq
  needs it holds itself, and the bundles its journal lists stay
  referenced) or until its incarnation is destroyed (the journal keeps the
  seq of the create that began its incarnation and the newest seq of it
  that ended `ready`; a name created again is a new incarnation, so it
  never revives older holds). A destroyed staging references nothing; a
  failed one that is not destroyed still does (its TTL destroys it). The
  sweep record is per incarnation and, in it, per image ID, per bundle
  digest and per asset digest (keys encoded to what
  every Store accepts) and keeps the holds, the last holder and the time the
  artifact was first seen unreferenced, so a restart of `serve` keeps it and
  `serve` and `sandcastle reconcile` agree on it; a hold clears that time.
  Only an image labelled with this instance that carries tags its record
  names as issued is a candidate, and only those tags are removed. A removal
  first marks the record removing, conditional on the generation it checked
  references against; the mark records what it saw (those tags, the entries
  and the bundle at the generations it read), and it and every pass that
  takes it up remove only that: the tags by tag (never by ID or with force),
  each only while docker shows it on that ID and the mark still lists it,
  and the keys at the recorded generations (every
  Store deletes conditional on a generation, and a key's generations go on
  past a delete, so a generation read before never matches again). A hold
  taken first makes the removal lose and the artifact stays. A reuse is
  bound to the entry or bundle at the generation it read: with no record
  left, with that very generation in a mark, or with the entry or bundle
  no longer at that generation when its hold lands (a removal ended, and
  the record is one made anew since), it takes the artifact as
  absent and builds or writes it anew (a hit writes nothing and claims its
  key over the entry, so the removal's delete loses). What is made anew is
  held as made: its tag is taken off the mark's, its writes get generations
  the mark does not name, so it outlives that removal; the removal then
  ends by dropping the mark and keeping the record with the new holds,
  instead of deleting it. An image that still carries another tag stays and
  is no longer a candidate; one the tool refuses to untag stays marked, and
  a later pass takes the removal up. A mark is named by the record
  generation it was written at, and a pass untags and ends only the
  removal it marked or took up, never a later one of the same record.
  An asset is removed differently, because a registry deletes a manifest by
  digest, unconditionally and with all its tags, and a rebuild of the same
  contents pushes the same digest. Only a digest with an asset sweep record
  is a candidate, and only in its incarnation's repository; nothing in the
  registry is listed or deleted otherwise. Assets are swept after bundles
  in a pass, and an asset that a `bundles/` entry still in the Store
  names is not marked (a pass that cannot read every stored bundle marks no
  asset). Its removal runs in this order, each step resumable: the mark
  (the digest, the entries naming it at the generations read, the last
  holder); the delete of those entries at those generations; then,
  while no hold landed since the mark (the mark clears the holds, so the
  record still holds none; the write is conditional on the generation that
  showed it), the record is set *deleting*, naming its remover (the
  `serve` or `sandcastle reconcile` process, so a later pass can tell it is
  dead, as the reconciler tells a dead execution) and when — the point of no
  return; the registry delete by digest, each request of it first
  recording on the record when it was sent (an answer that the manifest is
  absent counts as done; one that fails leaves the record *deleting* for a
  later pass, and so does one that gives no answer within 20s on the
  clock, which the record keeps as unanswered: it may still land, so no
  delete finishes the removal until one interval past it); the delete of the record, conditional
  on its generation, by which the pass that wins writes the removal's one
  line (a crash between that delete and the line loses the line, not the
  safety). A
  hold that lands before *deleting* makes the removal lose: the mark is
  dropped and the artifact stays (an entry already deleted only makes the
  next build of its key a miss). A hit on an entry generation the mark
  names takes the asset as absent, as for images: it claims its key over
  the entry and builds. A *deleting* record is finished only by its
  remover, or by a later pass that takes it up with a write conditional on
  its generation naming itself as remover, and only once the remover is
  confirmed dead (a probe that cannot tell counts as alive) and the record
  has been *deleting* for more than one `limits.expiry_interval` since the
  remover set it or sent its last request (so a request the dead remover
  already sent has long been answered: this assumes the registry ends a
  request within one interval); never by
  a holder. No hold lands on a *deleting* record: a holder that meets one
  waits, polling on the clock as a waiter on a live claim does, until the
  record is gone. A build pushes before it takes its hold, so a build that
  waited out a removal holds a record made anew. Every hold of an asset is
  followed by a check that the digest is in the registry (the `Registry`'s
  presence check by digest, in its incarnation's repository), before the
  holder writes its `builds/<key>` entry or its journal: a build that finds
  it absent pushes its export again (and checks again), a hit, a waiter or a recovered attempt (none has an export) takes
  it as a miss and builds, and a replay (which holds the record its pending
  bundle pins, bound to no entry) fails its step naming the digest. A
  check the registry does not answer within 20s on the clock fails the
  step naming the full reference; it is never taken as absent. With
  the hold landed, no removal can reach *deleting* on that record, so what
  the check saw stays. The line names the full reference
  `<registry>/<repository>@<digest>` and the last holder (`swept asset
  <reference>; last held by <staging> seq <seq>`); the entries deleted with
  it get no line of their own, unlike an image's.
  Overlapping passes remove each thing
  once: each takes up a marked removal, a delete another pass won is done,
  and a line comes only from the delete that won (the image's line from the
  pass that ended the mark).
  Each removal is one line, naming what and the last holder (staging and
  seq): `sandcastle reconcile` prints it (and counts it as something done),
  `serve` logs it, and nothing else of its passes. Not swept: the
  build cache, containers (destroy removes them), images Sandcastle has no
  record of issuing, other instances' images, registry content Sandcastle
  did not push (including blobs no artifact of it uses), events and logs.
- Removal with the staging: when a seq ends `destroyed` (a destroy command
  or TTL expiry), everything of that incarnation's build is removed: the
  image tags issued for its builds (indexed or not: a claim's attempt tag
  too, kept on its entry until the attempt's outcome and removal are
  settled, since a push or build can land before its hold: an attempt the
  `Builder` reports running keeps its entry until a later pass sees it end
  and removes its tag; a local build ends with its execution), its asset
  artifacts (manifest, tags and blobs in its repository), its `builds/`
  entries in every state, its sweep records and its `bundles/`, without the
  sweeper's wait. It runs in the reconciler passes (the first one after the
  destroy at the latest), with the same marks, conditional deletes and
  take-over of a dead remover as the sweeper, so a crash at any point is
  finished by a later pass (once the take-over is due) and overlapping passes remove each thing once.
  What remains to remove is found in the Store by the incarnation, never in
  its journal (a destroy clears the journal's bundles): a record is deleted
  only after what it names is gone. A pass lists the incarnations in the
  Store before it reads the journals, so one created meanwhile is never
  taken for destroyed. A claim's entry is first rewritten to name what its
  attempt made (its tag, or its asset's digest), so every pass that takes
  it up removes the same thing. Each thing has one owner, decided by that
  rewrite: a tag an image record issued is that record's to remove and
  name, as is one already gone; any other tag the claim names, and the
  pass that wins the claim's delete names it in the claim's line. An
  asset's digest goes to its sweep record, the one removal of a manifest:
  a record already there removes it, else one is made *deleting* by the
  pass and unchecked; whichever pass removes it asks the registry first
  (again after a failed ask) and drops it without a line when the
  manifest is already gone, so the asset is named once even when a claim
  pushed the same digest an indexed build did. A build whose output cannot be
  recorded keeps its claim, so its tag is settled by a takeover or by the
  removal. A seq that does not end `destroyed` (a
  destroy that names remnants, a failed staging) removes nothing; its
  bundles are needed again. Events and logs stay. Each removal is one line
  naming what was removed and the incarnation (name and seq), on the same
  channel as the sweeper's.
- The registry's stored bytes: a manifest delete leaves its blobs. An
  incarnation's registry repository is Sandcastle's own: what is in it,
  Sandcastle pushed. Before the first upload of a push, the digests of the
  blobs it will upload are added to a record of the incarnation in the
  Store, which keeps every blob digest the incarnation ever pushed (through
  live sweeps and interrupted pushes) until the incarnation is removed.
  The sweeper of a live incarnation deletes only a manifest: its other
  artifacts may share a blob (every asset has the same empty config).
  Removing an incarnation deletes, after its manifests, every blob of that
  record by digest in its repository (an answer that the blob is unknown
  counts as done), so the registry answers not found for each there;
  another incarnation's artifact with the same blob keeps it in its own
  repository. A push also records, before its first upload, the digest of
  the manifest it will put (kept apart from the blobs, which removal unlinks
  through the blob API). The record goes last; before it goes, its digests
  (blobs and manifests) are added to the instance's *owed* reclamation in
  the Store.
- Reclaiming the stored bytes: a step of every reconciler pass (`serve`'s
  and `sandcastle reconcile`'s), after the sweep and the removals. The rule
  of the whole step: a digest's stored data is freed only when no
  repository links it (no `link` file names it in any repository's
  `_layers` or `_manifests`); a manifest's own data is freed by the same
  rule, and no manifest, tag or link is ever deleted by it. A digest whose
  links could not be read is *unresolved*: it stays owed, the failure is
  named, and a later pass tries again; it is never taken as needed or as
  free. The `Registry` port has two calls: one tells, without interrupting
  the registry, which of the given digests are *eligible* (data stored, no
  link) with their sizes; the other frees them and reports what it freed.
  On Artifact Registry deleting a version frees its bytes, so there nothing
  is eligible and the step frees nothing more.
  A fresh run claims the owed digests present at its start as its batch;
  finishing retires only that batch, so a digest owed again since (even
  the same one) stays owed. With nothing eligible a fresh run retires the
  batch and ends without touching the registry's container and without a
  start line. Otherwise one run of an instance holds the registry: a Store
  record written conditionally names its holder, its batch and a counter
  each run raises before it stops the registry. A dead holder (the
  `Executor` tells) is taken over by the first pass that sees it dead; an
  *unfinished* run (a holder's failure, a takeover) is always resumed
  through its end (collection repeated, the registry started and
  answering, what was freed reported, the batch retired), never ended by
  the fresh run's early exit, and what the run freed (digests and bytes)
  stays recoverable by the taker. On the local adapter `registry:3.0.0`
  frees bytes only offline and its `garbage-collect` collects every blob no
  manifest references, registry-wide, so the adapter does not use it. The
  eligibility check reads the registry's volume while the registry runs,
  with the collector's script in a mode that deletes nothing (one owner of
  what counts as a link). Collection, in this order: the instance's
  registry gate is taken (an atomic docker-held object labelled with the
  instance, e.g. a container name; it is the exclusion and lasts until the
  registry answers again), the registry container is stopped, the
  collector (a container made from the registry container's own image and
  volumes, its entrypoint replaced, its script passed as an argument)
  checks each digest again and deletes the data of those still unlinked,
  the registry is started and probed, the gate is released, then the hold
  is cleared. Restarting also empties the registry's in-memory blob
  descriptor cache, so a later push of the same content uploads it again.
  The exclusion outlives a killed caller: a taker lets a running collector
  end before going on. Each line is written when its event happens, on the
  pass's channel: the start (before the registry is stopped), the blobs and
  bytes freed, the end; a failure is named. An execution does not dispatch
  a registry call (push, find by tag, presence check, pull) while a hold
  exists: it waits on the clock until the hold is cleared. A call
  dispatched with no hold that fails while a hold exists, or after the
  counter changed since its dispatch, waits likewise and is repeated whole.
  Each call keeps the deadline it already has (the 20 s presence check);
  the wait counts in none. Such a failure never fails a step or a staging;
  a call failing with no reclamation behind it fails as before. `stack-up`,
  on every path, decides to start a stopped registry and starts it only
  while holding the same gate, so a start never overlaps a collection; a
  registry stopped by hand is started as before, and a gate a killed
  `stack-up` left does not block reclamation for ever.
- The reconciler is a pass of `serve`'s background loop (every
  `limits.expiry_interval`) and of `sandcastle reconcile` (one pass on
  demand, same config): it resumes receipts, restarts a seq waiting for
  approval on content now trusted, queues expiry and starts a new
  execution for a staging whose desired seq is not reached and whose lease
  holder is dead (the `Executor` tells, also for an execution an earlier
  `serve` launched). A start is counted when it is launched; when the third
  start of one seq dies, the seq ends `failed`. Each start's
  `execution_started` event names who launched it (`serve`, `sandcastle
  reconcile`, the request that admitted its seq); `sandcastle reconcile`
  prints one line per thing its pass did, or that there was nothing to do.
- The local instance is started by `scripts/stack-up.sh` and stopped by
  `scripts/stack-down.sh` (the `stack-up` / `stack-down` scripts of `t3.json`):
  `serve` on the local adapter, a fake GitHub serving a demo project, all of it
  keyed by `EPIC_ID`. The `stack-up` entry of `t3.json` starts it with
  `limits.ttl` 2m, `limits.expiry_interval` 30s and `limits.stagings` 3
  (`SANDCASTLE_TTL`, `SANDCASTLE_EXPIRY_INTERVAL`, `SANDCASTLE_STAGINGS`); the
  script's own defaults are 72h, 5m and 6.
  `stack-up` also starts the stand's registry container for its `EPIC_ID`
  and prints its address, a ready command that fetches an artifact by full
  reference and one that, given a blob digest, tells whether the registry's
  storage still holds its bytes; its header says how to see the size of
  that storage's blob data in bytes. It prints the instance URL (the
  tokens' audience), a ready Sandcastle token of the allowed demo account,
  the fake GitHub's tokens of an allowed and a not-allowed demo account, a
  ready command that exchanges a GitHub token for a fresh Sandcastle token,
  and for the browser flow a ready authorization URL of the pre-registered
  `demo-client` and one of the document client (each a fixed state, the
  challenge of a verifier made once per stand, which it prints too), the
  document client's id, a ready command that redeems a code of either
  client (its id given, `demo-client` by default) and prints the access
  and the refresh token, and a ready command that, given a refresh token
  and its client, prints the new pair, or the OAuth error's code (e.g.
  `invalid_grant`) and fails; the exchange command still prints the
  access token alone. The fake GitHub serves the document client's Client
  ID Metadata Document (`/clients/demo.json`, its redirect URI the demo
  page, its URLs at the host the request reached), and one wrong document
  per refusal: another `client_id`, the demo page not listed, not JSON,
  valid but over 64 KiB, a `client_secret`, and auth method
  `client_secret_basic`; the config allows plain `http` client ids for
  them. The fake GitHub is also the stand's GitHub App: its user
  authorization page (pick `demo-agent`, `demo-outsider`, `demo-approver`
  or cancel), its
  token endpoint (client id and secret, PKCE verifier, `redirect_uri`;
  GitHub's 200 with `error` for a refusal; user tokens `ghu_…`, codes
  `fakecode_…`) and the demo client's redirect page, which shows the code
  and state, or the error. `stack-up` makes the App's client secret once
  per stand in the secret area of `serve`'s data directory, where `serve`
  and the fake GitHub read it at every start; nothing prints it. The
  config pre-registers a second client, `demo-other-client`, with the same
  redirect URI, to check that a code is bound to its client. Its header
  says how to take an account out of `allow` and back across a restart of
  `serve` by `stack-up`, where the wrong documents are and which document
  URL cannot be reached (`http://127.0.0.1:1/clients/demo.json`), and where
  to search for leaked GitHub tokens, codes, refresh tokens or the secret.
  It prints the MCP URL and REST's base (`SANDCASTLE_REST_URL`, the
  instance URL with `/v1`) beside the token, and the CLI of the stand:
  `SANDCASTLE_BIN` (the binary it built), `SANDCASTLE_CLI` (a script that
  runs it with `SANDCASTLE_URL` the stand's and `SANDCASTLE_TOKEN_DIR` a
  throwaway token directory of the stand, `SANDCASTLE_CLI_TOKENS`, each
  unless the caller exports another; it sets no `SANDCASTLE_TOKEN`). Its header says how to set
  and unset the link password (below) and where to search for its leak.
  The stand's human approver is `demo-approver` (`SANDCASTLE_APPROVER`): in
  `allow` and the one login of `SANDCASTLE_APPROVERS`, which `stack-up`
  puts in `serve`'s environment at every start of it; `demo-agent` is no
  approver. `stack-up` prints the approver's Sandcastle token
  (`SANDCASTLE_APPROVER_TOKEN`, by exchange, beside `SANDCASTLE_TOKEN`), its
  GitHub token (`SANDCASTLE_APPROVER_GITHUB_TOKEN`), `SANDCASTLE_APPROVER_CLI`
  (the stand's CLI as the approver whatever the caller exports: the stand's
  URL, the token directory `SANDCASTLE_APPROVER_CLI_TOKENS`, no
  `SANDCASTLE_TOKEN`) and `SANDCASTLE_APPROVER_LOGIN` (that CLI's `login
  --github-token` with the approver's GitHub token). The fake GitHub
  answers a directory's `diff_url`, `<github.web>/<owner>/<repo>/tree/<sha>/<path>`,
  with a page listing that directory's files at that commit with their
  contents, and names as a repository's default branch the one its file of
  default branches (`$SANDCASTLE_DATA_DIR/default-branches`, read at every
  request) names, else `main`. The demo stack (`stack/` of `demo/infra`)
  calls two modules outside its directory. `modules/notice` serves a page
  at the staging's `urls.notice` showing a text the module defines;
  `README.md` is outside the closure. The config gives the service `web`
  (`demo/web`) `module: deploy`: the stack calls it as `../svc/web`, and it
  serves a page at `urls.web_module` showing `The web module says: hello
  from main.`, which the stack probes. On a fresh stand the first create
  waits on one approval id listing two components, the stack then the
  service's module (`demo/web`, path `deploy`). `SANDCASTLE_STACK_CHANGE`
  (a script) takes `[<owner>/<repo>] [<ref>]`, in either order: a
  repository (it has a `/`; `demo/infra` by default) and a ref
  (`stack-comment` by default for `demo/infra`, required for any other
  repository; `main` to go back). It makes the ref that repository's default
  branch and keeps the other repositories' lines, so the next create or
  update resolves it to it. `demo/infra`: `stack-comment` (`main`'s stack
  with one comment more: other content that tofu applies alike),
  `module-change` (only the module's text), `outside-change` (only
  `README.md`: `main`'s digest), `remote-module` (a `git::` module source:
  failed at `trust`), `escaping-module` (`../../outside`: failed at
  `trust`) and `read-outside` (an output reading `../README.md`: failed at
  the apply once approved). `demo/web`, as a default branch or an override:
  `main`; `feature` (only code changed: the same module, so an override
  `web=feature` is ready with no approval); `broken` (its probe fails);
  `module-change` (only the module's text, `The web module says: changed by
  module-change.`: an override waits on an approval listing only the
  service's component at that ref's commit); `escaping-module` and
  `remote-module` (failed at `trust`, naming the service). `demo/README.md`
  walks each on MCP, REST and the CLI.
  Whether the stand is alive or `serve` is back up is judged without the
  printed token (it expires, and its account may be out of `allow`): a
  refused token never makes `stack-up` tear the stand down.
  `stack-down` removes the registry,
  any collector and the gate. When the stand exists and
  only `serve` died, `stack-up` starts `serve` again on the same address with
  the same config and signing key, keeping the data, the registry's content, the
  running stagings and the earlier lines of `serve`'s log.
- The `ci` script of `t3.json` runs fmt, clippy with warnings denied and the
  tests, within the budget of time; the GitHub workflow runs the same.

## REST

Under `/v1`, over the same core operations as the MCP tools, each call doing
what its tool does and answering the same content as JSON (PRD §6.2). Every
route but `/v1/health` needs `Authorization: Bearer <Sandcastle access
token>` (of either flow; never a GitHub token), and that check comes first:
without a valid token any path, method or body under `/v1`, known or not,
gets 401 with the same `WWW-Authenticate: Bearer resource_metadata=…`
challenge as `/mcp` and the error `unauthorized`. Links to full output in
answers are absolute under the config's `public_url`, made by the same code
as MCP's (`sandcastle-server`'s `links.rs`).

| Call | MCP tool | Answer |
|---|---|---|
| `POST /v1/stagings`, body `{"name": …, "overrides": {svc: ref}}` (`overrides` optional) | `create_staging` | handle `{name, seq, request_id}` |
| `DELETE /v1/stagings/{name}` | `destroy_staging` | handle `{name, seq, status, request_id}` |
| `GET /v1/stagings/{name}` | `get_staging` | `sandcastle-result/v1` block of the latest seq |
| `GET /v1/stagings/{name}/wait?seq=N&timeout_seconds=T` (`T` at most 900, default 900) | `wait_staging` | result block: terminal, current at the timeout, or `superseded` at once |
| `GET /v1/stagings/{name}/logs?seq=N` | `get_staging_logs` | `{name, seq, events}` |
| `GET /v1/stagings` | `list_stagings` | `{"stagings": [{name, seq, status, approval, expires_at}]}` |
| `POST /v1/approvals/{id}` (no body) | none: never over MCP | `{id, components: [{repo, path, directories: [{path, diff_url}]}], restarted: [{name, seq}]}` |

Approvers are the GitHub logins of `SANDCASTLE_APPROVERS` in `serve`'s
environment (separated by commas or whitespace; unset: none), never of the
config. An approver calls with a Sandcastle token as any caller does
(`allow` checked on every call); an approval of any other account is
refused with `not_approver`, and one of an id that no staging waits on
for approval (unknown, or stale: its stagings moved on or ran) with
`unknown_approval`, each changing nothing. An accepted approval records
trust and restarts the stagings waiting on it (section Trust of the stack,
above); its answer names the components and each staging restarted, at
the seq that goes on. An id is refused once no staging waits on it: after
its stagings ran, or moved on to other content (a newer seq waits on
another id).

A success is 200. The body of a create is JSON whatever its `Content-Type`;
an unknown field in it or in a query is refused. HEAD on a GET route answers
the GET's status and headers without a body. `Idempotency-Key` on a create
or a destroy is the command's request id with MCP's rules, in one namespace
with MCP's `request_id`: `[A-Za-z0-9][A-Za-z0-9._-]{0,127}` (any other
value, non-UTF-8 or sent twice: `invalid_request_id`); the same key with the
same command answers the first answer again (the handle or the refusal) and
admits nothing; with another command, `request_id_reused`, and nothing
changes. Without it the server makes the id, which the handle answers. A
REST command's receipt records the surface `api`, or `cli` when the
request carries the CLI's mark `Sandcastle-Surface: cli` (section CLI).

On the stand (`eval "$(EPIC_ID=… env SANDCASTLE_TTL=2m SANDCASTLE_EXPIRY_INTERVAL=30s SANDCASTLE_STAGINGS=3 ./scripts/stack-up.sh)"`; a fresh token:
`SANDCASTLE_TOKEN="$("$SANDCASTLE_EXCHANGE" "$SANDCASTLE_GITHUB_TOKEN")"`).
The answers shown are those of a fresh stand, where `demo` was never
created: the fixed keys replay their first answer, and the seqs go on.

```sh
auth="Authorization: Bearer $SANDCASTLE_TOKEN"
# create: {"name":"demo","seq":1,"request_id":"create-demo-1"}
curl -sS -X POST "$SANDCASTLE_REST_URL/stagings" -H "$auth" \
  -H 'Idempotency-Key: create-demo-1' -d '{"name": "demo"}'
# wait for seq 1: on a fresh stand the stack and web's module are untrusted, so at once
# {"status":"awaiting_approval",…,"approval":{"id":"<16 hex>","components":
#  [{"repo":"demo/infra","path":"stack","directories":[
#    {"path":"modules/notice","diff_url":"http://127.0.0.1:<port>/demo/infra/tree/<sha>/modules/notice"},
#    {"path":"stack","diff_url":"http://127.0.0.1:<port>/demo/infra/tree/<sha>/stack"}]},
#   {"repo":"demo/web","path":"deploy","directories":[
#    {"path":"deploy","diff_url":"http://127.0.0.1:<port>/demo/web/tree/<sha>/deploy"}]}]},…}
curl -sS "$SANDCASTLE_REST_URL/stagings/demo/wait?seq=1&timeout_seconds=600" -H "$auth"
id=…   # the approval's id
curl -sS "<a diff_url>"                            # that directory's files at that commit
# demo-agent is no approver: {"code":"not_approver",…} (403); nothing changes
curl -sS -X POST "$SANDCASTLE_REST_URL/approvals/$id" -H "$auth"
# the approver: {"id":…,"components":[…both…],"restarted":[{"name":"demo","seq":1}]}
curl -sS -X POST "$SANDCASTLE_REST_URL/approvals/$id" \
  -H "Authorization: Bearer $SANDCASTLE_APPROVER_TOKEN"
# the same seq goes on, within the stand's 2-minute TTL: the result block
# once ready (status "ready", its urls, notice and web_module among them)
curl -sS "$SANDCASTLE_REST_URL/stagings/demo/wait?seq=1&timeout_seconds=600" -H "$auth"
# the id again, now that it ran: {"code":"unknown_approval",…} (404)
curl -sS -X POST "$SANDCASTLE_REST_URL/approvals/$id" \
  -H "Authorization: Bearer $SANDCASTLE_APPROVER_TOKEN"
# get: the result block of the latest seq
curl -sS "$SANDCASTLE_REST_URL/stagings/demo" -H "$auth"
# logs of seq 1: {"name":"demo","seq":1,"events":[…]}
curl -sS "$SANDCASTLE_REST_URL/stagings/demo/logs?seq=1" -H "$auth"
# list: {"stagings":[{"name":"demo","seq":1,"status":"ready",…}]}
curl -sS "$SANDCASTLE_REST_URL/stagings" -H "$auth"
# destroy: {"name":"demo","seq":2,"status":"converging","request_id":"destroy-demo-1"}
curl -sS -X DELETE "$SANDCASTLE_REST_URL/stagings/demo" -H "$auth" \
  -H 'Idempotency-Key: destroy-demo-1'
```

Every refusal or failure under `/v1` is `{"code": …, "message": …}` under
the status of this table (HEAD: the status and headers alone). This is the
one table of REST's codes; a code missing from it answers 500 in the same
shape. Over MCP the same `OpError` codes stay the text `<code>: <message>`.

| Code | Status | When |
|---|---|---|
| `invalid_name` | 400 | the name is not `[a-z][a-z0-9-]*` of 2–29 characters |
| `unknown_service` | 400 | an override names a service the config lacks |
| `invalid_request_id` | 400 | the `Idempotency-Key` is malformed, not UTF-8 or repeated |
| `invalid_timeout` | 400 | `timeout_seconds` over 900 |
| `invalid_body` | 400 | the create's body is not the JSON object above |
| `invalid_query` | 400 | a query field missing, malformed or unknown |
| `invalid_path` | 400 | the name's segment, decoded, is not UTF-8 or not of `[A-Za-z0-9._-]` (or starts with `.`) |
| `unauthorized` | 401 | no valid Sandcastle token (with the Bearer challenge) |
| `not_approver` | 403 | an approval from an account that is no approver |
| `not_found` | 404 | no such staging, or no such seq of it |
| `unknown_approval` | 404 | no staging waits for approval on this id (unknown or stale) |
| `unknown_route` | 404 | no such path under `/v1` |
| `method_not_allowed` | 405 | the path has no such method |
| `staging_limit` | 409 | a new staging while `limits.stagings` are live |
| `admission_in_progress` | 409 | another process admits this request id now: retry |
| `unresolved_ref` | 422 | a ref names no branch or commit |
| `request_id_reused` | 422 | the request id was used for another command |
| `internal` | 500 | Sandcastle failed (the Store, the executor) |
| `github` | 502 | GitHub did not answer a resolve |

## CLI

The client commands of the `sandcastle` binary (PRD §6.4) talk to an
instance only over REST under `/v1` and its OAuth endpoints. Each is the
REST call of the same operation, with its authorization, answer and
refusals:

| Command | REST call | Prints |
|---|---|---|
| `login [--github-token]` | `/authorize`, `POST /oauth/token` | `logged in to <instance URL>` |
| `create <name> [svc=ref …] [--request-id ID]` | `POST /v1/stagings` | the handle |
| `destroy <name> [--request-id ID]` | `DELETE /v1/stagings/{name}` | the handle |
| `status <name>` | `GET /v1/stagings/{name}` | the result block of the latest seq |
| `wait <name> [--seq N] [--timeout D]` | `GET /v1/stagings/{name}/wait` | the result block |
| `logs <name> [--seq N]` | `GET /v1/stagings/{name}/logs` | `{name, seq, events}`, with the links to full output |
| `list` | `GET /v1/stagings` | the live stagings |
| `approve <id>` | `POST /v1/approvals/{id}` | what was approved and restarted |

- `--request-id` is sent as `Idempotency-Key`: the same command sent again
  answers the first answer and admits nothing. `wait` and `logs` without
  `--seq` read the staging's latest block once (`GET /v1/stagings/{name}`)
  and use its seq. `--timeout` is a duration (`90s`, `10m`), at most `15m`,
  the default; the instance waits it on its clock and answers the block,
  terminal or current, or `superseded` at once.
- Output: the answer's JSON as YAML, its fields in the order the instance
  sends them (the result block in the form of PRD §6.6 with the fields it
  has today: no basis or digest yet), on standard output. A
  refusal prints `<code>: <message>` (REST's code and message, any code of
  the table above, or the OAuth error and its description for `login` and
  a renewal) on standard error and exits 1; so does anything else that
  fails, said plainly: no instance, an instance URL refused, an instance
  not reached, a redirect, no token, an expired token that cannot be
  renewed. `wait` prints the block and exits 0 only on `ready` or
  `destroyed`, 1 on any other ending (the timeout, `failed`,
  `awaiting_approval`, `superseded`). A usage error exits 2. A staging's name `.` or `..`,
  which the URL would drop from the route, is refused as REST refuses a
  segment starting with `.` (`invalid_path`), before a request is sent.
- The instance is `--url`, else `SANDCASTLE_URL`, else the CLI says so. It
  is `https`, or plain `http` to a loopback address only (`127.0.0.0/8`,
  `[::1]`; not the name `localhost`), with no query, fragment or user;
  anything else is refused before a request is sent. It may carry a path
  prefix: every endpoint is under it (`<URL>/v1/…`, `<URL>/oauth/token`,
  `<URL>/authorize`), and tokens are kept by the whole URL (normalized:
  without a trailing `/`). The CLI follows no redirect (a 3xx is said, with
  its `Location`, and fails) and uses no proxy: a token, code or refresh
  token goes to the instance only.
- Every request of the CLI (REST and `/oauth/token`) carries
  `Sandcastle-Surface: cli`, and a REST command so marked records the surface `cli` in its receipt; a REST call
  without it records `api`. The mark is attribution, not authority:
  anyone may send it.
- `login --github-token` reads a GitHub token from standard input (never
  an argument), exchanges it at `POST /oauth/token` (RFC 8693) and stores
  only the Sandcastle access token. `login` without it runs the browser
  flow as the built-in client `sandcastle-cli`: it listens on
  `127.0.0.1` on a port the system chooses, prints the authorization URL
  (`<URL>/authorize?…`, PKCE S256, a state of its own; it opens no browser)
  and waits; the redirect to `http://127.0.0.1:<port>/callback` with its
  state brings the code, which it redeems with the same redirect URI and
  verifier for an access and a refresh token. An OAuth error (an account
  not in `allow` or a token GitHub refuses at the exchange, a decline at
  Sandcastle or at GitHub, a GitHub failure) ends `login` with that error
  and stores nothing. No GitHub token, code or refresh token is printed.
- The built-in client: every instance knows `sandcastle-cli` with nothing
  in its config (it wins over a `clients` entry of the same id). At
  `/authorize` it takes only `http://127.0.0.1:<port>/callback` or
  `http://[::1]:<port>/callback`, any port (decimal, no leading zero; RFC
  8252 §7.3, §8.4), and refuses with the error page any other path, host,
  scheme, an added query or fragment. Its consent page names it "Sandcastle
  CLI". The redeem keeps its rule (the exact redirect URI of the
  authorization, port included), and its refresh tokens rotate as any
  client's.
- The token store: `SANDCASTLE_TOKEN_DIR`, else
  `$XDG_CONFIG_HOME/sandcastle/tokens`, else
  `$HOME/.config/sandcastle/tokens` (made `0700`). One file per instance
  URL, `<SHA-256 of the URL, hex>.json`, mode `0600`, replaced whole on
  each write: `{"url", "access_token", "expires_at", "refresh_token"}`
  (`expires_at` in seconds since the epoch on the CLI's clock; no
  `refresh_token` after a token exchange). A command uses
  `SANDCASTLE_TOKEN` when it is set and not empty, else the stored access
  token; with a refresh token stored, one that expires within 60 s is
  first renewed with it (`grant_type=refresh_token`, client
  `sandcastle-cli`) and the rotated pair is stored; without one, the token
  is used until it expires. Once it has expired without a refresh token,
  or when the instance refuses the refresh token, the command says to run `sandcastle login` again
  and fails. To make the stored access token look expired, set its
  `expires_at` to 0:
  `sed -i 's/"expires_at":[0-9]*/"expires_at":0/' "$SANDCASTLE_TOKEN_DIR"/*.json`
  (sed keeps the file's mode).

On the stand (`eval "$(EPIC_ID=… env SANDCASTLE_TTL=2m SANDCASTLE_EXPIRY_INTERVAL=30s SANDCASTLE_STAGINGS=3 ./scripts/stack-up.sh)"`), each command
through the printed `SANDCASTLE_CLI`. The printed `SANDCASTLE_TOKEN`
overrides a stored token wherever it is exported, so the walk unsets it.
The answers shown are those of a fresh stand, whose stack no approval
has trusted yet: the first create waits for the approver, on one id that
lists two components (the stack, then web's module). Each approval below
follows its wait at once: a waiting staging expires by the stand's 2-minute
TTL.

```sh
unset SANDCASTLE_TOKEN
cli="$SANDCASTLE_CLI"; tokens="$SANDCASTLE_CLI_TOKENS"
# login by token exchange: the GitHub token on standard input
printf %s "$SANDCASTLE_GITHUB_TOKEN" | "$cli" login --github-token
#   logged in to http://127.0.0.1:<port>
ls -l "$tokens"                                    # one file, -rw-------, its "url" the stand's
grep -c "$SANDCASTLE_GITHUB_TOKEN" "$tokens"/*     # 0: no GitHub token stored
printf %s "$SANDCASTLE_GITHUB_TOKEN_DENIED" | "$cli" login --github-token
#   invalid_request: the subject_token names no account allowed on this instance  (exit 1)
"$cli" create demo --request-id cli-demo-1
#   name: demo / seq: 1 / request_id: cli-demo-1
"$cli" wait demo                                   # at once: status: awaiting_approval, its approval:
#   two components, demo/infra (path stack) then demo/web (path deploy)  (exit 1)
id="$("$cli" status demo | sed -n 's/^  id: //p')"  # the approval's id
"$cli" list                                        # demo, awaiting_approval, the same approval (both components)
"$cli" approve "$id"                               # not_approver: …  (exit 1): demo-agent is no approver
"$SANDCASTLE_APPROVER_LOGIN"                       # logged in to http://127.0.0.1:<port> (its own token directory)
"$SANDCASTLE_APPROVER_CLI" approve "$id"           # id, both components, restarted: [{name: demo, seq: 1}]
"$cli" wait demo                                   # the same seq: status: ready, its urls; exit 0
"$SANDCASTLE_APPROVER_CLI" approve "$id"           # unknown_approval: …  (exit 1): it ran
"$cli" create other && "$cli" wait other           # the same stack and module, trusted now: ready; exit 0
"$cli" destroy other
# the stack changed (web's module not): the next update or create waits on a new id,
# listing the stack alone; the old one is refused
"$SANDCASTLE_STACK_CHANGE"                         # demo/infra's default branch is stack-comment
"$cli" create demo web=feature && "$cli" wait demo # seq 2, awaiting_approval, another id (exit 1)
"$SANDCASTLE_APPROVER_CLI" approve "$id"           # unknown_approval: …  (exit 1)
new="$("$cli" status demo | sed -n 's/^  id: //p')"
"$SANDCASTLE_APPROVER_CLI" approve "$new" && "$cli" wait demo   # restarted seq 2; ready
"$SANDCASTLE_STACK_CHANGE" main                    # back to main's stack (trusted already)
"$cli" status demo                                 # the same block REST's GET answers
"$cli" logs demo                                   # name, seq: 2, events with their links
"$cli" list                                        # stagings: [{name: demo, seq: 2, status: ready, …}]
"$cli" destroy demo --request-id cli-destroy-1
#   name: demo / seq: 3 / status: converging / request_id: cli-destroy-1
"$cli" wait demo                                   # status: destroyed; exit 0
"$cli" logs demo --seq 1                           # seq 1's events (its wait, trusted, its run), not seq 3's
# the same command again answers the first handle; another command with its id is refused
"$cli" create demo --request-id cli-demo-1         # name: demo / seq: 1 / request_id: cli-demo-1
"$cli" destroy demo --request-id cli-demo-1        # request_id_reused: …  (exit 1)
# a receipt records cli; one of curl (SANDCASTLE_TOKEN from the exchange script) api
grep -o '"surface":"[a-z]*"' "$SANDCASTLE_DATA_DIR/data/store/receipts/cli-demo-1"   # "surface":"cli"
# the endings of wait other than ready and destroyed exit 1, printing the block
# (a fresh slow build, about 30 s: seq 4 is still building when seq 5 comes)
slow="hello=slow-build-$(date +%H%M%S)"
"$cli" create demo "$slow" && "$cli" wait demo --timeout 5s     # seq 4, status: converging (exit 1)
"$cli" create demo "$slow" web=feature
"$cli" wait demo --seq 4                                        # status: superseded, superseded_by: 5 (exit 1)
"$cli" create broken hello=broken-build && "$cli" wait broken  # status: failed, its error (exit 1)
# refusals: <code>: <message> on standard error, exit 1
"$cli" create Bad                                  # invalid_name: …
"$cli" create demo nope=main                       # unknown_service: …
"$cli" status nosuch                               # not_found: …
SANDCASTLE_TOKEN="$SANDCASTLE_GITHUB_TOKEN_DENIED" "$cli" list  # unauthorized: …
# past limits.stagings live stagings (3 on the stand): staging_limit: …
# the instance: the flag, else SANDCASTLE_URL; none, unreachable, or http off loopback
env -u SANDCASTLE_URL "$SANDCASTLE_BIN" list       # no instance: give --url … (exit 1)
SANDCASTLE_TOKEN=x "$cli" list --url http://127.0.0.1:1   # cannot reach the instance at … (exit 1)
"$cli" list --url http://example.com               # refusing the instance URL …; nothing sent (exit 1)
SANDCASTLE_TOKEN_DIR="$(mktemp -d)" "$cli" list    # no token for …: run `sandcastle login …` (exit 1)
```

The browser `login`, by curl (a browser does the same by following the
printed URL): the CLI waits in the background while the person goes
through Sandcastle's consent page, which names "Sandcastle CLI", and the
fake GitHub's account page.

```sh
out="$(mktemp)"; jar="$(mktemp)"
"$cli" login >"$out" & login=$!
until url="$(grep '/authorize?' "$out")"; do sleep 1; done
id="$(curl -sS -c "$jar" "$url" | sed -n 's/.*name="id" value="\([^"]*\)".*/\1/p')"
github="$(curl -sS -b "$jar" -o /dev/null -w '%{redirect_url}' \
  -d "id=$id&decision=approve" "$SANDCASTLE_URL/authorize")"
# (with decision=decline, $github is the CLI's callback with access_denied:
#  `curl -sS "$github"`, and `login` ends with it; the lines below are skipped)
back="$(curl -sS -o /dev/null -w '%{redirect_url}' \
  -d "${github#*\?}&login=demo-agent" "${github%%\?*}")"        # login=demo-outsider, or cancel=1: access_denied
to_cli="$(curl -sS -b "$jar" -o /dev/null -w '%{redirect_url}' "$back")"
curl -sS "$to_cli"                                 # the CLI's page: the login goes on in the terminal
wait "$login"; cat "$out"                          # … logged in to http://127.0.0.1:<port>; exit 0
"$cli" list                                        # works with the stored token
```

A GitHub failure: run `"$SANDCASTLE_GITHUB_STOP"` before the `curl` of
`$back` (and `"$SANDCASTLE_GITHUB_START"` after): `login` ends with
`temporarily_unavailable: GitHub did not tell the account`, exit 1, and a
fresh `SANDCASTLE_TOKEN_DIR` stays empty. The built-in client's redirect
rule, by hand (any S256 challenge of 43 characters):

```sh
authorize() { curl -sS -o /dev/null -w '%{http_code}\n' "$SANDCASTLE_URL/authorize?response_type=code&client_id=sandcastle-cli&state=s&code_challenge=E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM&code_challenge_method=S256&redirect_uri=$1"; }
authorize 'http%3A%2F%2F127.0.0.1%3A5555%2Fcallback'          # 200: the consent page, any port
authorize 'http%3A%2F%2F127.0.0.1%3A5555%2Fother'             # 400: Sandcastle's error page
authorize 'http%3A%2F%2F127.0.0.1%3A5555%2Fcallback%3Fx%3D1'  # 400
authorize 'http%3A%2F%2Fexample.com%3A5555%2Fcallback'        # 400
```

Renewal: make the stored access token look expired, and compare the
refresh token by its hash, without printing it:

```sh
rt() { sed -n 's/.*"refresh_token":"\([^"]*\)".*/\1/p' "$tokens"/*.json | sha256sum; }
before="$(rt)"
sed -i 's/"expires_at":[0-9]*/"expires_at":0/' "$tokens"/*.json
"$cli" list && [ "$(rt)" != "$before" ]             # renewed and rotated (again for a second time)
sed -i 's/"expires_at":[0-9]*/"expires_at":0/; s/,"refresh_token":"[^"]*"//' "$tokens"/*.json
"$cli" list                                        # the stored token … has expired: run `sandcastle login …` again (exit 1)
```

## The stack's closure on the stand

Each case of the trust section, on a fresh stand (`demo/README.md` has the
whole walk). The block is the same on every surface: the CLI's `status`,
REST's `GET /v1/stagings/{name}` and MCP's `get_staging`; approvals are
REST's and the CLI's. A pending approval is approved within the stand's
2-minute TTL, so each approve follows its wait.

```sh
eval "$(EPIC_ID=… env SANDCASTLE_TTL=2m SANDCASTLE_EXPIRY_INTERVAL=30s SANDCASTLE_STAGINGS=3 ./scripts/stack-up.sh)"   # t3.json's limits
cli="$SANDCASTLE_CLI"; auth="Authorization: Bearer $SANDCASTLE_TOKEN"
id() { "$cli" status "$1" | sed -n 's/^  id: //p'; }
digest() { "$cli" logs "$1" --seq "$2" | sed -n 's/^ *bundle: //p'; }  # apply_bundle, destroy_bundle
"$SANDCASTLE_APPROVER_LOGIN"
"$cli" create demo && "$cli" wait demo     # awaiting_approval: two components, the stack then web's module:
#   {repo: demo/infra, path: stack, directories: [{path: modules/notice, diff_url: …/tree/<sha>/modules/notice},
#                                                 {path: stack, …}]},
#   {repo: demo/web, path: deploy, directories: [{path: deploy, diff_url: …/demo/web/tree/<sha>/deploy}]}
curl -sS "$SANDCASTLE_REST_URL/stagings/demo" -H "$auth"   # the same block (MCP: get_staging)
"$SANDCASTLE_APPROVER_CLI" approve "$(id demo)" && "$cli" wait demo   # seq 1: ready
"$SANDCASTLE_STACK_CHANGE" module-change   # only the module's text (demo/infra)
"$cli" create demo && "$cli" wait demo     # seq 2: awaiting_approval, modules/notice at the new commit
"$SANDCASTLE_APPROVER_CLI" approve "$(id demo)" && "$cli" wait demo   # seq 2: ready
curl -sS "$("$cli" status demo | sed -n 's/^  notice: //p')"   # … changed by module-change.
"$SANDCASTLE_STACK_CHANGE" outside-change  # only README.md
"$cli" create demo && "$cli" wait demo     # seq 3: ready, approval: null
"$SANDCASTLE_STACK_CHANGE" remote-module   # (escaping-module alike): fails at trust,
"$cli" create demo && "$cli" wait demo     # naming the file and the source (exit 1):
#   stack/remote.tf: module "remote" has the source "git::https://github.com/demo/modules.git//notice?ref=v1":
#   remote modules (registry, git, URL) are not supported yet; use a local source (./…, ../…).
"$SANDCASTLE_STACK_CHANGE" read-outside
"$cli" create other && "$cli" wait other   # awaiting_approval
"$SANDCASTLE_APPROVER_CLI" approve "$(id other)"; "$cli" wait other   # failed at apply:
"$cli" logs other                          # no file exists at "../README.md"
"$cli" destroy other
# the files of a stored bundle (bundles/<name>-<seq of its create>/<digest>)
grep -o '"path":"[^"]*","exec"' "$SANDCASTLE_DATA_DIR/data/store/bundles/demo-1/$(digest demo 3)" | cut -d'"' -f4
#   modules/notice/main.tf, sandcastle-modules/web/deploy/main.tf,
#   stack/.terraform.lock.hcl, stack/main.tf: nothing else (materialised, svc/web
#   beside stack/ is a link to sandcastle-modules/web/deploy)
```

Destroy, expiry and the replay of a dead apply run from the stored bundle
and fetch nothing from GitHub. Right after the walk above (`demo`'s
last create is not 2 minutes old), the service's default branch moved
and the fake GitHub stopped, a destroy ends `destroyed` and its
`destroy_bundle` digest is the last apply's; so is an expiry's.

```sh
"$SANDCASTLE_STACK_CHANGE" demo/web module-change   # web's default branch moved
"$SANDCASTLE_GITHUB_STOP"
"$cli" destroy demo && "$cli" wait demo    # seq 5: destroyed
[ "$(digest demo 5)" = "$(digest demo 3)" ] && echo same   # same: destroy_bundle = the last apply_bundle
"$SANDCASTLE_GITHUB_START"
# expiry alike: a staging left past limits.ttl (2m) is destroyed by the next pass (every 30s);
# `digest <name> <its expiry's seq>` names its last apply's digest
"$SANDCASTLE_STACK_CHANGE" demo/web main; "$SANDCASTLE_STACK_CHANGE" main
"$cli" create gone && "$cli" wait gone     # ready: all trusted already
"$SANDCASTLE_STACK_CHANGE" demo/web module-change
"$SANDCASTLE_GITHUB_STOP"
sleep 180; "$cli" wait gone --seq 2        # destroyed, by the expiry
[ "$(digest gone 2)" = "$(digest gone 1)" ] && echo same   # same
"$SANDCASTLE_GITHUB_START"
"$SANDCASTLE_STACK_CHANGE" demo/web main
```

The service's module, on another staging, the stack at `main`: its
component is read at the commit of the ref the staging resolved for `web`,
and its digest never names the commit.

```sh
"$cli" create svc web=feature && "$cli" wait svc   # only code changed: ready, approval: null
"$cli" create svc web=module-change && "$cli" wait svc   # seq 2: awaiting_approval, one component:
#   {repo: demo/web, path: deploy, directories: [{path: deploy, diff_url: …/demo/web/tree/<sha>/deploy}]}
"$SANDCASTLE_APPROVER_CLI" approve "$(id svc)" && "$cli" wait svc   # seq 2: ready
curl -sS "$("$cli" status svc | sed -n 's/^  web_module: //p')"   # … changed by module-change.
"$cli" create svc web=escaping-module && "$cli" wait svc   # failed at trust (exit 1):
#   the service web (demo/web): deploy/escaping.tf: module "outside" has the source "../../outside", which leaves the repository
"$cli" create svc web=remote-module && "$cli" wait svc     # failed at trust (exit 1):
#   the service web (demo/web): deploy/remote.tf: module "remote" has the source "git::https://github.com/demo/modules.git//page?ref=v1":
#   remote modules (registry, git, URL) are not supported yet; use a local source (./…, ../…).
"$cli" destroy svc
```

## The link password

Links to full output (`/logs/<name>/<seq>/<id>`) are capability URLs. An
instance may also have a link password (one, optional, unset by default):
`serve` reads it at its start from the adapter's secret area (local: the
file `link-password` of the data directory, as the App's client secret;
a file others than its owner may read, or an empty one, stops `serve` from
starting, its content never shown). When set, a link answers 401 with
`WWW-Authenticate: Basic realm="Sandcastle output"`, which makes a browser
prompt, and opens only with HTTP Basic carrying that password under any
user name (compared in constant time; `serve` keeps only its SHA-256). When
unset, links open as before. Links in answers look the same either way.
The password and the `Authorization` header that carries it reach no
config, environment, log, tool output or answer.

On the stand, it is set and unset by writing or removing the owner-only file
and restarting `serve` through `stack-up`:

```sh
(umask 077 && printf %s 'a-test-password' >"$SANDCASTLE_DATA_DIR/data/link-password")
kill "$(cut -d' ' -f1 "$SANDCASTLE_DATA_DIR/serve.id")"   # serve alone
EPIC_ID=$SANDCASTLE_EPIC_ID ./scripts/stack-up.sh          # starts serve again
curl -sS -u "any:$(cat "$SANDCASTLE_DATA_DIR/data/link-password")" "<a link>"  # its output
rm "$SANDCASTLE_DATA_DIR/data/link-password"                # then the same restart
```
