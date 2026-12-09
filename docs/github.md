# Commands by comment

Commands by comment (PRD §6.5, §11.2 for comments, §7.5 for publishing
replies): a person with write access to a repository runs `sandcastle create
[name] [svc=ref …]`, `sandcastle destroy [name]`, `sandcastle status [name]`
or `sandcastle list`, and an approver `sandcastle approve <id>`, `sandcastle
approve-config <id>`, `sandcastle apply <plan-set-id>`, `sandcastle unlock
<name> <lock-id>` or `sandcastle unlock-root <owner/repo> <root>`, from a comment
on one of its issues or pull requests,
and Sandcastle answers with one reply comment in that issue or pull
request; the reply of a `create` or `destroy` is edited in place until it
shows its seq's end. The issue or pull request is the command's basis; a
basis composes the staging with the open pull requests linked to it, and a
pull request with its head branch too ([below](#composition-from-a-basis)).
A ref may name a pull request, `svc=#N`, on every surface
([below](#pull-request-refs)). A create or destroy over MCP, REST or the
CLI may give a basis too, and is then the same command, with a comment of
its own on the basis ([below](#a-basis-on-the-other-surfaces)). The
approver's commands run the core's operations as REST and the CLI do
([below](#approvals-and-unlock-by-comment)). On the stand, GitHub is the fake GitHub
([demo/comments.md](../demo/comments.md#commands-by-comment)).
The fake serves the comment page and its form, the comments API, the
issues' and pull requests' titles, the webhook deliveries and the demo
accounts' collaborator permissions (`demo/hello`'s, on each) for every
repository it serves, not `demo/hello` alone: a comment is kept and found by
its repository and its number, and a delivery names that repository. A
`[text](url)` of an `http://` or `https://` URL in a comment's body, such as
a reply's link to full output, is a link on the page, but inside a fenced
code block (read at the top level, as a reply writes them); any other URL
stays escaped text.
The App's side of it, the webhook that delivers the comments and the
replies it publishes: [the App](app.md).

A pull request has a second reply of Sandcastle's when it changes a
long-lived root's paths: the roots its changed paths select, waiting for
approval, then their plans, applies and the PR's merge. It comes from the
PR's `pull_request` deliveries and the passes, not from a comment, and a fork's PR selecting a root is refused `fork_pr` there too
([roots](roots.md)).

## Pull request refs

An explicit override `svc=#N`, `#` and a positive decimal number
(`#[1-9][0-9]*`), of any length, names pull request N of the service's
repository, on every surface where a ref is given (a create or update over
MCP, REST, the CLI and by comment), never a branch, even one of that name. Any other override (`#0`, `#03`, `#x`) is a branch or a
commit SHA as before; a default branch is always a branch, even one named
`#3`.

At admission, like any ref, it is resolved once, with GitHub's `GET
/repos/{owner}/{repo}/pulls/{N}`, to the PR's head commit (`head.sha`),
whatever the PR's state: an open, closed or merged PR deploys its last
head, also when its head branch was deleted (GitHub keeps
`refs/pull/N/head`, and the commit is fetched by its SHA). The staging is fetched, built and deployed from that SHA, and its
composition shows `{requested: "#N", sha}` on every surface (`get`, `wait`,
`list`, the reply, `status` by comment). An update giving `#N` again
resolves it again: a head moved by a push deploys the new commit.

Refused at admission, nothing admitted, no staging created or changed and
no execution started (the receipt keeps the refusal, so the same request id
answers it again; by comment it is the reply's answer):

- a PR whose head lives in a fork, `fork_pr` (422): `#N of <repo> is a pull
  request from a fork: fork PRs are not deployed` (PRD §6.1). The head is a
  fork's when `head.repo` is null (a deleted fork) or is not `base.repo`,
  compared by repository id, else by full name in any case (a repository
  configured as `Demo/Hello` is not a fork of `demo/hello`);
- a number that names no PR of the repository (GitHub answers 404, also for
  an issue's number), `unresolved_ref`: `#N is no pull request of <repo>`;
  so is a number past `u64::MAX` (18446744073709551615): no PR has it,
  GitHub is not asked, and it is never resolved as a branch.

On the stand, `demo/hello`'s pull requests `#3`, `#4` (closed), `#5` (a
fork's), `#6` (merged) and `#11` (merged, its head branch deleted), and a
push to `#3`'s head:
[demo/README.md](../demo/README.md#pull-requests-of-demohello).

## Which comments are commands

A taken delivery is a command only when all of these hold, checked in this
order; any other is ignored (answered 204), nothing recorded and no reply:

1. its event (`X-GitHub-Event`) is `issue_comment` and its `action` is
   `created`: an edit is never a command, whatever it now reads (a
   `pull_request` delivery selects a PR's roots instead:
   [roots](roots.md#selection));
2. its `sender` is the comment's author;
3. the author is not of type `Bot` (Sandcastle's own replies included);
4. the first word of the body's first line is `sandcastle` (leading
   whitespace aside);
5. the comment's `created_at` is an RFC 3339 UTC time (`2026-12-07T10:00:00Z`,
   as GitHub gives it): the command's `issued_at`
   ([below](#the-newest-command-wins));
6. the author is in the current config's `allow`, or, for `approve`,
   `approve-config`, `apply` and `unlock` (the first word after `sandcastle`), is an
   approver ([trust](trust.md#approvers)): an approver needs no `allow`, as
   over REST. An `unlock-root` is taken from anyone who may write (7): one
   who is no approver is answered `not_approver`;
7. the author may write to the repository of the issue or pull request:
   GitHub's collaborator permission (`GET
   /repos/{owner}/{repo}/collaborators/{user}/permission`, read as the App
   with the repository's installation token:
   [its credentials](app.md#the-apps-credentials)) is `admin` or `write`.

A comment is on a pull request when its delivery's `issue.pull_request` is
set, as GitHub marks it; the same rules hold there. A permission that
cannot be read (GitHub fails, or does not answer within 10 s on the clock)
answers the delivery 502 `{"code": "github_unavailable", …}`: nothing is
recorded and no reply follows. GitHub's delivery log keeps that attempt as
failed, and a later reconciler pass has it delivered again
([the App](app.md#failed-deliveries-and-their-redelivery)), then answered
as any delivery.

On a pull request, once these rules pass, the PR is read (`GET
/repos/{owner}/{repo}/pulls/{N}`, as for [a ref](#pull-request-refs)) before
any answer:

- a fork's PR (its head is a fork's, as for [a ref](#pull-request-refs))
  runs no command: every command, `status` and `list` included, is
  answered in its reply with the refusal `fork_pr` (`demo/hello#5 is a pull
  request from a fork: commands by comment on fork PRs are not run`), and
  nothing is admitted;
- a PR that cannot be read (GitHub fails, does not answer within 10 s on
  the clock, or has no such PR) answers the delivery 502
  `github_unavailable`, as an unreadable permission does: nothing recorded,
  no reply.

## The commands

The issue or pull request is the command's basis, `owner/repo#N`. Only
the body's first line counts; its words after `sandcastle`:

- `status [name]`: the reply holds what `get` answers for the staging (the
  result block, links absolute, as REST answers it), or the refusal (`no
  staging hello-1 (not_found)`). Without a name the name is `<repo>-<number>`
  lowercased (`hello-1` for `demo/hello#1`, `hello-3` for the pull request
  `demo/hello#3`); when that is not a valid name
  (`[a-z][a-z0-9-]*`, 2 to 29 characters) the reply asks for a name.
- `list`: the reply holds what `list` answers (`stagings:` and the live
  stagings).
- `create [name] [svc=ref …]`: the core's create (PRD §6.1), as over MCP,
  REST and the CLI: the same limits, trust, approvals, refusals, update and
  supersession of a live staging. The name, when given, is the first word
  after `create` without a `=`; without one it is the basis's, as for
  `status`. Each `svc=ref` overrides a service of the config with a branch,
  a commit SHA or a pull request `#N` ([below](#pull-request-refs)),
  resolved at admission; the services not overridden are composed
  [from the basis](#composition-from-a-basis): a linked pull request, a
  pull request basis's head branch, else the default branch.
- `destroy [name]`: the core's destroy, the name as for `create`.
- `approve <id>`, `approve-config <id>`, `apply <plan-set-id>`,
  `unlock <name> <lock-id>`, `unlock-root <owner/repo> <root>`: the core's operations of those names, with REST's rules and answers
  ([below](#approvals-and-unlock-by-comment)); another number of words is
  answered with what is wrong (`sandcastle approve` takes one id, not 2),
  nothing run.
- anything else is answered with what is wrong, and nothing is admitted: no
  command, `status` or `destroy` with more than one name, an invalid name, a
  word after the name of a `create` not of the form `svc=ref` (`hello=`,
  `=main`, `feature`), a service the current config does not have, a service
  given twice, `list` with an argument, an unknown verb. A ref is never
  refused here: what the core refuses of it (`unresolved_ref`, `fork_pr`)
  is the reply's answer, as below.

A `create` or `destroy` is admitted under the comment's id as its request
id, with the surface `comment` and the issue or PR as its basis
(`receipts/<comment id>`, its command's `basis`): a refusal at admission (the core's
codes of [REST's table](rest.md#errors), `bound_elsewhere` among them) is
its reply's whole answer, and nothing is admitted. A comment whose id is
the request id of another command (sent over MCP, REST or the CLI with that
id) is refused `request_id_reused`, as a retry with another command is,
changing neither command. A `destroy` of a destroyed staging is answered
with its `destroyed` block, as on the other surfaces, and the journal keeps
that block under the comment's id (`answered`) until its reply has taken
it: the same comment admitted again (its receipt's answer lost) is
answered with it even once a create made the name live, and destroys
nothing; two such comments each keep their own.

### The newest command wins

A comment's `create` or `destroy` is issued at its `created_at`, which its
reply record and its receipt keep (`issued_at`), also when `serve`'s pass
admits a record left without its receipt. A command over MCP, REST or the
CLI is issued when its receipt is written, on `serve`'s clock. The journal
of each name keeps a watermark across its incarnations: the newest second a
command was admitted in, and the greatest comment id admitted in that
second (GitHub numbers comments in the order it creates them). The
conditional write that would admit a `create` or `destroy` decides with the
watermark it reads (PRD §7.4):

- a command of an older second is stale, whatever its surface;
- in the same second, a comment whose id is below the kept comment id is
  stale;
- in the same second, a command of another surface is not stale, nor is a
  comment beside one: such a command leaves the kept comment id as it is,
  and a newer second replaces both.

A stale command ends `superseded`: its receipt's state (not `rejected`),
its answer the refusal `superseded`, whose message names the newest seq
and both times; its reply says so and is never edited again. It allocates
no seq and changes nothing: the composition, the seq and its execution
stay. So a delivery that failed and comes again after a newer command was
admitted (the same comment, or a lower comment id of the same second) never
replaces that command, and the same delivery once more is answered 204.
`serve` trusts GitHub's clock for comments and its own for the other
surfaces: a command over REST sent within a second or two after a comment
whose `created_at` GitHub stamped ahead of `serve`'s clock is stale.

A reply quotes the command (`> sandcastle list`), then the answer as a YAML
block or the reason in a sentence, and ends with the line `<!--
sandcastle-reply: <comment id> -->`. The YAML block of a `create` or
`destroy` is its seq's result block as `get` answers it (links absolute),
`basis` included.

## Composition from a basis

A `create` with a basis (by comment, or given over MCP, REST or the CLI)
composes the staging from it (PRD §6.1). Per service of the config, in this
order:

1. an explicit override `svc=ref` wins;
2. else the newest open pull request of the service's repository **linked**
   to the basis: `requested` is `#N` and `sha` its head commit now;
3. else, on a pull request basis, the service's repository's **branch**
   named like the basis PR's head branch: `requested` is the branch name and
   `sha` its commit now;
4. else the service's default branch.

A pull request is linked to the basis when it is open, its head is not a
fork's (as for [a ref](#pull-request-refs)), it is a PR of the service's
repository, and its body names the basis after one of GitHub's closing
keywords (`close`, `closes`, `closed`, `fix`, `fixes`, `fixed`, `resolve`,
`resolves`, `resolved`, in any case, as a word of its own, an optional `:`
and whitespace after it) as `owner/repo#N` (the repository in any case),
or as `#N` when the PR is of the basis's own repository; the number ends
there (`#70` names no `#7`, `#07` none). A closed or merged PR, a fork's, or
one naming the basis without a closing keyword (`Refs demo/hello#7`) is
not linked. Of several linked PRs of one repository the newest wins: the
one created last, the highest number. At admission each service's
repository is read once for its open PRs (GitHub's `GET
/repos/{owner}/{repo}/pulls?state=open`, every page of 100), on an issue
basis and a pull request basis alike, and also when overrides name every
service of it: a create with a basis whose read fails is refused. The stack is never composed from a
linked PR, nor from a branch named like the head: it stays on its default
branch, even when a service of the stack's own repository takes a linked
PR.

For a pull request basis the basis PR is read (`GET
/repos/{owner}/{repo}/pulls/{N}`, whatever its state: open, closed or
merged; only for a basis the delivery marked as a pull request, which the
recorded command keeps, so an issue's create never asks GitHub for a PR)
for its head branch's name (`head.ref`, say `pr-greeting`); step 3 looks
up that branch (`GET /repos/{owner}/{repo}/branches/{name}`). Only a branch
matches: a name of hex digits (`decade12`) is never taken as a commit SHA
or a SHA prefix. So a service of the PR's own repository deploys the PR's
head branch unless another open PR of it says `Fixes #<the basis>`, and
another service whose repository has a branch of that name deploys it.

Only a branch that does not exist, or no linked PR, falls through to the
next step: a read that fails (GitHub errors or does not answer within 10 s
on the clock) of a repository's open PRs, of a branch, or of the basis PR
refuses the command at admission with `github`, nothing admitted, and the
reply carries the refusal; a fork's PR as the basis is refused `fork_pr`
there too (a comment on it never gets that far).

Every ref resolves once, at admission, as every ref does: a linked PR
opened, closed or pushed to after the admission does not change that seq;
a `create` again composes anew. A command recovered after a crash before
its admission ([the App](app.md#replies-and-how-they-are-published)) keeps its
basis and resolves its refs at the admission that recovery makes.

Composition follows the command's own basis: an update over MCP, REST or
the CLI without a basis of a staging bound to an issue or PR composes from
overrides and default branches, and the staging keeps its basis.

On the stand: [demo/pulls.md](../demo/pulls.md#linked-pull-requests-on-the-stand).

## Binding

A staging created with a basis (a create of a new name, or of a destroyed
one, by comment or with a basis given over MCP, REST or the CLI) is bound
to its issue or pull request for its incarnation: `basis: owner/repo#N` in
its result block (`get` and `wait` over MCP, REST and the CLI; `status` by
comment) and in its entry of `list` (every surface, by comment too), until
a destroy ends it, the `down` of an expiry included; from then the name is
free for any basis. A staging created without a basis has `basis: null`,
and so has `wait`'s block of a superseded seq.

- A `create` or `destroy` with another basis (by comment, or given over
  MCP, REST or the CLI) that names a live bound staging is refused
  `bound_elsewhere`, its message naming the basis it is bound to
  (`staging hello-3 is bound to demo/hello#3 until it is destroyed`), and
  nothing changes and no comment is written: between issues, between pull
  requests, and between an issue and a pull request alike.
- An update or destroy without a basis (over MCP, REST or the CLI) of a
  bound staging is admitted; the staging keeps its basis, and no comment
  is written.
- A command with a basis may update or destroy a live staging created
  without one: it stays unbound. The command's basis is not the staging's
  binding: the command's comment still goes to the basis it named.
- An update from its own basis keeps the basis.

### When the basis closes

Each reconciler pass (PRD §7.5; `serve`'s and `sandcastle reconcile`'s)
reads the state of the basis of every live bound staging whose create has
had no automatic `down` yet (GitHub's `GET /repos/{owner}/{repo}/issues/{N}`,
which answers for an issue and a PR alike; a merged PR is `closed`). When it
is closed, the pass queues the core's `down` for that create, as expiry
does, and starts it; the staging then ends `destroyed`, before its
`expires_at`, and leaves `list`. One automatic `down` per create, of
expiry or of a closed basis: one that ended `failed` is not queued again,
and a new create on the same basis, while it is still closed, gets its own
from a later pass.

- A staging in `needs_attention` is skipped, as expiry skips it. Unlike
  expiry, a create that still converges does not wait for its end: the
  `down` supersedes its seq, as a destroy would, and its execution hands
  over to the `down`; a staging whose `destroy` converges gets none.
- A read that fails, or goes unanswered within 10 s on the clock, skips
  that staging until the next pass; the pass goes on with the others.
- The `down` is written only while the staging still has the binding, the
  incarnation and the seq the pass read before it asked GitHub: when a
  newer command (an update, a destroy and a rebind, another pass's `down`)
  won meanwhile, that read admits nothing, and the next pass reads again.
- No comment is written for this `down`, on the basis or elsewhere.
- Reopening the basis brings nothing back: a destroyed staging stays
  destroyed. A `create` on the reopened basis is bound to it as before and
  stays live.

On the stand: [demo/pulls.md](../demo/pulls.md#a-closed-basis-on-the-stand).

## A basis on the other surfaces

`create` and `destroy` over MCP (`basis`), REST (the create's body field
`basis`; destroy's query parameter `?basis=owner/repo%23N`) and the CLI
(`--basis owner/repo#N`) take an optional basis. The core parses it once:
`owner/repo#N`, an owner and a repository of `[A-Za-z0-9._-]` and a
positive decimal number (`#0` and `#03` are none), else `invalid_basis`,
nothing written. With one,
the command is the one a comment on that issue or pull request gives:

- a create's name may be left out: it is the basis's `<repo>-<N>`, as by
  comment (destroy's name stays required);
- the staging is bound as [above](#binding), and `bound_elsewhere` applies;
- at admission GitHub is asked what the basis is (`GET
  /repos/{owner}/{repo}/issues/{N}`, which answers for an issue and a
  pull request alike): one it shows neither for (404 or 410: no such
  number, or a repository Sandcastle may not read) is refused
  `unknown_basis`, a fork's pull request `fork_pr`, and a read that fails
  or goes unanswered within 10 s `github`; a pull request composes as by
  comment ([above](#composition-from-a-basis)), explicit overrides
  winning, its head read once for the fork check and the composition;
- the actor needs only to be in `allow`, as for every command on these
  surfaces: no permission on the basis's repository is read.

The basis is part of the command its receipt records: a retry of the
request id is compared with the receipt before GitHub is asked anything,
so the same command (basis included) gets its first answer (also while
GitHub is down, or after the staging changed), and another command under
that id (another basis, even one no longer readable) is
`request_id_reused`.

An admitted command with a basis writes one comment on it, as the bot,
which follows its seq as a reply to a command by comment does
([the App](app.md#replies-and-how-they-are-published)): it quotes the command
(`> create hello-3 web=main by demo-agent over the CLI`), shows the seq,
and is edited in place by `serve`'s pass (`awaiting_approval`,
`needs_attention`) until it shows the seq's end; a destroy's ends on
`destroyed`. Each command writes its own comment; the earlier commands'
comments are left as they are. A retry of the same request id writes no
second comment. A command without a basis writes no comment, even on a
bound staging, and a refused command writes none: its answer is the
refusal.

Its record is `replies/request-<request id>` and its marker line
`<!-- sandcastle-reply: request-<request id> -->`, apart from a comment's
`replies/<comment id>`: a numeric request id equal to a comment's id names
another record and another comment, while the receipts stay one namespace
(the comment's command, under the same id, is then answered as that
receipt says: its replay, or `request_id_reused`). The same command is
the operation, the name, the overrides and the basis (PRD §6.1), whether
or not the delivery said the basis is a pull request. When both follow the
same seq, each shows that seq's end: the journal keeps the end until both
records hold it, and a record moved on only after the other took the end
and the journal let it go shows the end the other holds. The record is written,
claimed by its process, before the receipt; a crash before its first
post leaves it to the replies' pass (`serve`'s or `sandcastle
reconcile`'s), which posts it.

## Approvals and unlock by comment

`sandcastle approve <id>`, `sandcastle approve-config <id>` and `sandcastle
unlock <name> <lock-id>` run the core's `approve`, `approve-config` and
`unlock` (PRD §6.1, §11.1; [trust](trust.md#approvals)) as the comment's
author, with the rules and answers of REST and the CLI: an account that is
no approver is refused `not_approver`, and every other refusal is REST's
(`unknown_approval`, `unknown_config`, `stale_config`, `already_current`,
`config_problems`, `not_found`, `not_waiting_on_lock`, `wrong_lock`,
`stale_lock`), changing nothing. The reply quotes the command, then shows
the answer as REST answers it (YAML: the approval with its components and
the stagings restarted; `{id, commit}`; `{name, seq, lock}`) or the
refusal, and is never edited after. An approval by comment restarts the
stagings waiting on it as over REST (PRD acceptance criterion 7), and the
replies of their commands move on to their end. These commands are taken
from an author in `allow` or among the approvers ([above](#which-comments-are-commands));
every other rule holds: not a bot, write permission, a fork's PR answered
`fork_pr`, nothing run.

`sandcastle approve <id>` of a PR's root approval id approves that PR's
roots ([roots](roots.md#approval)) and is taken only on that PR: on an
issue or another PR it is refused `wrong_basis`, of a void id
`void_approval`, on an instance on Google Cloud `roots_unsupported`, each
in the command's reply, changing nothing. The reply shows the answer
`{id, basis, head, base, base_sha, roots, by}`; the PR's roots reply shows
the approval, and later its merge commit.

The comment's id is claimed before anything runs: its reply record is
written first (`replies/<comment id>`, the command beside it), then the
operation runs, then its answer is recorded and posted. The same delivery
received again finds the record and is answered 204: it replays its first
answer (the reply already holds it) and runs nothing again, even when the
target changed since (a refused `approve-config` of an id that became
pending later approves nothing; a new comment does). A `serve` that stops
between the claim and the recorded answer (the points `after-reply-record`,
`after-unlock` and the like) leaves the record without an answer:
`serve`'s pass never runs it again, and posts a reply saying that the
command may not have run, that its effect should be checked (`sandcastle
config`, `get` or `sandcastle status <name>`) and that it can be repeated
by a new comment. An `apply` is the exception: its admission records the
comment, so the pass answers it from that record
([root applies](root-applies.md#apply)).

`sandcastle apply <plan-set-id>` applies a plan set of a PR's roots
([root applies](root-applies.md#apply)) and is taken only on that PR: on an issue or
another PR it is refused `wrong_basis`, of an id no PR shows
`unknown_plan_set`, of a void set `void_plan_set`, of one with a failed plan
`nothing_to_apply`, of one already started `plan_set_applied`, of one
holding a root another PR holds `root_held` naming that PR ([root
locks](root-locks.md#the-holds)), each in the
command's reply, changing nothing. The reply shows the answer `{id, basis,
roots, by}`; the PR's roots reply shows the apply as a pass publishes it.

`sandcastle unlock-root <owner/repo> <root>` releases the hold of a
long-lived root ([root locks](root-locks.md#unlock)), kept apart from a
staging's `unlock <name> <lock-id>`. It is taken only on a pull request
(on an issue it is answered so, nothing run), a fork's answered `fork_pr` as
any command; on a PR of another repository than the root's it is refused
`wrong_basis`, of a root no PR holds `root_not_held`, while the holding
apply has a root with no outcome `root_applying`, from anyone but an
approver `not_approver`, each changing nothing. The reply shows the answer
`{repo, root, pr, set, by, at, replanned, approval}`; the holding PR's roots
reply shows the release. Like an `apply`, its release records the comment:
a reply whose command ran and whose answer was lost is answered from that
record, and the comment taken again answers the same.

On the stand: [demo/comments.md](../demo/comments.md#approvals-by-comment-on-the-stand).

## What Sandcastle reads and writes

Every request under `/repos/{owner}/{repo}/` carries an installation token
asking only for what its use needs ([the App](app.md#the-apps-credentials)),
so the App's wider grant widens none of them:

- reads, with the read token (`contents`, `issues` and `pull_requests`
  read): the repository, a branch, a commit, a tarball of a commit, a pull
  request (with its `mergeable`, `merge_commit_sha` and head and base), its
  changed files, the open pull requests, an issue, an issue's or PR's
  comments, a collaborator's permission, a commit of the Git database
  (`GET …/git/commits/{sha}`: its tree and parents), and the compare of
  two commits (`GET …/compare/{base}...{head}`: its `status`, whether a
  merged PR's base still holds its head);
- the bot's replies, with the reply token (`issues: write`): posting a
  comment on an issue or PR and editing its own;
- the drift issue, with the same reply token: opening it (`POST
  …/issues`), editing it and opening it again (`PATCH …/issues/{number}`),
  and pinning it (GraphQL `pinIssue`); the repository's issues are listed
  with the read token;
- the drift status, with a token of its own (`statuses: write`): creating
  a commit's status (`POST …/statuses/{sha}`) and reading its combined
  status (`GET …/commits/{sha}/status`);
- the merge commit of a PR's approved roots, with the write token
  (`contents: write`, limited to the roots' repositories on the PR's
  installation; `serve` and `sandcastle reconcile` only): `POST
  …/git/commits` of the test merge's tree with two parents, which moves no
  ref ([root runs](root-runs.md#the-merge-commit)), and, once every root is
  applied, the advance of the PR's base branch to it, fast-forward only,
  by GraphQL `updateRefs` (`POST /graphql`, [root
  runs](root-runs.md#the-base-advanced-and-the-pr-merged));
- an execution's reads, with its own token (`contents: read`, limited to
  the config's repositories).

Sandcastle moves no other branch; a base branch someone else moved is
never overwritten.
