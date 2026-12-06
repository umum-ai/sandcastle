# The demo project

`repos/<owner>/<repo>/<ref>/` is one ref of a repository the stand's fake
GitHub serves (it reads `repos/` once, when it starts; a ref's SHA is a hash of
its files). `demo/infra` holds the stack, `demo/web` the second service,
`demo/site` the asset service (below), `demo/hello` the service whose refs
show how a staging behaves:

| ref of `demo/hello` | what it does |
|---|---|
| `main`, `feature` | build, migrate and answer: the staging ends `ready` |
| `broken-build`, `broken-migrate`, `broken-apply` | fail at build, at migrate, at apply |
| `slow-migrate` | the migration takes about 30s; it prints `migration begins` at once and `migration ends` at the end (`docker logs` shows the first while it runs) |
| `slow-build` | the image build takes about 30s (a `sleep` step) |
| `slow-build-<x>` | `slow-build` with the greeting `hello from slow-build-<x>`: a fresh slow build miss (below) |
| `slow-probe` | the service listens only after about 30s; the stack's hello probe waits up to 60s |

The slow refs otherwise behave like `main`: the staging ends `ready`.

## The stack: `demo/infra`

The stack's entry directory is `stack/`. It calls the module
`modules/notice` (`source = "../modules/notice"`), outside its directory,
which serves a page at the staging's `urls.notice` showing the text the
module defines (`The notice module says: hello from main.`) and declares the
Docker provider the stack's lock file (`stack/.terraform.lock.hcl`) pins. The
stack's component is both directories, its local module closure: its digest
covers their files and the call, its approval block names both, and the
bundle an apply stores holds their files only. `README.md` at the
repository's root is outside the closure. The stack also calls the module of
the service `web` (below), `source = "../svc/web"`; it is a component of its
own.

| ref of `demo/infra` | what it is | the next create or update |
|---|---|---|
| `main` | the default branch | waits for approval on a fresh stand |
| `stack-comment` | `main`'s stack with one comment more | waits on another id; approved, the same apply |
| `module-change` | only the module's text changes (`modules/notice/main.tf`) | waits, naming `modules/notice` at the new commit; approved, `urls.notice` shows `The notice module says: changed by module-change.` |
| `outside-change` | only `README.md` changes, outside the closure | `main`'s digest: no wait once `main` is approved (`approval: null`) |
| `remote-module` | `stack/remote.tf` calls `git::https://github.com/demo/modules.git//notice?ref=v1` | fails at the step `trust`: `stack/remote.tf: module "remote" has the source "git::https://github.com/demo/modules.git//notice?ref=v1": remote modules (registry, git, URL) are not supported yet; use a local source (./…, ../…).`; nothing is built or applied |
| `escaping-module` | `stack/escaping.tf` calls `../../outside` | fails at the step `trust`: `stack/escaping.tf: module "escaping" has the source "../../outside", which leaves the repository` |
| `read-outside` | `stack/readme.tf` outputs `file("../README.md")` | waits (other content); approved, the same seq fails at the step `apply`: `no file exists at "../README.md"` (the bundle does not hold it) |

`"$SANDCASTLE_STACK_CHANGE" [<owner>/<repo>] [<ref>]` (either order) makes
`<ref>` the default branch of that repository in the fake GitHub, so the next
create or update resolves it to it, and keeps the other repositories' lines.
The repository is the argument with a `/` (`demo/infra` by default); the ref
is `stack-comment` by default for `demo/infra` and required for any other
repository. `"$SANDCASTLE_STACK_CHANGE" main` puts `demo/infra` back,
`"$SANDCASTLE_STACK_CHANGE" demo/web main` puts `demo/web` back.

No stack content is trusted on a fresh stand: the first create waits at
`awaiting_approval` until the approver approves its `approval.id`, one id
that lists two components, the stack (`demo/infra`, path `stack`) then the
service's module (`demo/web`, path `deploy`)
(`"$SANDCASTLE_APPROVER_LOGIN"` once, then `"$SANDCASTLE_APPROVER_CLI"
approve <id>`). Each component's content is approved once; trust stays across
restarts of `serve` and `stack-up` (it lives in the Store of the data
directory), until `stack-down` removes the stand. A pending approval is
approved within the stand's 2-minute TTL (`limits.ttl`), so every walk below
approves right after its wait.

## The service module: `demo/web`

The config gives `web` (repository `demo/web`) `module: deploy`. That
directory (`deploy/main.tf`) serves a page at the staging's `urls.web_module`
showing `The web module says: hello from main.`; the stack calls it as
`module "web_module" { source = "../svc/web" … }` and probes its text. The
module is a component of its own (role `service`), read at the commit the
staging resolved for `web`: the default branch, or the override's ref. Its
digest covers its role, paths, contents and edges, never the commit, so the
same module at another ref is trusted already.

