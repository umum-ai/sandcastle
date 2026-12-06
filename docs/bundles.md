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
target; links a repository holds are refused). The apply runs in the stack's
directory of that tree, so a stack reading a file outside its closure fails at
the apply. Also the inputs (name, refs, images by digest or ID, assets), the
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
