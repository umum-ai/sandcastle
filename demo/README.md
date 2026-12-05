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

## The asset service: `demo/site`

`site` is built into an asset bundle, not an image (`output: assets`, the
stage `assets`): its Dockerfile's `assets` stage holds the files of
`public/`, its `index.html` templated with the build arg `STAGING`, which the
config sets to `{name}`, the staging's name. So each staging name has a build
of its own, reused by the updates and the re-creations of that name. The
build exports the stage's files (`buildx build --output type=local`), pushes
them to the stand's registry as an OCI artifact and indexes its digest. Before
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
full reference `<registry>/sandcastle/<EPIC_ID>-i/assets@sha256:…`) and
`asset_pulled` (before the `apply_bundle`, and before a `destroy_bundle`).
`"$SANDCASTLE_REGISTRY_GET" <reference>` asks the registry for it.

## A fresh slow build miss

Builds are keyed by their inputs (the fetched files, the Dockerfile, the
target, the build args, the output kind, the builder's version), so
`slow-build` builds once and
every later staging of it reuses that build. For a build that is slow again
(to kill an execution during a build once more, or to create two stagings that
need the same unbuilt image), ask for a ref no one asked for before:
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

Two stagings created with the same new `<x>` share its one build.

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

The sweeper deletes an asset from this registry once no staging that is not
destroyed has used it for more than twice `limits.ttl` (about 4 to 5 minutes
on the stand after the destroy): the manifest by digest, with every tag, in
the instance's repository only, and the build index's entries naming it. A
reconciler pass of `serve` logs one line, `swept asset
<registry>/sandcastle/<EPIC_ID>-i/assets@sha256:…; last held by <name> seq
<n>` (`sandcastle reconcile` prints it); then
`"$SANDCASTLE_REGISTRY_GET"` answers 404 for it, and a staging that needs it
again builds and pushes it anew (`asset` with `built` true, `asset_pushed`).
An artifact pushed by hand under a digest Sandcastle never recorded, or
kept in another repository, is never deleted (a tag pushed by hand onto a
recorded digest goes with that manifest); the registry's blob storage is left to its own garbage collection.