| ref of `demo/web` | what it is | `web=<ref>` on a staging whose stack and module are trusted |
|---|---|---|
| `main` | the default branch | ready |
| `feature` | only code changed (the greeting): the same module | ready, `approval: null` |
| `broken` | its page never shows its SHA (main's module) | fails at the step `probe` |
| `module-change` | only the module's text changes (`The web module says: changed by module-change.`) | waits with an approval listing only the service's component (`demo/web`, `deploy`) at that commit; approved, the same seq is ready and `urls.web_module` shows the changed text |
| `escaping-module` | `deploy/escaping.tf` calls `../../outside` | fails at the step `trust`: `the service web (demo/web): deploy/escaping.tf: module "outside" has the source "../../outside", which leaves the repository` |
| `remote-module` | `deploy/remote.tf` calls `git::https://github.com/demo/modules.git//page?ref=v1` | fails at the step `trust`: `the service web (demo/web): deploy/remote.tf: module "remote" has the source "git::https://github.com/demo/modules.git//page?ref=v1": remote modules (registry, git, URL) are not supported yet; use a local source (./…, ../…).` |

### Each case on MCP, REST and the CLI

The same block answers on each surface: the CLI's `status <name>`
(YAML), REST's `GET "$SANDCASTLE_REST_URL/stagings/<name>"` and MCP's
`get_staging {"name": "<name>"}` (JSON); `list`, `GET /v1/stagings` and
`list_stagings` carry its `approval`. Approvals are REST's and the CLI's
only.

```sh
eval "$(EPIC_ID=… env SANDCASTLE_TTL=2m SANDCASTLE_EXPIRY_INTERVAL=30s SANDCASTLE_STAGINGS=3 ./scripts/stack-up.sh)"
cli="$SANDCASTLE_CLI"; auth="Authorization: Bearer $SANDCASTLE_TOKEN"
block() { curl -sS "$SANDCASTLE_REST_URL/stagings/$1" -H "$auth"; }   # REST
id() { "$cli" status "$1" | sed -n 's/^  id: //p'; }
"$SANDCASTLE_APPROVER_LOGIN"
# main, on a fresh stand: waits; two components, the stack (both its directories) then web's module
"$cli" create demo && "$cli" wait demo     # status: awaiting_approval (exit 1)
"$cli" status demo
#   approval: {id: …, components: [{repo: demo/infra, path: stack, directories:
#     [{path: modules/notice, diff_url: <github>/demo/infra/tree/<sha>/modules/notice},
#      {path: stack, diff_url: <github>/demo/infra/tree/<sha>/stack}]},
#     {repo: demo/web, path: deploy, directories:
#     [{path: deploy, diff_url: <github>/demo/web/tree/<sha>/deploy}]}]}
block demo                                 # the same block as JSON (MCP: get_staging)
curl -sS "<a diff_url>"                    # that directory's files at that commit
"$SANDCASTLE_APPROVER_CLI" approve "$(id demo)" && "$cli" wait demo   # restarted, the same seq: ready
curl -sS "$("$cli" status demo | sed -n 's/^  notice: //p')"   # <p>The notice module says: hello from main.</p>
curl -sS "$("$cli" status demo | sed -n 's/^  web_module: //p')" # <p>The web module says: hello from main.</p>
# a change inside the module: waits naming modules/notice at the new commit
"$SANDCASTLE_STACK_CHANGE" module-change
"$cli" create demo web=feature && "$cli" wait demo   # seq 2: awaiting_approval, the stack alone (exit 1)
"$SANDCASTLE_APPROVER_CLI" approve "$(id demo)" && "$cli" wait demo   # seq 2: ready
curl -sS "$("$cli" status demo | sed -n 's/^  notice: //p')"   # … changed by module-change.
# a change outside the closure: no wait
"$SANDCASTLE_STACK_CHANGE" outside-change
"$cli" create demo && "$cli" wait demo     # seq 3: ready, approval: null
# a remote and an escaping module source: failed at trust, nothing built
"$SANDCASTLE_STACK_CHANGE" remote-module
"$cli" create demo && "$cli" wait demo     # seq 4: failed, error.step: trust, its message (exit 1)
"$SANDCASTLE_STACK_CHANGE" escaping-module
"$cli" create demo && "$cli" wait demo     # seq 5: failed at trust (exit 1)
# a read outside the closure (another staging): waits, then fails at the apply
"$SANDCASTLE_STACK_CHANGE" read-outside
"$cli" create other && "$cli" wait other   # awaiting_approval (exit 1)
"$SANDCASTLE_APPROVER_CLI" approve "$(id other)"; "$cli" wait other   # failed, error.step: apply
"$cli" logs other                          # the apply's full output: no file exists at "../README.md"
"$cli" destroy other
"$SANDCASTLE_STACK_CHANGE" main
```

### The bundle in the Store, and the digest a destroy runs from

A bundle is `bundles/<name>-<n>/<digest>` in the stand's Store
(`$SANDCASTLE_DATA_DIR/data/store/`), where `<n>` is the seq of the create
that began the staging; an apply's `apply_bundle` event names its digest. Its
files are listed with their paths in the repository: the stack's and its
module's directories, and each module service's under
`sandcastle-modules/<name>/`, nothing else. Materialising the bundle makes
`svc/web`, beside the stack's directory, a directory link to
`sandcastle-modules/web/deploy` (the link is made from the bundle's own
`modules` field, not stored as a file).

```sh
digest() { "$cli" logs "$1" --seq "$2" | sed -n 's/^ *bundle: //p'; }   # the digests a seq's events name
d="$(digest demo 2)"                       # seq 2 applied it (apply_bundle)
grep -o '"path":"[^"]*","exec"' "$SANDCASTLE_DATA_DIR/data/store/bundles/demo-1/$d" | cut -d'"' -f4
#   modules/notice/main.tf / sandcastle-modules/web/deploy/main.tf /
#   stack/.terraform.lock.hcl / stack/main.tf
```

Destroy and TTL expiry run from the stored bundle and fetch nothing from
GitHub (run this right after the walk above, while `demo`'s last create is
younger than the 2-minute TTL), so they work with a default branch switched elsewhere, the stack's or
a service's, and with the fake GitHub stopped. Their `destroy_bundle` events
name the digest they ran from: the one the apply recorded.

```sh
digest demo 3                              # the last apply's (seq 3, outside-change)
"$SANDCASTLE_STACK_CHANGE" remote-module   # the default branch elsewhere
"$cli" destroy demo && "$cli" wait demo    # seq 6: destroyed
digest demo 6                              # destroy_bundle: the same digest
# the service's branch moved and GitHub stopped, a destroy still runs from the bundle
"$SANDCASTLE_STACK_CHANGE" main
"$cli" create demo && "$cli" wait demo     # ready: all trusted already
digest demo 7                              # apply_bundle
"$SANDCASTLE_STACK_CHANGE" demo/web module-change
"$SANDCASTLE_GITHUB_STOP"
"$cli" destroy demo && "$cli" wait demo    # seq 8: destroyed
digest demo 8                              # destroy_bundle: seq 7's digest
"$SANDCASTLE_GITHUB_START"
"$SANDCASTLE_STACK_CHANGE" demo/web main
# expiry: a staging left past limits.ttl (2m on the stand) is destroyed by
# a reconciler pass (every 30s), the same way
"$cli" create gone && "$cli" wait gone && digest gone 1
"$SANDCASTLE_STACK_CHANGE" remote-module
"$SANDCASTLE_STACK_CHANGE" demo/web module-change
"$SANDCASTLE_GITHUB_STOP"
sleep 180; "$cli" wait gone --seq 2        # destroyed, by the expiry
digest gone 2                              # destroy_bundle: seq 1's digest
"$SANDCASTLE_GITHUB_START"
"$SANDCASTLE_STACK_CHANGE" main
"$SANDCASTLE_STACK_CHANGE" demo/web main
```

### The service's module on the CLI

The stack at `main`, its module and web's trusted: the refs of `demo/web` as
overrides, on a staging of their own.

```sh
# only code changed: the same module, no wait
"$cli" create svc web=feature && "$cli" wait svc   # seq 1: ready, approval: null
# only the module's text: waits, listing the service's component alone
"$cli" create svc web=module-change && "$cli" wait svc   # seq 2: awaiting_approval (exit 1)
"$cli" status svc
#   approval: {id: …, components: [{repo: demo/web, path: deploy, directories:
#     [{path: deploy, diff_url: <github>/demo/web/tree/<sha>/deploy}]}]}
"$SANDCASTLE_APPROVER_CLI" approve "$(id svc)" && "$cli" wait svc   # the same seq: ready
curl -sS "$("$cli" status svc | sed -n 's/^  web_module: //p')"     # <p>The web module says: changed by module-change.</p>
# an escaping and a remote module source: failed at trust, naming the service
"$cli" create svc web=escaping-module && "$cli" wait svc   # failed, error.step: trust, its message (exit 1)
"$cli" create svc web=remote-module && "$cli" wait svc     # failed at trust (exit 1)
"$cli" destroy svc
```

## The asset service: `demo/site`

`site` is built into an asset bundle, not an image (`output: assets`, the
stage `assets`): its Dockerfile's `assets` stage holds the files of
`public/`, its `index.html` templated with the build arg `STAGING`, which the
config sets to `{name}`, the staging's name. Each staging builds its own
(no staging ever reuses another's build, even an identical one), and its
updates reuse it while it is unchanged; a staging created again under a
destroyed name builds it anew. The
build exports the stage's files (`buildx build --output type=local`), pushes
them to the staging's own repository of the stand's registry as an OCI
artifact and indexes its digest. Before
every apply and destroy, the files are pulled by that digest into a local
directory, `assets.site` in the stack, which copies them into a busybox
`httpd` container (`upload` blocks, no bind mount: the stand's Docker daemon
may not see the host's directories). `urls.site` serves the page "Assets of
`<name>`", and the stack's probe checks that it shows the name.

| ref of `demo/site` | what it does |
|---|---|
| `main` | the page "Assets of `<name>`", "site from main", a sans-serif stylesheet |
| `second` | other content: "site from second: new content", another stylesheet; a new build, another digest |
| `broken-build` | a step of the asset stage fails: the staging fails at build |

The events of a seq show the asset: `asset` (with `image.built` true for a
miss, false for a hit, and `image.reference`), `asset_pushed` (on a miss, the
full reference `<registry>/sandcastle/<EPIC_ID>-i/<name>-<seq>@sha256:…`,
where `<seq>` is the seq of the create that began the staging: the same for
all its updates, a new one once the name is created again) and
`asset_pulled` (before the `apply_bundle`, and before a `destroy_bundle`).
`"$SANDCASTLE_REGISTRY_GET" <reference>` asks the registry for it.

## A fresh slow build miss

Builds are keyed by their inputs (the fetched files, the Dockerfile, the
target, the build args, the output kind, the builder's version) within one
staging, so its updates reuse its build of `slow-build`. Every other staging
builds it again, but the Docker daemon's layer cache is shared by all, so that
build finds its slow step cached and is quick. For a build that is slow again
(to kill an execution during a build once more, or to have an update of a
staging wait for the build its older seq claimed), ask for a ref no one asked
for before:
`slow-build-<x>`, where `<x>` is any new suffix of lowercase letters, digits and
`-` that starts with a letter or a digit (for instance the time: `slow-build-$(date +%H%M%S)`). The running fake
GitHub serves it on request, without a restart and without a change to
`repos/`: the tree of `slow-build` under a SHA of its own, with the greeting
`hello from slow-build-<x>`. Its Dockerfile copies the greeting before the slow
step, so the new greeting misses the build index and the Docker daemon's
layer cache alike, and the build output shows `building slowly` executing.

```sh
ref="slow-build-$(date +%H%M%S)"
# create_staging {"name": "x", "overrides": {"hello": "'"$ref"'"}}
```

Two stagings created with the same new `<x>` each build it: the first one's
build runs the slow step, the second one's finds it in the layer cache.

## GitHub down: stop and restore the fake GitHub

Destroy and TTL expiry run from the bundle the apply stored, without GitHub.
To see it, stop the stand's fake GitHub alone, and start it again afterwards.
`stack-up` prints both commands, each the path of a script that runs as it is
copied, from any directory:

```sh
"$SANDCASTLE_GITHUB_STOP"    # or the printed path itself, e.g. ~/.local/state/sandcastle/stacks/<EPIC_ID>/github-stop
"$SANDCASTLE_GITHUB_START"   # .../stacks/<EPIC_ID>/github-start
```

Stopping ends the fake GitHub's process only: `serve`, the data directory and
the running stagings stay; GitHub calls fail meanwhile (a create fails to
resolve its refs). Starting it again binds the same address
(`SANDCASTLE_GITHUB_URL`) and serves `repos/` as before, so the same refs
resolve to the same SHAs. Running `stack-up` again while the fake GitHub is
stopped restores it the same way (as it restarts a `serve` that died), and
prints the same values.

## The stand's registry

Asset bundles go to the stand's OCI registry: one container per `EPIC_ID`
(`SANDCASTLE_REGISTRY_CONTAINER`, image `registry:3.0.0`), labelled with the
instance, its data on a volume of the same name and label. `stack-up` prints
its address (`SANDCASTLE_REGISTRY`, `host:port`, plain HTTP, no
authentication; `serve` and every execution read it from `config.yaml`'s
`cloud.local.registry`) and a script that asks it for an artifact by the full
reference an event names:

```sh
"$SANDCASTLE_REGISTRY_GET" "$SANDCASTLE_REGISTRY/<repository>@sha256:<digest>"
# prints the artifact's manifest and exits 0 when the registry has it; 1 naming the status when not
```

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
on the stand) since the first pass that found it so: an asset's manifest by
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
