# The demo project

`repos/<owner>/<repo>/<ref>/` is one ref of a repository the stand's fake
GitHub serves (it reads `repos/` once, when it starts; a ref's SHA is a hash of
its files). `demo/infra` holds the stack, `demo/web` the second service,
`demo/hello` the service whose refs show how a staging behaves:

| ref of `demo/hello` | what it does |
|---|---|
| `main`, `feature` | build, migrate and answer: the staging ends `ready` |
| `broken-build`, `broken-migrate`, `broken-apply` | fail at build, at migrate, at apply |
| `slow-migrate` | the migration takes about 30s; it prints `migration begins` at once and `migration ends` at the end (`docker logs` shows the first while it runs) |
| `slow-build` | the image build takes about 30s (a `sleep` step) |
| `slow-build-<x>` | `slow-build` with the greeting `hello from slow-build-<x>`: a fresh slow build miss (below) |
| `slow-probe` | the service listens only after about 30s; the stack's hello probe waits up to 60s |

The slow refs otherwise behave like `main`: the staging ends `ready`.

## A fresh slow build miss

Builds are keyed by their inputs (the fetched files, the Dockerfile, the
target, the build args, the builder's version), so `slow-build` builds once and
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
