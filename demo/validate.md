# `validate`, the registry and removal on the stand

`validate`, the registry, removal with the staging and the sweeper, walked on the stand ([the stand](README.md)).

## `validate` on the stand

[`sandcastle validate`](../docs/cli.md#validate) checks the stand's config
(the control repository's file, as `stack-up` generated it under
`$SANDCASTLE_DATA_DIR/control/demo/control/<config>/sandcastle.yaml`) and
checkouts of `demo/infra` and `demo/web` (the stack's repository and the
one service with a `module`) offline. Each ref's checkout is taken from the
fake GitHub's tarball, which serves a derived ref (`.base`) whole; nothing
else needs it:

```sh
co="$(mktemp -d)" config="$SANDCASTLE_DATA_DIR/control/demo/control/main/sandcastle.yaml"
take() { # <owner>/<repo> <ref>: its checkout in $co/<owner>/<repo>/<ref>
  mkdir -p "$co/$1/$2"
  curl -sSfL "$SANDCASTLE_GITHUB_URL/repos/$1/tarball/$2" | tar xz --strip-components=1 -C "$co/$1/$2"
}
for r in main remote-pinned remote-pin-change remote-unlisted remote-module remote-registry remote-other-host escaping-module; do take demo/infra "$r"; done
for r in main escaping-module remote-module; do take demo/web "$r"; done
v() { # <infra checkout> <web checkout> [config]
  "$SANDCASTLE_BIN" validate --config "${3:-$config}" --checkout "demo/infra=$1" --checkout "demo/web=$2"
  echo "exit $?"
}
refs() { # every ref's case of the tables above
  for r in main remote-pinned remote-pin-change remote-unlisted remote-module remote-registry remote-other-host escaping-module; do
    echo "== demo/infra $r"; v "$co/demo/infra/$r" "$co/demo/web/main"
  done
  for r in escaping-module remote-module; do
    echo "== demo/web $r"; v "$co/demo/infra/main" "$co/demo/web/$r"
  done
}
refs
# main, remote-pinned (its module not fetched) and remote-pin-change: on standard output
#   checked the config <data dir>/control/demo/control/main/sandcastle.yaml
#   checked the stack demo/infra, directory stack: its closure and the stack contract
#   checked the service web's module demo/web, directory deploy: its closure
#   no problems
#   exit 0
# each refusing ref of demo/infra and of demo/web: on standard error its one problem, the
# message the tables above give a create of it at the step trust (web's after
# "the service web (demo/web): "), e.g. for escaping-module
#   - stack/escaping.tf: module "escaping" has the source "../../outside", which leaves the repository
#   1 problem in <data dir>/control/demo/control/main/sandcastle.yaml and its checkouts
#   exit 1
```

The config without a repository in `repos`: the stack's (`demo/infra`), a
service's without a module (`demo/hello`), and the control repository's
broken config `missing-repo`, without the service `site`'s (`demo/site`).
`validate` reports it naming the file and the repository:

```sh
sed 's|^repos: \[demo/infra, |repos: [|' "$config" > "$co/no-infra.yaml"
sed 's|^repos: \[demo/infra, demo/hello, |repos: [demo/infra, |' "$config" > "$co/no-hello.yaml"
cp "$SANDCASTLE_DATA_DIR/control/demo/control/missing-repo/sandcastle.yaml" "$co/missing-repo.yaml"
for c in no-infra no-hello missing-repo; do
  v "$co/demo/infra/main" "$co/demo/web/main" "$co/$c.yaml"
done
#   - <co>/no-infra.yaml: repos does not list demo/infra (the stack's): it lists every repository Sandcastle may fetch, the stack's and each service's included
#   1 problem in <co>/no-infra.yaml and its checkouts
#   exit 1
# the same for no-hello.yaml: repos does not list demo/hello (the service hello's): …
# and for missing-repo.yaml: repos does not list demo/site (the service site's): …
```

Copies of `main`'s checkout breaking the stack contract (PRD §9.1) or calling
`../svc/<name>` of a service that is not configured and of one without a
module:

```sh
copy() { rm -rf "$co/$2"; cp -r "$co/$1" "$co/$2"; } # <from> <to>, under $co
copy demo/infra/main no-output; sed -i 's/^output "sandcastle" {/output "other" {/' "$co/no-output/stack/main.tf"
copy demo/infra/main no-refs; sed -i 's/^variable "refs" {/variable "other" {/' "$co/no-refs/stack/main.tf"
copy demo/infra/main svc-calls
printf 'module "a" {\n  source = "../svc/nope"\n}\nmodule "b" {\n  source = "../svc/hello"\n}\n' > "$co/svc-calls/stack/svc.tf"
for d in no-output no-refs svc-calls; do v "$co/$d" "$co/demo/web/main"; done
#   - stack: the stack's directory declares no output "sandcastle", which the stack contract needs (PRD §9.1)
#   exit 1
#   - stack: the stack's directory declares no variable "refs", which the stack contract needs (PRD §9.1)
#   exit 1   (name, images and assets the same way)
#   - stack/svc.tf: module "a" has the source "../svc/nope", and no service nope exists
#   - stack/svc.tf: module "b" has the source "../svc/hello", and the service hello has no module
#   2 problems in <data dir>/control/demo/control/main/sandcastle.yaml and its checkouts
#   exit 1
```

Every problem of one input in one run: a repository outside `repos`, two
refused calls in one stack file, a stack file that does not parse, a refused
call in the reached local module, one in `web`'s module and a missing
variable:

```sh
copy demo/infra/main mixed; copy demo/web/main mixed-web
sed -i 's/^variable "refs" {/variable "other" {/' "$co/mixed/stack/main.tf"
printf 'module "up" {\n  source = "../../outside"\n}\nmodule "far" {\n  source = "github.com/demo/unlisted//x?ref=e8efb9872c480e38a336180aa1ca138f06f706f9"\n}\n' > "$co/mixed/stack/two.tf"
printf 'module {\n' > "$co/mixed/stack/bad.tf"
printf 'module "esc" {\n  source = "../../../away"\n}\n' > "$co/mixed/modules/notice/extra.tf"
printf 'module "x" {\n  source = "../../outside"\n}\n' > "$co/mixed-web/deploy/x.tf"
v "$co/mixed" "$co/mixed-web" "$co/no-hello.yaml"
#   - <co>/no-hello.yaml: repos does not list demo/hello (the service hello's): it lists every repository Sandcastle may fetch, the stack's and each service's included
#   - stack/bad.tf cannot be read as OpenTofu: --> HCL parse error in line 1, column 10
#       |
#     1 | module {
#       |          ^---
#       |
#       = invalid block body; expected `}`, newline or identifier
#   - stack/two.tf: module "up" has the source "../../outside", which leaves the repository
#   - stack/two.tf: module "far" has the source "github.com/demo/unlisted//x?ref=e8efb9872c480e38a336180aa1ca138f06f706f9": the repository demo/unlisted is not in repos, so no module is fetched from it
#   - modules/notice/extra.tf (reached by module "notice" in stack/main.tf, source "../modules/notice"): module "esc" has the source "../../../away", which leaves the repository
#   - the service web (demo/web): deploy/x.tf: module "x" has the source "../../outside", which leaves the repository
#   - stack: the stack's directory declares no variable "refs", which the stack contract needs (PRD §9.1)
#   7 problems in <co>/no-hello.yaml and its checkouts
#   exit 1
```

