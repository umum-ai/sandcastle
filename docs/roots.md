# Long-lived roots

Sandcastle's second job (PRD §14): it takes the place of Digger for an
adopter's long-lived infrastructure roots. This document holds what is
built: the config's `roots`, the selection of a pull request's roots from
the paths it changes, the PR's record and its approval id, an approver's
approval of that id, the merge commit Sandcastle makes of the approved PR
with its write token, the root run that plans the approved roots on that
merge commit and saves their plans as a plan set, and the reply on the PR.
Nothing is applied yet, and nothing merges: `apply` and the merge are the
milestone's later parts ([roadmap](roadmap.md)).

## The config's roots

`roots` of the config (PRD §12) is a list; each entry is a mapping:

```yaml
roots:
  - {name: network, repo: acme/infra, path: roots/network,
     include: ['modules/shared/**']}
  - {name: app, repo: acme/infra, path: roots/app, depends_on: [network]}
```

- `name`: the root's name, of letters, digits, `-` and `_`, given to one
  root only;
- `repo`: `owner/name`, a repository of `repos`;
- `path`: the root's directory, relative to the repository's root (no
  empty part, no `.` or `..`);
- `include` (optional): glob patterns of paths that count as the root's
  code too, counted from the repository's root, so they may name paths
  outside the directory (a shared module). A pattern matches a path part
  by part: `*` any characters within a part, `?` one, `**` any number of
  parts, none included (`modules/**` matches every file under `modules/`;
  `modules/vpc` only that path). None: the directory alone;
- `depends_on` (optional): the names of the roots it follows.

Each of these is a problem of the config, judged where the config's other
problems are (`Config::parse` in `sandcastle-core`): by `sandcastle
validate`, in the pending config (`GET /v1/config`, `sandcastle config`)
and by `approve-config`, which refuses a config with problems
(`config_problems`):

- a malformed entry, named by its place (``roots[3]: missing field
  `path` ``), or `roots` that is no list; a malformed entry takes no part
  in the checks below nor in selection;
- a root in a repository `repos` does not list (`roots.<name>: repo <repo>
  is not listed in repos`);
- a `depends_on` naming no root (`roots.<name>.depends_on: <name> names no
  root`);
- a cycle of `depends_on`, named along it (`roots: depends_on makes a
  cycle: a → b → a`).

The roots are in `depends_on` order when each comes after every root it
follows, and otherwise in the config's order.

## Selection

