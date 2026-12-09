# Root runs

The runs that plan a pull request's long-lived roots ([roots](roots.md)):
the write token, the merge commit Sandcastle makes of an approved PR, the
root runs that plan its roots on that commit and save their plans as plan
sets, and the sets of dependent roots. Their apply:
[root applies](root-applies.md).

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
takes every PR whose current id is approved and has its merge commit, and
claims the root run of each plan set that is due and has none: the record
`root-runs/<set id>` in the Store, written only when absent, so a second
pass, concurrent or later, claims none and starts none (the pass that made
the merge commit usually claims the first at once). The record is the run's
journal and lease: the PR, the approval, the head, the base and its commit,
the merge commit, the roots it plans, the claimer's process and the launch
key of its one start, then the execution that took it, then the plan set it
saved. A root run that dies is not replaced: its record stays claimed (a
later milestone plans again).

A plan set is the plans of some of the selected roots on the one merge
commit, and has its own id: the first 16 hex of SHA-256 over `plan-set`, the
approval id, the merge commit and the set's root names. The first set of an
approval holds every selected root that follows no other selected root
(`depends_on`); each selected root that follows one is planned in a set of
its own, one root to a set, once its upstream roots are applied ([dependent
sets](#dependent-sets)). With A and B following A both selected, the
approval first plans A alone.

Before it claims, the pass mints the run's token: an installation token of
the PR's repository's installation asking `contents: read` alone, limited
to that repository ([the App](app.md#the-apps-credentials)); never the
write token. The `Executor` starts the run with it (`start_root`, given the
set's id as the run's). On the local adapter the run is a process on the
instance's host, `sandcastle root-run --settings <file> --run <set id>
--launch <key>`, logging to `<data>/logs/roots-<set id>.log`, launched as
`converge` is (its mark under `<data>/logs/launches/`), with `serve`'s
environment less every `SANDCASTLE_*` variable of it, and its token in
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
`<data>/work/roots-<set id>/checkout`), and plans each root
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
(`/logs/roots-<set id>/<n>/<id>`, `n` its place in the run), its saved
plan under `plans/<set id>/<root>` in the Store and the dependency lock
file `init` wrote for it beside it, under `locks/<set id>/<root>` (none
when `init` wrote none). The set, `plan-sets/<id>`, holds the approval, the
merge commit, each root planned (its directory, whether its plan was made,
the end of its output and its link) and the exact identity of the binary
that made the plans (the binary, its version and checksum, as
`Binaries::exact` pins one for bundles), so that the apply finds that
binary again and no other. A root whose plan fails is shown failed, and the
set has nothing to apply.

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
of the old head. What a pass publishes of an apply (below) is put on the
PR's record by the same rule.

## Dependent sets

A pass plans each selected root whose selected upstream roots are all
applied (read from the applies the sets of the PR's record show), on the
same merge commit, in a set of its own by a new root run
([above](#the-root-run)): one root to a dependent set. Before it starts
that run it reads the live revision. Once every selected root is applied,
the reply says so.