With the fake GitHub stopped after the checkouts are taken, `validate` gives
the same results, as it asks nothing of the network:

```sh
"$SANDCASTLE_GITHUB_STOP"
refs        # the same outputs as above
"$SANDCASTLE_GITHUB_START"
```

## The stand's registry

Asset bundles go to the stand's OCI registry: one container per `EPIC_ID`
(`SANDCASTLE_REGISTRY_CONTAINER`, image `registry:3.0.0`), labelled with the
instance, its data on a volume of the same name and label. `stack-up` prints
its address (`SANDCASTLE_REGISTRY`, `host:port`, plain HTTP, no
authentication; `serve` and every execution read it from the instance
settings' (`settings.yaml`) `cloud.local.registry`) and a script that asks it for an artifact by the full
reference an event names:

```sh
"$SANDCASTLE_REGISTRY_GET" "$SANDCASTLE_REGISTRY/<repository>@sha256:<digest>"
# prints the artifact's manifest and exits 0 when the registry has it; 1 naming the status when not
```

`stack-up` also prints a ready command that, given a blob digest, tells
whether the registry's storage still holds its bytes
(`SANDCASTLE_REGISTRY_BLOB`); its header says how to see the size of that
storage's blob data in bytes.

Its content lives as long as the stand: through restarts of `serve` and of
the container. `docker stop "$SANDCASTLE_REGISTRY_CONTAINER"` makes pushes
and pulls fail; `docker start` (or `stack-up`) starts it again on the same
address. `stack-down` removes the container and its volume. `serve`'s log
(`$SANDCASTLE_DATA_DIR/logs/serve.log`) is appended to when the stand
restarts `serve`: the earlier lines stay.

## Removal with the staging

When a staging ends `destroyed` (a `destroy_staging`, or its TTL expiring),
everything of its build goes with it at the next reconciler pass at the
latest (`serve`'s, every `limits.expiry_interval`, 30s on the stand; or
`sandcastle reconcile`): the image tags issued for its builds (an image
another staging also built stays with that one's tags), its asset manifests,
then every blob it pushed to its repository, its build index entries and its
bundles. Each removal is one line in `serve`'s log (or printed by `sandcastle
reconcile`), naming what and the staging: `removed image sha256:… (untagged
…); of staging <name> created at seq <n>`, `removed asset
<registry>/sandcastle/<EPIC_ID>-i/<name>-<n>@sha256:…; of staging …`,
`removed blob <registry>/sandcastle/<EPIC_ID>-i/<name>-<n>@sha256:…; of
staging …`, `removed bundle …`, `removed builds/<name>-<n>/<key> …`. Then
`"$SANDCASTLE_REGISTRY_GET"` answers 404 for the asset, and the registry
answers 404 for each of its blobs in that repository
(`curl -sI "http://$SANDCASTLE_REGISTRY/v2/sandcastle/<EPIC_ID>-i/<name>-<n>/blobs/sha256:…"`).
Its events and logs stay readable (`get_staging_logs`, the links to full
output). A destroy that fails (remnants named) and a failed staging that is
not destroyed remove nothing: a retried destroy still needs the bundle.
Until milestone 12b the registry keeps the removed blobs' bytes in its
storage; nothing can fetch them.

## The sweeper

While a staging lives, an update can leave artifacts behind: an asset (or an
image, a bundle) its earlier seq built and its current one no longer uses.
Once a later seq ended `ready`, the sweeper removes such an artifact when it
has been unreferenced for more than twice `limits.ttl` (about 4 to 5 minutes
on a stand started with the short TTL of [the stand](README.md#the-stand-stack-up-and-stack-down)) since the first pass that found it so: an asset's manifest by
digest, with every tag, in the staging's repository only (its blobs stay
there until the staging is removed), with the build index's entries naming
it. A reconciler pass logs one line, `swept asset
<registry>/sandcastle/<EPIC_ID>-i/<name>-<n>@sha256:…; last held by <name>
seq <m>`; then `"$SANDCASTLE_REGISTRY_GET"` answers 404 for it. To see it,
keep the staging live past its TTL with updates, each before its TTL ends
(an update renews it) and none returning to the old content: for instance
create with `site` at `second`, update to `main`, then update to `main`
again every minute or so until the line shows. Nothing the staging's
current or pending seq pins is removed. A staging's repository is
Sandcastle's own; content in any other repository (`qa/…`, say) is never
touched, and a manifest pushed by hand into a staging's repository under a
digest Sandcastle never recorded is not deleted (a tag pushed by hand onto a
recorded digest goes with that manifest).
