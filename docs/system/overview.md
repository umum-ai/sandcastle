# Overview

Sandcastle builds throwaway staging environments from chosen refs of several
GitHub repositories: it resolves each ref to a commit SHA, builds the images,
applies the adopter's OpenTofu stack, probes the URLs the stack declares and
reports the result block over MCP and REST (later the CLI and GitHub
comments). What
the product must be is `docs/PRD.md`; what is built and what comes next is
`docs/roadmap.md`.

- One repository, one Cargo workspace, one binary `sandcastle` (`serve`,
  `converge`, later the CLI). The crates are those of PRD §7.1; a crate is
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
  `token_endpoint_auth_method` `none`). Any other client id, one with a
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
  (PRD §9.4): the stack's files exactly as applied, the inputs (name, refs,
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
  demand, same config): it resumes receipts, queues expiry and starts a new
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
  authorization page (pick `demo-agent`, `demo-outsider` or cancel), its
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
  instance URL with `/v1`) beside the token. Its header says how to set
  and unset the link password (below) and where to search for its leak.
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
| `GET /v1/stagings` | `list_stagings` | `{"stagings": [{name, seq, status, expires_at}]}` |

A success is 200. The body of a create is JSON whatever its `Content-Type`;
an unknown field in it or in a query is refused. HEAD on a GET route answers
the GET's status and headers without a body. `Idempotency-Key` on a create
or a destroy is the command's request id with MCP's rules, in one namespace
with MCP's `request_id`: `[A-Za-z0-9][A-Za-z0-9._-]{0,127}` (any other
value, non-UTF-8 or sent twice: `invalid_request_id`); the same key with the
same command answers the first answer again (the handle or the refusal) and
admits nothing; with another command, `request_id_reused`, and nothing
changes. Without it the server makes the id, which the handle answers. A
REST command's receipt records the surface `api`.

On the stand (`eval "$(EPIC_ID=… ./scripts/stack-up.sh)"`; a fresh token:
`SANDCASTLE_TOKEN="$("$SANDCASTLE_EXCHANGE" "$SANDCASTLE_GITHUB_TOKEN")"`).
The answers shown are those of a fresh stand, where `demo` was never
created: the fixed keys replay their first answer, and the seqs go on.

```sh
auth="Authorization: Bearer $SANDCASTLE_TOKEN"
# create: {"name":"demo","seq":1,"request_id":"create-demo-1"}
curl -sS -X POST "$SANDCASTLE_REST_URL/stagings" -H "$auth" \
  -H 'Idempotency-Key: create-demo-1' -d '{"name": "demo"}'
# wait for seq 1: the result block once ready (status "ready", its urls)
curl -sS "$SANDCASTLE_REST_URL/stagings/demo/wait?seq=1&timeout_seconds=600" -H "$auth"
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
| `not_found` | 404 | no such staging, or no such seq of it |
| `unknown_route` | 404 | no such path under `/v1` |
| `method_not_allowed` | 405 | the path has no such method |
| `staging_limit` | 409 | a new staging while `limits.stagings` are live |
| `admission_in_progress` | 409 | another process admits this request id now: retry |
| `unresolved_ref` | 422 | a ref names no branch or commit |
| `request_id_reused` | 422 | the request id was used for another command |
| `internal` | 500 | Sandcastle failed (the Store, the executor) |
| `github` | 502 | GitHub did not answer a resolve |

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