A `pull_request` delivery ([the App](app.md#pull-request-deliveries)) of
action `opened` or `synchronize` selects the PR's roots
(`roots/event.rs`), on the config in effect (`config/current`): a root that
only a pending config lists selects nothing until an approver makes that
config current; then the PR's next delivery (a push) selects it. Without
a config approved, or for a repository with no root and a PR with no
record, nothing happens (204); a head that selects no root of a PR that
never selected one is recorded, with no reply (204).

1. The PR's current head, base branch and count of changed files are read
   from GitHub (`GET /repos/{repo}/pulls/{number}`), never from the
   delivery's body. A delivery whose head (`pull_request.head.sha`) is not
   that head is stale (a late `opened` of an earlier head, a redelivery of
   an earlier `synchronize`) and changes nothing; so does one whose head
   the PR's record has already (the same delivery twice).
2. The base branch's commit is read with the PR (`GET
   /repos/{repo}/branches/{base}`), then the PR's files (`GET
   /repos/{repo}/pulls/{number}/files`, every page of 100), then the PR
   and its base branch again: when the head, the base branch or its commit
   moved meanwhile, the files are read again, up to five times, so that
   the head, the base and the paths recorded describe one revision, read
   alike before and after its files.
3. The changed paths are each file's `filename` and, for a renamed file,
   its `previous_filename`: a file renamed out of a root's directory
   selects it.
4. A root of the PR's repository is selected when a changed path is under
   its directory or matches one of its patterns. A root is never added for
   following a selected one: a PR changing only an upstream root's paths
   selects that root alone. When GitHub listed fewer files than the PR
   changes (it lists at most 3,000), every root of the repository is
   selected, and the reply says why.
5. The selection is ordered by `depends_on`.

The PR's record is read before GitHub is, and written conditionally on
that read: when another delivery wrote it meanwhile (a newer head's, or
the same delivery taken twice), the write fails and the delivery is taken
again from the start, where it is stale or handled. A revision read
earlier never replaces one recorded later, though the delivery of the
older head reached its write last.

A GitHub that cannot be read (or a head or base that moved on each of five
reads) answers the delivery 502 `github_unavailable`, and a record written
by other deliveries on each of three attempts 500 `conflict`: GitHub logs
the failure and the next reconciler pass redelivers it ([the
App](app.md#failed-deliveries-and-their-redelivery)).

## The PR's record and its approval id

`root-prs/<owner>.<number>.<repo>` in the Store holds the PR's last
selection: its basis (`owner/repo#N`), the head it is of, the base branch
and that branch's commit, the number of the selection (1 for the first,
one more for each later one), the roots in `depends_on` order, whether
the list was cut, the selected roots' definitions as the config in effect
gave them at that selection (`name`, `repo`, `path`, `include`,
`depends_on`: an approval plans these, whatever a config approved later
says), whether the head is a fork's, the approval id, the
ids made void, and whether a selection of it ever selected a root. It is
written for each new head of a PR of a repository with roots,
conditionally on the generation read, also for a head that selects no
root: a newer head's write, whatever it selects, makes an older head's
delivery read before it lose its write. A PR that never selected a root
has a record that says so and no reply.

The approval id is the first 16 hex of SHA-256 over the basis, the head,
the base's commit and the selection's number: it is bound to the head and
the base, and no other head or base has it; the number keeps a head the
PR returns to (a force-push back to an earlier head on the same base) from
getting an id a push made void. A PR that selects no root, or a fork's, has none. A new head makes the
id void: the record keeps it among the void ids and holds the new head's
selection and id; so does a base moved under an approved id, found by a
pass ([below](#the-merge-commit)). The record also holds the approval of
its current id once given: the id, the approver, when, and then the merge
commit made or that the PR cannot be merged, and then the plan set of its
root run ([below](#the-plan-set)).

A fork's PR (its head in another repository, or in none) that selects a
root is refused `fork_pr`, as commands by comment on fork PRs are
([github](github.md#which-comments-are-commands)): its record holds the
selection and no id, its reply the refusal.

## Approval

An approver ([trust](trust.md#approvers)) approves a PR's current id with
the one verb of approvals: `sandcastle approve <id>` by comment on the PR
([github](github.md#approvals-and-unlock-by-comment)), `POST
/v1/approvals/{id}` over REST ([rest](rest.md)) and `sandcastle approve
<id>` with the CLI ([cli](cli.md)). An id found among the PR records'
current or void ids is a root approval; any other id goes on to the trust
approval as before ([trust](trust.md#approvals)). MCP has no tool that
approves: an agent asks a human.

Refused, changing nothing (the code of each in REST's table):

- `not_approver`: an account outside `SANDCASTLE_APPROVERS`, also one of
  the config's `allow`;
- `void_approval`: an id a push, or a moved base, made void;
- `wrong_basis`: a comment on another issue or PR than the id's own;
- `fork_pr`: a comment on a fork's PR, as every command there
  ([github](github.md#which-comments-are-commands));
- `roots_unsupported` (REST 501): an instance on Google Cloud, where roots
  do not run yet; by comment in the command's own reply. The PR's record,
  approval and roots reply stay as they were, and no pass makes anything
  of it.

Otherwise the approval is recorded on the PR's record (conditionally on
the generation read; an approval already recorded answers the same again,
nothing new), the PR's roots reply is edited to show it, and `serve`'s
background loop, waiting, runs a pass at once, which makes the merge
commit and starts the root run ([below](#the-root-run)). The answer names the
id, the PR, the head, the base branch and its commit, the roots and the
approver.

## The write token

The merge commit is the one thing Sandcastle writes to a repository's
contents, with a token of its own: an installation token asking for
`contents: write` alone, limited to the roots' repositories (those of the
config's roots) on the PR's own installation, so a config whose roots
span installations still gets one for the PR's. Only `serve` and
`sandcastle reconcile` mint it, in their pass, and never keep it apart
from their own client's tokens; an execution never holds it. On the
local adapter `converge` holds the App's key for its reads alone: no
step of an execution mints the write token or creates a commit. On Google
Cloud it holds no key, only a read-only token limited to the config's
repositories, and its client refuses to mint or create a commit ([the
App](app.md#the-apps-credentials)).

## The merge commit

Each pass of `serve` or `sandcastle reconcile` takes every PR whose
current id is approved and that has neither a merge commit nor an answer
that it cannot be merged. It reads the PR on GitHub, then its base
branch's commit:

- a head other than the recorded one (a push whose delivery has not come
  yet) makes nothing: its delivery makes the id void;
- a base branch or commit other than the recorded one makes nothing under
  the id: the PR's selection is taken again on the moved base, its changed
  paths read again although its head is the recorded one, so the roots
  selected follow those paths; the old id goes void, and a new id is made
  only when roots remain selected. The reply shows that selection;
- a mergeability GitHub has not computed yet (`mergeable` null), a test
  merge without its commit, or a test merge commit whose parents are not
  the recorded base commit and head (GitHub lags behind a move) is waited
  for: nothing is made or reported, the pass goes on with the other PRs and
  stagings, and a later pass takes the PR up again;
- `mergeable: false`: the approval is recorded as unmergeable and the reply
  says the PR cannot be merged onto its base; nothing is made;
- else Sandcastle creates its own commit (`POST
  /repos/{owner}/{repo}/git/commits`) of the test merge's tree, with the
  base commit and the head as its parents, using the write token, and
  records its SHA on the PR's record. Creating it moves no branch: the base
  branch stays where it was and the commit is on no branch.

A push delivered while the merge commit is pending voids the id. Its
reads of GitHub done and the write token in hand (held, or minted then),
the pass reads the PR's head and base branch again, then the PR's record,
and makes nothing if either changed; nothing is awaited between that read
of the record and the create, which is sent with that token alone. A
token GitHub refuses is dropped and the create is not sent again: a later
pass takes the approval up through the same reads. A push landing while
the create is on its way still finds the pass's write of the record
conditional on the generation it read, so a commit made meanwhile under
the old id is never recorded; it stays on no branch, where it changes
nothing.

## The root run

Each pass of `serve` or `sandcastle reconcile`, after the merge commits,
takes every PR whose current id is approved, has its merge commit and no
plan set, and claims the approval's one root run: the record
`root-runs/<approval id>` in the Store, written only when absent, so a
second pass, concurrent or later, claims none and starts none (the pass
that made the merge commit usually claims it at once). The record is the
run's journal and lease: the PR, the approval, the head, the base and its
commit, the merge commit, the roots it plans and those that wait, the
claimer's process and the launch key of its one start, then the execution
that took it, then the plan set it saved. A root run that dies is not
replaced: its record stays claimed (a later milestone plans again).

It plans each selected root none of whose upstream roots in the selection
waits for its apply. Nothing selected is applied yet, so a root whose
`depends_on` names another selected root waits: with A and B following A
both selected, the approval plans A alone and B waits for A's apply.

Before it claims, the pass mints the run's token: an installation token of
the PR's repository's installation asking `contents: read` alone, limited
to that repository ([the App](app.md#the-apps-credentials)); never the
write token. The `Executor` starts the run with it (`start_root`). On the
local adapter the run is a process on the instance's host,
`sandcastle root-run --settings <file> --run <approval id> --launch <key>`,
logging to `<data>/logs/roots-<approval id>.log`, launched as `converge`
is (its mark under `<data>/logs/launches/`), with `serve`'s environment
less every `SANDCASTLE_*` variable of it, and its token in
`SANDCASTLE_GITHUB_TOKEN`; it reads the instance settings and the Store
and opens nothing of the secret area: not the App's key, the webhook
secret, the signing key or the link password. On Google Cloud an approval
is refused (`roots_unsupported`) and no run starts.

The run takes its lease only while the record names its launch key and no
execution holds it, in a write conditional on the generation read. It
reads the config in effect for its binary (as a staging's apply resolves
it: the shipped `tofu`, a kept or a downloaded binary), checks the merge
commit out with its token as a run checks out any commit (GitHub resolves
the SHA to itself, then its tarball is unpacked under
`<data>/work/roots-<approval id>/checkout`), and plans each root
([`IacRunner::plan`](architecture.md)) in that root's directory of a fresh
copy of the checkout under the root's own work directory, the checkout
itself never written to: `init`, then `plan -out=<file>` with the backend
the root's own code declares, nothing overriding it: no override file, no
`-backend-config`, `-state=`, `-lock=false` or `force-unlock`, no variable
of a staging; the tool's data directory and plugins go under the run's own
directory, and the plan file outside the root's directory. The copy keeps
the tree's layout, so a root's relative modules resolve as in the commit;
the dependency lock file `init` writes in its working directory (neither
binary puts it anywhere else, and `plan` reads it there) is written in the
copy, so a root adding a provider still plans and the checkout stays as
the merge commit has it. A backend's relative path would point into the
copy: a root's state file is named by an absolute path. So a second run of the same
root reaches the same state; the place and the credentials of that
backend must be reachable from the instance's host and that environment
(the skill `adopt-sandcastle` tells an adopter). A checkout or a binary
that fails fails every root of the run with that error.

## The plan set

Each root's output is kept behind a link to full output
(`/logs/roots-<approval id>/<n>/<id>`, `n` its place in the run), its
saved plan under `plans/<plan-set id>/<root>` in the Store. The set,
`plan-sets/<id>`, holds the approval, the merge commit, each root planned
(its directory, whether its plan was made, the end of its output and its
link) and each root waiting with the upstream roots it waits for; its id
is the first 16 hex of SHA-256 over the approval id and the merge commit.
A root whose plan fails is shown failed, and the set has nothing to apply.

The run saves the set and names it on its record, and ends there: it
writes nothing of the PR, and its token, which reads contents alone, cannot
read the PR. A pass of `serve` or `sandcastle reconcile` puts the set on the
PR's record, and makes the reply owe it, only while the approval, the head
and the merge commit the run was given are still the PR's current ones, the
head read live from GitHub on the App's side just before the write (a write
conditional on the generation read). A push voids the id and empties the
approval once delivered; a push whose delivery has not come yet keeps the
live head off the run's head, so nothing is published meanwhile. Either way
the set stays in the Store and is no PR's plan. A reply that shows a plan
set is checked against the live head again each time it is posted or
edited: an edit GitHub refused after the set was put on the record is
written by a later pass only while the PR's head is still the record's, so
a push between the two passes, its delivery not come yet, shows no plan
of the old head.

## The reply on the PR

A PR's roots have one reply comment, a record of `replies/` like a
command's ([the App](app.md#replies-and-how-they-are-published)), of the
surface `roots`, its key and marker `roots-<owner>.<number>.<repo>`. It is
made with the PR's first selection and posted at once by `serve`; each
later selection edits the same comment in place. Its body is computed from
the PR's record, so a post or an edit GitHub refused stays owed and the
next pass of `serve` or `sandcastle reconcile` publishes it from the
record, with no new delivery and no originating comment. The reply never
ends: it is owed whenever it does not show its body, and computed again
from the record on each publication. The record and the reply are two
writes: before it lists the replies, each pass makes every PR's reply owe
its record (made when missing, its body replaced and marked not shown when
it shows another), so a selection recorded by a `serve` that stopped
before writing its reply is published by the next pass, a first one
posted, a later one edited in place.

It shows the head and, onto the base branch, the base's commit; the
selected roots, numbered in `depends_on` order; and that they wait for an
approver's approval under the id. Once the id is approved it shows the
approver and that Sandcastle makes the merge commit of the head onto the
base; then the merge commit's SHA, that the base branch is not moved, and
that the roots wait for their plan by a root run; then the plan set: its
id and merge commit, each root planned with its directory, `planned` or
`plan failed` and a link to the whole on a line of its own, then the end of
its output in a fenced code block at the top level (its fence longer than
any run of backticks in the output, so no line of a plan ends it), each root
waiting for the apply of its upstream roots, and that the plans are saved
under the set's id, or that it has nothing to apply and which plan failed;
or, for an unmergeable PR, that it cannot be merged onto its base and
nothing is planned. The excerpts are budgeted over the whole comment: past
60,000 characters (GitHub takes 65,536), each is cut alike to its end,
marked `[…]`, so every root keeps its status and its link; the body is
measured as rendered, fences included, and cut again while it is over. A mergeability not computed yet is never shown as a conflict.
The ids a push or a moved base made void are shown struck through. A PR left selecting no root is told that no root is
selected any more, with no id. A fork's PR that selects a root shows the
refusal `fork_pr`. A PR that never selected a root gets no comment.
