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

| ref of `demo/infra` | what it is |
|---|---|
| `main` | the default branch: the stack in `stack/` |
| `stack-comment` | `main`'s stack with one comment more: other content (another component digest, another approval id), the same apply |

`"$SANDCASTLE_STACK_CHANGE"` makes `stack-comment` the default branch of
`demo/infra` in the fake GitHub (`"$SANDCASTLE_STACK_CHANGE" main` goes
back), so the next create or update resolves the stack to it.

No stack content is trusted on a fresh stand: the first create waits at
`awaiting_approval` until the approver approves its `approval.id`
(`"$SANDCASTLE_APPROVER_LOGIN"` once, then `"$SANDCASTLE_APPROVER_CLI"
approve <id>`). Each stack's content is approved once; trust stays across
restarts of `serve` and `stack-up` (it lives in the Store of the data
directory), until `stack-down` removes the stand.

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
