# Trust of the stack and the services' modules

An allowed caller can choose service code that runs in a build and in the
staging. Infrastructure code runs with the deployer's privileges, so every
component needs human approval before the first build. Changing even a
local module can invalidate trust. A matching branch name proves nothing.

## The stack's component

The stack is one component, role `stack`: its entry directory (`stack.path` in
`stack.repo` at the SHA resolved at admission) with its local module closure,
every directory that a `module` call's local source (`./…`, `../…`, resolved
against the calling directory) names in the entry directory and, transitively,
in the directories so reached. The calls are read from the files the config's
binary reads ([below](#the-files-each-binary-reads)) directly in each such
directory (`*.tf`, `*.tofu` as HCL, `*.tf.json`, `*.tofu.json` as JSON) and,
for the entry directory, from the test files its `init` reads
(`*.tftest.hcl`, `*.tofutest.hcl` and their `.json` forms, in it and in its
`tests/`), where a `module` block inside a `run` block is a call too: no
other (a hidden file or an editor's backup is not read, as both binaries skip
it). A local source's `\` is read as `/`, as both binaries read it. A JSON
file is read in every form HCL's JSON syntax allows (an object or an array at
each level, a block type repeated in an object declaring the blocks of each);
a form the reader does not recognise is refused, never skipped. Each `module`
block with a `source` is an edge; a block in an override file (`override.*`,
`*_override.*`, the name without its extension) may lack `source`, inheriting
it, and one with a `source` is an edge as well (both sources stay in the
closure). The component's files are every regular file under each of its
directories (the entry directory's provider lock file included), but for
OpenTofu's own files under Terraform. Its digest is
SHA-256 over the role, each file's path in the repository and contents, and
the edges (calling directory, source as written, directory reached); nothing
else of the repository enters it, so a change outside the closure leaves it
trusted.

### The files each binary reads

The binary is the config's `iac.binary` (`tofu` when the config has no
`iac`); the same selection holds for the stack, a service's module and a
remote module, at a create's step `trust` and in `sandcastle validate`.

| | OpenTofu (`tofu`) | Terraform (`terraform`) |
|---|---|---|
| files read for calls | `.tf…` and `.tofu…`; a `.tf…` file is skipped beside the `.tofu…` file of the same name (`main.tofu` shadows `main.tf`) | `.tf`, `.tf.json`, `.tftest.hcl`, `.tftest.json`; every `.tofu…` file is ignored, so a `.tf` is read beside its `.tofu` counterpart |
| the component's files (digest, bundle) | every regular file of its directories, a shadowed `.tf` included | every regular file of its directories but `.tofu`, `.tofu.json`, `.tofutest.hcl` and `.tofutest.json` ones |

So content whose selected files differ between the binaries has a digest per
binary: switching the config's binary makes a create wait for an approval of
what the new binary reads (another approval id), its `directories` those the
new binary's calls reach (a module only a `.tf` file calls is in Terraform's
and not in OpenTofu's). Content that both read the same (no `.tofu…` file
in its directories) has one digest, and stays trusted across the switch. A
directory reached whose only files are `.tofu` stays in Terraform's
directories with no file, and the bundle keeps it as an empty directory
([bundles](bundles.md#what-a-bundle-holds)). The refusals are the same under
both; a file that does not parse is named as the binary's (`cannot be read as
Terraform`). The approval's shape does not change.

## What the check refuses

The fetch fails the seq at the step `trust` for a closure that cannot be
approved, its message naming the file by its path in the repository, the
offending source when there is one, and, for a file of a module, the call that
reached it: a local source that leaves the repository or names no directory of
it; a file of the binary that cannot be read as one (`cannot be read as
OpenTofu` / `as Terraform`, with the parser's diagnostic); a `source` that is not a plain string (an expression, or a string
holding a template sequence `${` or `%{`, in either syntax), or a `module`
block outside an override file without one (saying so). A source that is
not local is checked as [a remote module](#remote-modules). Before anything
of the stack is read, its configured directory must stay inside the
repository and be one of its directories reached through no symbolic link
(`the stack's directory <path> is absolute; it is a directory of the
repository` / `leaves the repository` / `is not a directory of the
repository`). Every path, configured or a local source, is walked as the
file system walks it: each component it enters, before a `..` too, must be
a directory and no link, so `link/../stack` is refused where the link's
target is outside. The entry directory's `tests/` is read only when it is
such a directory too, and a link there (or anywhere in a closure's
directories) is refused by the closure's walk as a file that is not a
regular one (`the stack holds stack/tests, which is not a regular file`),
so nothing outside the checkout is read.

## Remote modules

A source that is not local is accepted only as a GitHub git source,
`git::https://github.com/<owner>/<repo>[.git][//<dir>]` or the shorthand
`github.com/<owner>/<repo>[.git][//<dir>]` (no `//<dir>`: the repository's
root), with a query. Each such call is checked in this order, each failing
the seq at `trust` with `<file>: <block> has the source "<source>"` (the
source as written) and why: a source of any other kind (the OpenTofu
registry, another host, `git::ssh`, an archive URL, S3, …: `: only a local
source (./…, ../…) or a GitHub git source pinned to a full commit SHA is
accepted: …`, then the two forms); its repository not in the config's
`repos`, compared exactly as written there (`: the repository <owner>/<repo>
is not in repos, so no module is fetched from it`: nothing is asked of GitHub
about it); a query that is not exactly `ref=<40 hex digits>` (no ref, a
branch, a tag, a short SHA, another parameter: `: its ref must be a full
commit SHA (?ref=<40 hex digits> and no other parameter), not a branch, a tag
or a short SHA`); a commit that does not exist (the pin, lowercased, is
resolved through Sandcastle's GitHub client and counts only when the answer is
that same SHA, so a branch named with 40 hex digits never stands in for a
commit: `: the commit <sha> does not exist in <owner>/<repo>`); the directory
`//<dir>` leaving the repository or naming no directory of it at that commit,
by the local rules, before any of its files is read (`: its directory "<dir>"
leaves the repository <owner>/<repo>` / `names no directory of
<owner>/<repo> at <sha>`). Before those, a source that is not local in a
`module` block of a test file's `run` block is refused (`init` would
download it, and no override of Sandcastle's reaches it: `: a test file's
module must be local (./…, ../…)`).

Every source a block declares, in its primary file and in override files, is
checked and in the closure, local or remote. The one the binary takes, the
block's effective source, is the last override file's (by file name) that
sets one, else the primary file's; when it is remote, the bundle points that
block at its approved copy ([bundles](bundles.md#what-a-bundle-holds)), and
when it is local (an override over a remote primary), the remote module is
still approved and bundled but nothing loads it.

The repository is fetched at the verified SHA through Sandcastle's GitHub
client, as the stack and the services are, once per repository and commit in
a closure; inside it local calls are followed within that repository at that
commit by the local rules (escapes, missing directories and symbolic links
refused) and remote calls by these, recursively, so every directory reached,
of whatever call, is in the closure with its files and edges (a remote
directory written `<owner>/<repo>@<sha>//<dir>` in an edge). A file of a
remote module is named `<path> of <owner>/<repo>` with the call that reached
it, as a local module's file is. A remote module belongs to the component
that calls it, directly or through other modules: the component's digest
also covers each remote module's repository, commit and files (path in that
repository and contents), so another pin or other content is a new approval,
and a branch of the remote repository that moves changes nothing.

## A service's module

A service with `module: <path>` in the config has a component of its own, role
`service`: the directory `<path>` of the service's repository at the commit
the staging resolved for that service (the default branch, or the override's
ref) with its local module closure in that repository, read and refused by the
same rules, except that a service's module is never a root module, so no test
file of it is read for calls (every file of its directories is still in its
files). Its digest is the same SHA-256 with the role `service` and the paths
in the service's repository: never the commit, so the same module content at
another ref is still trusted. A service's refusal names the service and its
repository first (`the service web (demo/web): …`), then the file and the
source, or the path: a module path that is absolute, leaves the repository or
names no directory of it; and before anything is fetched, a module service
whose name is not one normal path component.

The stack calls a service's module by the literal source `../svc/<name>` in a
file of its entry directory: that call is an edge as written (reaching
`service:<name>`), does not reach into the stack repository (its own
`svc/<name>/…` is not read, digested or bundled for it), and fails at `trust`,
naming the file and the source, when no service of that name exists or that
service has no `module`. Any other spelling resolves by the local rules
(`./../svc/helper` is the stack repository's own directory); a stack at the
repository's root may make that literal call although it leaves the
repository, every other source leaving it stays refused.

The place `<parent of the stack's path>/svc/<name>` of each module service is
that service's alone: a file of the stack's closure at or under it (or at
`<parent>/svc`) fails the seq at `trust` naming the file and the place.

## Checking offline: `sandcastle validate`

[`sandcastle validate`](cli.md#validate) runs the same code on local
checkouts, before anything runs, reading the files the binary of the config
it is given reads: the check of the services' names, the
stack's closure and each service module's, with every refusal above and the
same text (a service's after `the service <name> (<repo>): `). It differs
from a create's check in three ways:

- offline, a remote module's source is checked (its form, host, listed
  repository, full-commit pin and a `//<dir>` leaving its repository) and
  nothing of it is fetched or read: whether the commit exists and holds the
  directory is left to the create;
- it goes on past a refusal: within a component every refused `module` call
  of the files read is reported (two in one file, in different files, in a
  reached local module), a file that does not parse is one problem and the
  directory's other files are still read, and a problem of one component
  does not stop the next. Their order is a create's: the services' names,
  the stack, the services by name, and within a component the order the
  closure is read in; a create stops at the first of them;
- a refusal whose subject is written in the config (a service's name, the
  stack's directory, a module path) is shown after the config file's name.

Beside the trust rules it checks the config as [its
approval](#config-approval) does (the stack's and every service's repository
listed in `repos`, the `env_secrets` and `build_secrets` mappings among the
rest, never whether the instance reaches a secret) and the
[stack contract](guide/stack.md#what-the-stack-must-declare), which a
create does not check.

## Trust records

A component is trusted when the Store has `trust/<digest>` (the component, its
role, the approval and its approver); no shortcut by branch. Trust records
outlive a restart of `serve`, and no sweep, removal or expiry deletes one.

An approval also records every directory of every component it approves:
the component's own `directories` and the directories of its remote modules,
the whole closure, not only what its display listed. Each gets
`trust/dirs/<key>` (the key 64 hex of the SHA-256 of the repository and the
path, so a directory and one nested in it are keys of one depth): the
repository, the path, the commit approved, the digest of the directory's own
files, the approval, its approver and when. A file counts for its nearest
reached directory: a nested module's files (`stack/modules/run`) are its
own, not the stack's. The latest approval of a directory replaces its
record; the component's trust digest is unchanged by any of this. The
records are in the app-only area (`serve` writes them, the converge
identity reads them) and are all written before the first of the
approval's trust records: a trust record is what lets a pass (or a waiting
execution) turn a staging back to converging, so none goes on before every
directory of the approved closure is recorded. A still-pending approval is
rendered again against the records each later approval wrote; a rendering
whose journal write meets another reads the journal and the records again.

## Waiting for approval

An execution of a create or update fetches the stack, then each module service
in name order, before anything else (the bundle is made from those fetches)
and checks every component: any untrusted, it builds, applies and probes
nothing and ends the seq at `awaiting_approval`, releasing its lease in the
same write; the block then carries `approval: {id, components: [{repo, path,
directories: [{path, diff_url}], remote_modules: [{repo, commit, path,
diff_url}]}]}` (else `approval: null`; `path` is the entry directory,
`directories` the directories of the closure in the component's own
repository whose content differs from what was last approved of them,
sorted by path, each in its own repository at its own commit: the stack
first, then the module services by name, each untrusted one listed;
`remote_modules`, absent when none is listed, the directories of the remote
modules the component reaches whose content differs from what was last
approved of them, sorted by repository, commit and path, so a new pin whose
directories hold the same files is not listed), the id 16 hex of the
SHA-256 of the pending manifest (the untrusted components' digests), so
stagings waiting on the same content share it. A directory is listed when
its own files' digest differs from its record's ([above](#trust-records)),
and never approved when it has none. One approved before links GitHub's
compare view from the commit approved, `<github.web>/<owner>/<repo>/compare/<approved>...<sha>`,
so the approver sees what changed since; one never approved links against
its repository's default branch, `…/compare/<default>...<sha>` (the
branch's segments percent-encoded), where a stack that follows its default
branch shows nothing to compare. The default branch of each untrusted
component's repository, and of each repository its remote modules live in,
is read once per check, only when something is untrusted; a read that
fails fails the seq at the step `trust`. A still-pending approval is shown
against the latest records: an approval of other content meanwhile writes
the journal of each staging still waiting again, its list narrowed and its
bases moved, which every surface (MCP, REST, the CLI, the reply by comment
at its next edit) reads; the execution that wrote a wait shows it again
against the records once more after that write, so neither misses the
other. The events log records `awaiting_approval` with the id and
components, then `finished`; a stack that cannot be fetched fails the seq at
the step `trust`. Destroy and expiry skip the check (they run the recorded
bundles), and so does the replay of a dead apply's pending bundle. `list`
entries carry the block's `approval`.

A waiting seq ends a `wait` at once; it is live (it holds its slot of
`limits.stagings` and is listed), is not restarted by the reconciler while its
content is untrusted, expires by its TTL, can be destroyed, and a newer
command supersedes it as it does a converging seq (`wait` on it then answers
`superseded`), the newer seq checked again.

## Approvals

`approve <id>` is one verb for two approvals. An id found among the ids
of the pull requests' roots (a PR's current or void root approval id) is
a root approval: it approves that PR's selected roots, its merge commit
then made by a pass, never trust of a component
([roots](roots.md#approval)). Any other id is a pending manifest's, the
trust approval below; an id of neither is refused `unknown_approval`.

An approval (over [REST](rest.md#calls), [the CLI](cli.md) and
[by comment](github.md#approvals-and-unlock-by-comment), never MCP) records
trust of every component of the manifest, each with its role, first, then
turns every staging waiting on components now all trusted back to converging
on the same seq (event `trusted`) and launches its execution (`approval <id>
by <login>`), so a new `wait` on that seq follows it to its end.

An execution that wrote its wait reads trust once more after that write and
goes on itself (`trusted`) when its components are trusted by then; the
journal's compare-and-swap lets one of the two restarts win.

Every reconciler pass does the approval's restart too, for each staging
waiting on components now all trusted, so an approval whose `serve` died after
its trust records leaves none waiting (`sandcastle reconcile` prints `<name>
seq <seq>: its content is trusted now`).

## Approvers

Approvers are the GitHub logins of `SANDCASTLE_APPROVERS` in `serve`'s
environment (separated by commas or whitespace; unset: none), never of the
config. An approver calls with a Sandcastle token as any caller does, and
gets one outside `allow` too ([authentication](auth.md#approvers-and-allow)),
and by comment an approver's `approve`, `approve-config` and `unlock` are
taken from an approver outside `allow` too:
the approvals, `approve-config` and the view of the configs admit an
approver's token in `allow` or not, and while no config is approved; a
staging operation still needs `allow`, being an approver grants none. An
approval of any other account is refused with
`not_approver`, and one of an id that no staging waits on for approval
(unknown, or stale: its stagings moved on or ran) with `unknown_approval`,
each changing nothing. An accepted approval's answer names the components and
each staging restarted, at the seq that goes on. An id is refused once no
staging waits on it: after its stagings ran, or moved on to other content (a
newer seq waits on another id).

Each case on the stand:
[demo/stacks.md](../demo/stacks.md#the-stack-demoinfra).

## Config approval

The [config](architecture.md#the-config) is in effect only once approved, as infrastructure code
is. Each reconciler pass first reads the config file at the head of the
control repository's default branch through GitHub. When its bytes differ
from the current config's, it is the pending config, in the Store's
`config/current` beside the current one: its id (the first 16 hex of SHA-256 over the file's bytes,
as an approval's id is over its manifest), the commit, a link to the file at
that commit on GitHub's web (`github.web`, else `github.url`) and its
problems, those `sandcastle validate` reports on it as a config: not UTF-8;
does not parse (the schema's diagnostic: the file is still pending, under the
id of its bytes); an `assets` build without a target; `repos` not listing the
stack's or a service's repository; a module service's name not one path
component; an `env_secrets` variable that is neither `TF_VAR_<name>` (the name a
letter or `_`, then letters, digits, `_` and `-`, as a stack's variable is
named) nor one of the closed list of provider credentials, a secret name that is not 1 to
255 of letters, digits, `_` and `-`, a variable also in `env`; a
`build_secrets` id or source that is not such a name, a service's
`build.secrets` id that `build_secrets` lacks. When the bytes
have none of these, the pending config's problems also hold its reach: for
each `env_secrets` entry the instance does not reach,
`env_secrets.<VAR>: <why, naming the secret>`, and for each `build_secrets`
source, `build_secrets.<id>: <why, naming the source>` (on Google Cloud a
secret of `cloud.gcp.build_secrets`, `builder-access-token` always reached),
which `Secrets::reach` and `Secrets::reach_build` judge
without a value, so no pass reads a secret ([gcp secrets](gcp-secrets.md),
the local env file). So are the config's `read_state` sources (each
`gs://<bucket>/<prefix>` or an absolute path, unique; that form alone is
`validate`'s), `read_state: <why, naming the source>`, which
`SharedStates::reach` judges without reading a state: a source the
settings' `cloud.<adapter>.read_state` does not list; one that aliases the
stagings' own state (on the local adapter a path that resolves, through
`..` or a symbolic link, into the state directory; on `gcp` any path in the
state bucket); one a staging's run could write (on the local adapter a path
inside `cloud.local.data`, or a file, its directory or an existing
`.<file>.lock.info` whose mode bits let the instance's account write; on
`gcp` one in the store or source bucket, by the settings alone); one that
does not exist, whether a stack reads it or not; and one that cannot be
judged. The bytes' problems are judged once; the reach is judged
again by every pass, also when the pending config's id is unchanged, since a
secret removed or restored changes its problems while its bytes and id stay
(a pass whose judgement changed them prints `the pending config <id> has now
<n> problem(s)`). A pending config with the same id stays as it is; another
file supersedes it. When the file's bytes are the current config's, a pending
config is withdrawn and the current config keeps its approved commit. A read
that fails, or that GitHub has not answered within 30 s, is reported on
stderr and changes nothing. A pass writes what it read only when the record
is still at the generation it read before the file; else it reads again,
so a slow pass never puts back a superseded config. It writes after every
read that succeeds, also when nothing changed, so that a newer pass fences
every older read still in flight.

`approve-config <id>`, over [REST](rest.md#calls), [the CLI](cli.md) and
[by comment](github.md#approvals-and-unlock-by-comment), never MCP, by an
approver makes the pending config current: `config/current`
holds its id, its commit and its content as approved, and every call,
command and pass reads it from then on, as does every execution started
after (a seq keeps the sources its pins were resolved against, which its
journal records, and takes `env`, `env_secrets` and `iac` from the config current when
its execution starts; one running finishes on its config). It answers `{id,
commit}`. A config with problems is never made current. Refused, changing
nothing: an account that is no approver, `not_approver`; the pending config
while it has problems, `config_problems`, naming each: reach is judged anew
at the approval, whatever the last pass showed, so a secret restored since is
approved at once and one removed since refuses; an id that was
pending and is no longer (superseded, withdrawn, or approved and since
replaced), `stale_config`; on `gcp`, the pending config without problems
whose repositories (`repos`) span more than one installation of the
GitHub App, `config_problems` naming each installation and its
repositories: an execution reads them all with one token, minted on one
installation ([gcp](gcp.md#the-executions-github-token)), so `serve` asks
GitHub as the App for each repository's installation (`GET
/repos/{owner}/{repo}/installation`) when `approve-config` runs, and only
then (a lookup that fails, the App not installed there among them, is
`github`, nothing approved). The pass and
`validate` stay offline: neither asks, so `GET /v1/config` may show such a
config without problems that `approve-config` still refuses; the mint's own
check (one installation for the token's repositories) stays behind it; the id of the config current now,
`already_current` (`<id> is already the current config: nothing
changed`); an id never pending, `unknown_config`. The record keeps
every id once pending, so every process, a restarted one too, tells a stale
id from an unknown one. The check, its reach included, and the promotion are one write of
`config/current`, conditional on the generation the approval read: a pass
or another approval that writes in between makes the approval judge again,
reach and all, and find its id stale or its secret gone, so an older
approval never overwrites a newer one and a pass that found a secret gone
while an approval waited is never overruled by it.

While nothing is approved, every staging operation is refused `no_config`;
approvers, who need no `allow`, see the pending config (`GET /v1/config`,
`sandcastle config`) and approve the first one.
