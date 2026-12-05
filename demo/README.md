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
| `slow-probe` | the service listens only after about 30s; the stack's hello probe waits up to 60s |

The slow refs otherwise behave like `main`: the staging ends `ready`.

BuildKit caches `slow-build`'s slow step after one success. To make its build
slow again (to kill an execution during a build once more), clear the build
cache of the Docker daemon the stand builds on: `docker builder prune --force`
(it drops the daemon's whole build cache, never an image or a container).
