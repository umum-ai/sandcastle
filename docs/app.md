# The App

GitHub's side of [commands by comment](github.md) and of a pull request's
[long-lived roots](roots.md): how the App is created, its credentials and
the tokens Sandcastle acts on GitHub with, the webhook that delivers the
commands and the pull requests' events to `serve`, the redelivery of the
deliveries that failed, and the replies Sandcastle publishes on their basis.

## The webhook and its signature

GitHub delivers webhooks to `serve` at `/github/webhook` under its
`public_url`. A delivery is taken only when its `X-Hub-Signature-256` is
`sha256=` followed by exactly 64 hex digits, the HMAC-SHA256 of the exact
bytes received under the instance's webhook secret (the secret area's
`github-webhook-secret`), compared in constant time. A missing or wrong
signature, or an instance without a secret, is refused 401 `{"code":
"unauthorized", "message": …}`, and nothing is recorded. The JSON is read
only after that: the same payload with its whitespace changed is other bytes,
and refused.

## Pull request deliveries

The App subscribes to `issue_comment` (commands by comment) and to
`pull_request`. A `pull_request` delivery (`X-GitHub-Event: pull_request`)
is signed, verified, logged by GitHub and redelivered as a comment's is;
of its body Sandcastle reads only `action`, `number`, the head's SHA
(`pull_request.head.sha`), `repository.full_name` and `sender`. The actions
`opened` (a PR made) and `synchronize` (a push to its head) select the
PR's roots ([roots](roots.md#selection)), answered 202 when a new
selection was recorded and 204 when nothing changed (any other action, a
stale or repeated head, no root concerned); `closed` and `reopened`, answered
204, record whether the PR is closed without merging, and its merge by hand
before its roots were applied ([root drift](root-drift.md#a-pr-merged-by-hand));
a GitHub that cannot be read
answers 502 `github_unavailable`, and the delivery is redelivered by a
later pass. The selection reads the PR from GitHub as the App: `GET
/repos/{owner}/{repo}/pulls/{N}` (its head, `base.ref`, `changed_files`),
`GET …/pulls/{N}/files` (every page of 100: each `filename`, and a renamed
file's `previous_filename`; GitHub lists at most 3,000 files, so a list
shorter than `changed_files` is cut) and `GET …/branches/{base}`, the PR
and its base branch before the files and again after.

## Creating the App

Sandcastle requires no workflow or GitHub Actions minutes in an adopting
repository. It receives webhooks and calls GitHub directly. The instance
runs deployments and schedules reconciliation. Builds run on the local
Docker host or in Cloud Build. The manifest test
`the_manifest_names_the_instance_and_asks_what_the_tokens_ask` checks the
exact permissions, which exclude Actions.
`app_tokens::a_staging_builds_and_tears_down_without_dispatching_github_actions`
checks that a create and destroy without a basis only read repositories,
even when the fake GitHub has no route for a dispatch. A repository's own
workflows may still react to events such as a push to the base branch.

[`sandcastle create-app`](cli.md#create-app) creates the App by GitHub's
manifest flow: the person's browser posts the App's manifest from the
command's local page to GitHub (`/settings/apps/new`, an organisation's
`/organizations/<org>/settings/apps/new`), the person confirms, and GitHub
sends the browser back to the command with a code, exchanged once within an
hour (`POST /app-manifests/{code}/conversions`). The manifest is all the
instance needs of GitHub:

| Field | Value |
|---|---|
| `url` (the homepage) | the instance's `public_url` |
| `hook_attributes.url` | `<public_url>/github/webhook` ([the webhook](#the-webhook-and-its-signature)) |
| `callback_urls` | `<public_url>/oauth/callback`, where a person's sign-in returns ([authentication](auth.md)) |
| `redirect_url` | the command's own address, for the code |
| `default_events` | `issue_comment`, `pull_request` |
| `default_permissions` | what the tokens ask, each at the highest level asked ([below](#the-apps-credentials)) |
| `public` | `false` |

GitHub answers with the App's id, slug, client id, client secret, webhook
secret and private key, shown once. They go, mode 0600 and only where no
file is, to

- `--bootstrap <dir>`: `github-app.auto.tfvars.json`, every `github_*`
  variable of `bootstrap/gcp`, which tofu reads by itself in the directory
  it is applied from. `.gitignore` excludes `*.auto.tfvars.json`. The App
  comes before the first apply, which takes its values: the instance's URL
  is known by then (`https://<prefix>-serve-<project
  number>.<region>.run.app`).
- `--data <dir>`: the local adapter's secret area, `github-app-id`,
  `github-app-key`, `github-app-client-secret` and `github-webhook-secret`;
  the settings' `github` lines (`url`, `web`, `client_id`, `bot`) are
  printed.

The key is RSA in PEM: PKCS#1, as GitHub gives it, or PKCS#8; both sign the
App's JWT. What is left to the person is to install the App on the
repositories of the config and the control repository, at the page the
command prints.

The fake GitHub keeps the Apps created this way beside the stand's own,
which alone is installed, signs users in and is delivered events; it knows
such an App by its JWT (`GET /app`) and refuses a manifest without the
homepage or the webhook's address (422).

## The App's credentials

Sandcastle acts on GitHub as its GitHub App, never as a user or with a
static token. The App's id and private key (RSA, PEM) are in the secret
area: `github-app-id` and `github-app-key`. `serve`, `sandcastle reconcile`
and `converge` read both when they start and refuse to start, naming the
missing file, without either; that `converge` reads the key too is the
local adapter's arrangement (one identity, one secret area for the three
processes).

With the key Sandcastle signs the App's JWT (RS256, `iss` the App's id,
issued a minute before the instance's clock for drift, expiring nine
minutes after). The JWT alone is sent to the App's own routes: a
repository's installation, minting a token, the delivery log
([below](#failed-deliveries-and-their-redelivery)). Every request under
`/repos/{owner}/{repo}/` carries that repository's installation token:

- the installation is looked up when a request first needs the repository
  (`GET /repos/{owner}/{repo}/installation`, with the JWT) and kept for the
  life of the process; a 404 there is refused as "the GitHub App is not
  installed there";
- a token is minted for the installation and the request's use (`POST
  /app/installations/{id}/access_tokens`, with the JWT and a body asking
  for that use's permissions, below) and kept with its `expires_at`, by
  installation and what it may do, so a read, a reply and a commit on one
  installation never share a token; a request that finds less than five
  minutes of it left on
  the instance's clock mints a new one first, so a token in use never
  expires and its successor is issued before it does (GitHub's live an
  hour);
- a request answered 401 (GitHub revoked or forgot the token) drops that
  token, mints a new one and is sent once more; a second 401 is the
  request's answer. The creation of a merge commit and the advance of a
  base branch are the exceptions: each is sent with the write token alone
  and never again, a 401 dropping the token and failing the call, so a
  later pass takes the PR up again through its reads ([root
  runs](root-runs.md#the-merge-commit), [the
  advance](root-runs.md#the-base-advanced-and-the-pr-merged)).

Each token asks only for what its use needs, the App's own grant being
wider than any one use ([what Sandcastle reads and
writes](github.md#what-sandcastle-reads-and-writes)):

| Use | Permissions asked | Repositories | Minted by |
|---|---|---|---|
| reads (resolving refs, a PR and its files, comments, permissions, tarballs, a test merge and its commit) | `contents`, `issues`, `pull_requests`: read | the installation's | `serve`, `sandcastle reconcile`, `converge` on the local adapter |
| the bot's replies (post, edit), and the drift issue: opened, edited (opened again when it was closed) and pinned by GraphQL `pinIssue` (on the issue's `node_id` from its read) | `issues: write` (GitHub takes it for a PR's comments too) | the installation's | `serve`, `sandcastle reconcile` |
| the drift status: a commit's status created (`POST …/statuses/{sha}`), and its combined status read | `statuses: write` alone (it covers the read) | the installation's | `serve`, `sandcastle reconcile` |
| the write token: a PR's merge commit, and the advance of its base branch to it by GraphQL `updateRefs` (`POST /graphql`, the repository's `node_id` from its read) ([root runs](root-runs.md#the-write-token)) | `contents: write` alone | the roots' repositories on the PR's installation | `serve`, `sandcastle reconcile` only, in their pass |
| an execution's reads (below) | `contents: read` | the config's repositories | the process that launches the execution, or the execution as the App |
| a root run's reads: its checkout of the merge commit ([root runs](root-runs.md#the-root-run)) | `contents: read` | the PR's repository alone, on its installation | `serve`, `sandcastle reconcile`, in the pass that starts the run; given to the run, which holds no key |
| an apply run's reads: its checkout of the merge commit ([root applies](root-applies.md#the-apply-run)) | `contents: read` | the PR's repository alone, on its installation | `serve`, `sandcastle reconcile`, in the pass that starts the run; given to the run, which holds no key |

So the App itself is granted `contents: write`, `issues: write`,
`pull_requests: read` and `statuses: write`; a mint asking for one it was
not granted is refused (422). The client writes a status or an issue only
as the App: one holding an execution's token refuses before sending. The
fake GitHub grants its App these (and `pull_requests: write`) and refuses
a write its token was not minted for as GitHub does: 403 over REST, an
error in GraphQL's answer.

`metadata: read`, which GitHub gives every installation token, is not
asked. The write token is never given to an execution: an execution's
client either holds the App's key for its reads alone (the local adapter)
or holds no key, and refuses to create a commit without one, so it never
mints the write token; its environment and arguments carry no token of
`serve`'s.

An execution that may not act as the App (on Google Cloud its identity
may not read the key under the [identity grants](gcp.md#the-identities)) reads GitHub with a token of its own,
minted for it as the App with the same installation's route and a body
that restricts it: `{"repositories": [<the names, without owner>],
"permissions": {"contents": "read"}}`, the repositories those of the
config its seq was admitted under. Such a token is never kept nor renewed:
each execution gets a new one, which lives GitHub's hour. The repositories
must all be of one installation, else the mint fails naming them (one
installation per config; a config spanning owners waits for a token per
installation), and a mint for no repository is refused. The client holding
the token sends it for those repositories only, compared in any case, and
refuses any other repository, or all of them when it was given no token,
before sending anything ("this execution has no GitHub token for
`<owner/repo>`"); it never signs a JWT, mints, or sends the App's client
secret. GitHub answers a request past the token's scope 404 for another
repository and 403 for a write.

The App's bot is the account its comments carry, `<app-slug>[bot]`, which
the instance settings name in `github.bot` (the stand's is
`sandcastle-stand[bot]`): `serve` and `sandcastle reconcile` do not start
without it. It writes the replies, edits only its own, and reads the
permissions of [commands by comment](github.md#which-comments-are-commands).

## Failed deliveries and their redelivery

GitHub records each attempt to deliver an event in the App's delivery log:
an entry with its own `id`, the delivery's `guid` (its
`X-GitHub-Delivery`, the same for every attempt of it), when it was made,
and its outcome. An attempt is delivered when `serve` answered 2xx; any
other answer is a failure, a 502 `github_unavailable` (GitHub did not
answer the permission or the pull request `serve` read) included, and so is
a `serve` that could not be reached or did not answer within GitHub's
10 s. GitHub never retries a failure itself, and keeps the log three days.

Every reconciler pass, `serve`'s loop and `sandcastle reconcile` alike
([architecture](architecture.md#the-reconciler)), redelivers what failed.
Right after reading the config it reads the log as the App (its JWT, the
secret area's `github-app-key`: `GET /app/hook/deliveries`, newest first,
page by page along the `Link` header's `next`) back to three days before
the instance's clock, stopping at the first older entry. It groups the
entries by `guid`, and for each `guid` with a failed attempt and none
delivered it asks GitHub once to deliver its newest failed entry again
(`POST /app/hook/deliveries/{id}/attempts`): one request per `guid` per
pass, however many of its attempts failed, and `sandcastle reconcile`
prints one line for each (`redelivered GitHub's delivery <guid>`). A
`guid` delivered once, on any page, is never asked for again; an entry
older than three days is never asked for. A log that cannot be read is
reported on stderr and changes nothing else of the pass; a redelivery
GitHub refuses is reported, and the next pass asks again.

GitHub sends the redelivery later, the same bytes under the same `guid`,
and `serve` takes it as any delivery. Nothing is admitted twice: a comment
whose record was written by an earlier attempt finds it and is answered
204 ([below](#replies-and-how-they-are-published)), so a `guid` redelivered
after an attempt that `serve` took but whose answer was lost admits
nothing; a create admitted on its redelivery has the composition its
comment asked for; and an old command redelivered after a newer one of its
staging was admitted is answered `superseded`
([the newest command wins](github.md#the-newest-command-wins)), no seq
allocated.

## Replies and how they are published

A pull request's roots have a reply of their own, one per PR, whose
record is of the same kind and published by the same passes; its body is
computed from the PR's record rather than from a seq, and it never ends
([roots](roots.md#the-reply-on-the-pr)). What follows is said of a
command's reply, and holds of it too where it names no command.

A command is answered 202 once its record is written. Each comment gets at
most one reply. The record, `replies/<comment id>` in the Store, is written
before the reply is first attempted, only if absent: the comment's id is
its request id, beside its surface `comment`, the actor, the basis, the
command line, `issued_at` (the comment's `created_at`, which its receipt
keeps: [the newest command wins](github.md#the-newest-command-wins)), the
reply's body, for a `create` or `destroy`
its command, and once posted, the reply comment's id. The same delivery
received again finds the record and is answered 204, nothing admitted or
posted.

A `create` or `destroy` writes its reply record first, then its receipt
(the same id), and is admitted; then its body is computed and posted. A
crash between the record and the receipt leaves a record without a
receipt, which the replies' pass admits (the same delivery again finds the
record and admits nothing); a crash after the receipt leaves the command to
the receipts' pass, and the reply's pass reads its answer. Either way the
command is admitted once, under its comment's id.

The reply of a `create` or `destroy` is posted at admission, showing its
seq converging (or the refusal): its first body is the block its admission
wrote, so an execution that another pass launched meanwhile (the
reconciler's, before the comment's admission had its answer) never passes
it, and the execution the comment's own admission launches starts only once
that first body is recorded. Then the reply is edited in place, the same comment and
never a second one, by the replies' pass as its seq moves on: each
pass computes its body again from the seq's block and edits the comment
when it changed, with no deadline of its own. A state that passed between
two passes may not be shown. While the seq waits it shows
`awaiting_approval` (the approval's id and components) or `needs_attention`
(`attention`); neither is an end, and an approval or an `unlock` over REST,
the CLI or by comment resumes the seq, whose reply goes on. The reply ends at its
seq's result as `get` shows it: `ready`; `failed` with its step, excerpt
and links; `destroyed`; or `superseded` with `superseded_by` when a newer
seq was admitted while it converged or waited. A stale command, issued
before the newest admitted one, is answered `superseded` at admission
([GitHub](github.md#the-newest-command-wins)), its reply's end. A reply showing its end, or
a refusal, is never edited again.

The end belongs to the reply's own seq: when a newer seq replaces the
journal's block (its admission on any surface, by any process, the `down`
of an expiry included) and the old seq was admitted by a comment and had
ended, the journal keeps that seq's block (`kept`) until its reply has
taken it, so a reply whose seq ended and was followed by another before the
next pass still shows its own seq's result.

`serve` posts the reply at once as the App's bot, with the issue's
repository's installation token ([above](#the-apps-credentials)). A reply that could not be posted (GitHub refused it or
did not answer within 10 s, or `serve` stopped) stays owed, and the
replies' pass posts it with no new delivery: `serve`'s background work runs
it at `serve`'s start and after each reconciler pass of its loop (every
`limits.expiry_interval`), and `sandcastle reconcile` after its pass
(`converge` never writes one). Before
posting an owed reply the pass lists the issue's (or PR's) comments: a comment by
that bot account (by login; another bot's never counts) ending with the
reply's marker line is recorded as the reply instead of
posting another (a post whose answer was lost), and recorded before the
pass edits it, so that an edit refused then stays owed on that comment. An edit owed the same way
(refused, unanswered within 10 s, or `serve` stopped) is made by a later
pass: before it, the pass reads the issue's (or PR's) comments, and a recorded reply
comment that already shows the body (an edit GitHub applied whose answer
was lost) is recorded as shown, not edited again; a recorded comment that
is not this bot's comment in the issue or PR is never edited. Only the bot's own
recorded reply comment is ever edited, and the `edited` deliveries its
edits cause are ignored like every edit.

One publisher writes a reply at a time: the record names its `holder`, the
process writing it, by the identity a receipt names its admitter with. The
first attempt (the delivery's, or a command's given with a basis) writes the
record already claimed; a pass claims it by a write conditional on the
record's generation before it moves it on. Each releases its claim once the
outcome is recorded. A claim whose holder lives is left alone by every other
publisher, however long it has been held: it is taken over only once its
holder is dead, as the `Executor` tells (a holder it cannot tell dead counts
as alive), never by time alone. So `serve` and `sandcastle reconcile` on
one Store, or two tasks of one `serve`, never write the same reply at once.
A publisher that finds the claim of a living holder goes on without it, and
leaves word on the record (`again`) unless the reply is at its end: the
holder, its claim released, reads the record and moves the reply on once
more. So what the last of the publishers that overlapped had to show is shown
by it or by the holder, with no later pass.

A POST is settled before another is made. The record notes when it began
(`posting`, on the instance's clock) before it is sent. A comment id answered
settles it as posted. GitHub's refusal (a client error status but 408, or
503) settles it as not posted: a later attempt posts again, at once. A lost
answer (none within 10 s, a holder dead during the POST, or a status that
may come after the write: a timeout, 408 or 504, a gateway's 502, another
5xx) leaves it pending: every later attempt first lists the issue's (or
PR's) comments and records the bot's comment ending with the reply's marker as the reply; while
none shows it, it posts again only once the grace, 2 minutes on the
instance's clock, has passed since the POST began. So a comment never gets
a second reply within the grace, and a reply GitHub made, or listed, late
within it is recorded, not doubled. A record is never removed.

An edit whose answer was lost the same way, or was on its way from a holder
found dead, may still be made by GitHub, over a newer one. The record keeps
since when (`posting`, beside the comment's id), and until the grace has
passed, and once after it, each pass reads the comment, also of a reply shown
or at its end, and edits it again when it shows another body than the
record's. A holder taken for dead whose edit is answered after all finds the
record moved on, and does so itself.
