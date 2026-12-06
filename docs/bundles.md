# Bundles

What an apply stores before it runs, and how destroy, expiry and the replay of
a dead apply run from it (PRD §9.4).

## What a bundle holds

Every apply first writes its bundle to the Store under its incarnation
(`bundles/<incarnation>/<digest>`, the incarnation encoded as every Store
accepts), and replay and destroy look it up there (PRD §9.4): exactly the
files of the approved components and nothing else of any repository: the
stack's at their paths in its repository (a stack at the repository's root
under a directory `stack` of its own, so that `../svc` stays in the bundle),
each module service's at their paths in its repository under `<area>/<name>/`,
where `<area>` is the first of `sandcastle-modules`, `sandcastle-modules-2`, …
that no stack file occupies, and the services' entry directories by name, from
which materialising the bundle makes `<parent of the stack's
directory>/svc/<name>` a relative directory link to that entry (OpenTofu
follows it, and resolves the module's own calls, `../shared` say, from its
target; links a repository holds are refused). Each remote module's files, as
fetched, go at their paths in its repository under `<remote
area>/<owner>/<repo>/<commit>/`, the first of `sandcastle-remote`,
`sandcastle-remote-2`, … that no stack file, link or module area occupies (a
repository at one commit once, whichever components reach it), and the bundle
records each block whose effective source is remote ([trust](trust.md#remote-modules)):
the directory of the bundle making the call, the block's name and the
directory of the copy. Materialising the bundle then writes, beside the
`svc/<name>` link, in each such directory an override file of Sandcastle's
own, `{"module":{"<block>":{"source":"<relative path to the copy>"}}}`, the
path counted from the directory's real place in the tree (under
`sandcastle-modules[-N]/…` for a service's module, never from its
`svc/<name>` link), named `sandcastle_override.tf.json`, else, when an
override file of the directory sorts after that name, `<that last override's
name without its extension>_sandcastle_override.tf.json`, the same step
taken again while a directory of the bundle there has that name: free there
and the last by name, so it wins over the adopter's override files (OpenTofu merges
them in the order of their names) and overwrites none. It is derived only
from the approved sources and the bundle's layout and is never a file of the
stored bundle; `init`, apply and destroy read every module from the
materialised bundle and download none (providers are fetched as before). The
apply runs in the stack's directory of that tree, so a stack reading a file
outside its closure fails at the apply. Also the inputs (name, refs, images by digest or ID, assets), the
IaC environment of the apply and the IaC binary's name and version; identical
content is one digest, stored once per incarnation. The journal references its
bundles by digest (the pending one, the last good one, earlier ones whose
state still holds resources).

## Running from a bundle

Destroy, expiry and the replay of a dead apply run from the stored bundle with
the IaC binary and version it names and fetch nothing from GitHub (a replay of
the seq whose apply died applies that seq's pending bundle without building
again); a binary or version not available locally fails, naming the version.

On the stand:
[demo/README.md](../demo/README.md#the-bundle-in-the-store-and-the-digest-a-destroy-runs-from).
