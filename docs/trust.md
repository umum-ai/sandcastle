# Trust of the stack and the services' modules

How Sandcastle decides that the infrastructure code a staging runs is approved
(PRD §11.1, §7.3 step 2): the components, their closures and digests, what the
check refuses, the trust records, the wait for an approval and the approval
itself.

## The stack's component

The stack is one component, role `stack`: its entry directory (`stack.path` in
`stack.repo` at the SHA resolved at admission) with its local module closure,
every directory that a `module` call's local source (`./…`, `../…`, resolved
against the calling directory) names in the entry directory and, transitively,
in the directories so reached. The calls are read from the OpenTofu files
directly in each such directory (`*.tf`, `*.tofu` as HCL, `*.tf.json`,
`*.tofu.json` as JSON) and, for the entry directory, from the test files `tofu
init` reads (`*.tftest.hcl`, `*.tofutest.hcl` and their `.json` forms, in it
and in its `tests/`), where a `module` block inside a `run` block is a call
too: the files OpenTofu reads, no other (a `.tf…` file with the `.tofu…` file
of the same name, a hidden file or an editor's backup is not read, as OpenTofu
skips it). A local source's `\` is read as `/`, as OpenTofu reads it. A JSON
file is read in every form HCL's JSON syntax allows (an object or an array at
each level, a block type repeated in an object declaring the blocks of each);
a form the reader does not recognise is refused, never skipped. Each `module`
block with a `source` is an edge; a block in an override file (`override.*`,
`*_override.*`, the name without its extension) may lack `source`, inheriting
it, and one with a `source` is an edge as well (both sources stay in the
closure). The component's files are every regular file under each of its
directories (the entry directory's provider lock file included). Its digest is
SHA-256 over the role, each file's path in the repository and contents, and
the edges (calling directory, source as written, directory reached); nothing
else of the repository enters it, so a change outside the closure leaves it
trusted.

## What the check refuses

The fetch fails the seq at the step `trust` for a closure that cannot be
approved, its message naming the file by its path in the repository, the
offending source when there is one, and, for a file of a module, the call that
reached it: a local source that leaves the repository or names no directory of
it; an OpenTofu file that cannot be read as one (with the parser's
diagnostic); a `source` that is not a plain string (an expression, or a string
holding a template sequence `${` or `%{`, in either syntax), or a `module`
block outside an override file without one (saying so); and any other source
(registry, git, URL: `<file>: <block> has the source "<source>": remote
modules (registry, git, URL) are not supported yet; use a local source (./…,
../…).`).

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

## Trust records

A component is trusted when the Store has `trust/<digest>` (the component, its
role, the approval and its approver); no shortcut by branch. Trust records
outlive a restart of `serve`, and no sweep, removal or expiry deletes one.

## Waiting for approval

An execution of a create or update fetches the stack, then each module service
in name order, before anything else (the bundle is made from those fetches)
and checks every component: any untrusted, it builds, applies and probes
nothing and ends the seq at `awaiting_approval`, releasing its lease in the
same write; the block then carries `approval: {id, components: [{repo, path,
directories: [{path, diff_url}]}]}` (else `approval: null`; `path` is the
entry directory, `directories` every directory of the closure, the entry
directory included, sorted by path, each in its own repository at its own
commit: the stack first, then the module services by name, each untrusted one
listed), the id 16 hex of the SHA-256 of the pending manifest (the untrusted
components' digests), so stagings waiting on the same content share it, and
`diff_url` `<github.web>/<owner>/<repo>/tree/<sha>/<path>` (each segment
percent-encoded). The events log records `awaiting_approval` with the id and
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

An approval (over [REST](rest.md#calls) and [the CLI](cli.md) only) records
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
config. An approver calls with a Sandcastle token as any caller does (`allow`
checked on every call); an approval of any other account is refused with
`not_approver`, and one of an id that no staging waits on for approval
(unknown, or stale: its stagings moved on or ran) with `unknown_approval`,
each changing nothing. An accepted approval's answer names the components and
each staging restarted, at the seq that goes on. An id is refused once no
staging waits on it: after its stagings ran, or moved on to other content (a
newer seq waits on another id).

Each case on the stand:
[demo/README.md](../demo/README.md#the-stack-demoinfra).
