# Stacks and modules on the stand

The demo stack and its modules, the asset service, a fresh slow build miss and GitHub down, walked on the stand ([the stand](README.md)).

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
| `remote-module` | `stack/remote.tf` calls `git::https://github.com/demo/modules.git//notice?ref=v1`, a tag | fails at the step `trust`: `stack/remote.tf: module "remote" has the source "git::https://github.com/demo/modules.git//notice?ref=v1": its ref must be a full commit SHA (?ref=<40 hex digits> and no other parameter), not a branch, a tag or a short SHA`; nothing is built or applied |
| `escaping-module` | `stack/escaping.tf` calls `../../outside` | fails at the step `trust`: `stack/escaping.tf: module "escaping" has the source "../../outside", which leaves the repository` |
| `read-outside` | `stack/readme.tf` outputs `file("../README.md")` | waits (other content); approved, the same seq fails at the step `apply`: `no file exists at "../README.md"` (the bundle does not hold it) |
| `remote-pinned` | `modules/notice/banner.tf` calls `git::https://github.com/demo/modules.git//banner?ref=e8efb9872c480e38a336180aa1ca138f06f706f9` (the fake's commit of `demo/modules`' `main`), and `banner_override.tf` makes the notice page show its text | waits, listing the remote module under the stack's component (`demo/modules`, that commit, `banner`, its link); approved, `urls.notice` shows `The banner module of demo/modules says: hello from main.` |
| `remote-pin-change` | `remote-pinned` with the pin `509aef8862e5512c1e758c6924acbb33c3d20104` (`demo/modules`' `banner-change`) | waits on another id, listing that commit; approved, `urls.notice` shows `The banner module of demo/modules says: hello from banner-change.` |
| `remote-unlisted` | `stack/remote.tf` calls `github.com/demo/unlisted//banner?ref=e8efb9872c480e38a336180aa1ca138f06f706f9`, a repository the stand config's `repos` does not list | fails at the step `trust`: `stack/remote.tf: module "banner" has the source "github.com/demo/unlisted//banner?ref=e8efb9872c480e38a336180aa1ca138f06f706f9": the repository demo/unlisted is not in repos, so no module is fetched from it` |
| `remote-registry` | `stack/remote.tf` calls the OpenTofu registry's `terraform-aws-modules/vpc/aws` | fails at the step `trust`: `stack/remote.tf: module "banner" has the source "terraform-aws-modules/vpc/aws": only a local source (./…, ../…) or a GitHub git source pinned to a full commit SHA is accepted: git::https://github.com/<owner>/<repo>[.git][//<dir>]?ref=<commit SHA> or github.com/<owner>/<repo>[.git][//<dir>]?ref=<commit SHA>` |
| `remote-other-host` | `stack/remote.tf` calls `git::https://gitlab.com/demo/modules.git//banner?ref=e8efb9872c480e38a336180aa1ca138f06f706f9` | fails at the step `trust`: `stack/remote.tf: module "banner" has the source "git::https://gitlab.com/demo/modules.git//banner?ref=e8efb9872c480e38a336180aa1ca138f06f706f9": only a local source (./…, ../…) or a GitHub git source pinned to a full commit SHA is accepted: git::https://github.com/<owner>/<repo>[.git][//<dir>]?ref=<commit SHA> or github.com/<owner>/<repo>[.git][//<dir>]?ref=<commit SHA>` |
| `tf-module` | `main` plus `stack/calls.tf`, which calls `../modules/tf-only` (a module of one output, no resource), and `stack/calls.tofu`, which OpenTofu reads in its place and which calls nothing | under OpenTofu, waits (other content) listing `modules/notice` and `stack`; under Terraform, waits on another id listing `modules/notice`, `modules/tf-only` and `stack` ([Terraform on the stand](config.md#terraform-on-the-stand)) |

The `remote-*` refs other than `remote-module`, and `tf-module`, hold only the files they
change: each has a file `.base` naming the ref it derives from (`main`, or
`remote-pinned` for `remote-pin-change`), and the fake GitHub serves it as
that ref's tree plus its own files, under a SHA of its own. The pins are the
fake's real SHAs. `demo/modules` (listed in the stand config's `repos`) has
`main`, whose `banner/main.tf` gives the text, and `banner-change`, the same
module with the text `… hello from banner-change.`
(`"$SANDCASTLE_STACK_CHANGE" demo/modules banner-change` is "a commit pushed
to its branch": the pins do not follow it).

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
| `pr-greeting` | `main` with only its greeting changed (`web from pr-greeting`): the same module; named like `#3`'s head branch of `demo/hello`, so a create by comment on `#3` deploys it ([below](pulls.md#commands-by-comment-on-pull-requests)) | ready, `approval: null` |
| `broken` | its page never shows its SHA (main's module) | fails at the step `probe` |
| `module-change` | only the module's text changes (`The web module says: changed by module-change.`) | waits with an approval listing only the service's component (`demo/web`, `deploy`) at that commit; approved, the same seq is ready and `urls.web_module` shows the changed text |
| `escaping-module` | `deploy/escaping.tf` calls `../../outside` | fails at the step `trust`: `the service web (demo/web): deploy/escaping.tf: module "outside" has the source "../../outside", which leaves the repository` |
| `remote-module` | `deploy/remote.tf` calls `git::https://github.com/demo/modules.git//page?ref=v1`, a tag | fails at the step `trust`: `the service web (demo/web): deploy/remote.tf: module "remote" has the source "git::https://github.com/demo/modules.git//page?ref=v1": its ref must be a full commit SHA (?ref=<40 hex digits> and no other parameter), not a branch, a tag or a short SHA` |

### Each case on MCP, REST and the CLI

The same block answers on each surface: the CLI's `status <name>`
(YAML), REST's `GET "$SANDCASTLE_REST_URL/stagings/<name>"` and MCP's
`get_staging {"name": "<name>"}` (JSON); `list`, `GET /v1/stagings` and
`list_stagings` carry its `approval`. Approvals are REST's and the CLI's
only.

```sh
EPIC_ID=… ./scripts/stack-down.sh   # a fresh stand, with the short TTL
eval "$(EPIC_ID=… env SANDCASTLE_TTL=2m SANDCASTLE_EXPIRY_INTERVAL=30s SANDCASTLE_STAGINGS=3 ./scripts/stack-up.sh)"
cli="$SANDCASTLE_CLI"; auth="Authorization: Bearer $SANDCASTLE_TOKEN"
block() { curl -sS "$SANDCASTLE_REST_URL/stagings/$1" -H "$auth"; }   # REST
id() { "$cli" status "$1" | sed -n 's/^  id: //p'; }
"$SANDCASTLE_APPROVER_LOGIN"
# main, on a fresh stand: waits; two components, the stack (both its directories) then web's module
"$cli" create demo && "$cli" wait demo     # status: awaiting_approval (exit 1)
"$cli" status demo
#   approval: {id: …, components: [{repo: demo/infra, path: stack, directories:
#     [{path: modules/notice, diff_url: <github>/demo/infra/compare/main...<sha>},
#      {path: stack, diff_url: <github>/demo/infra/compare/main...<sha>}]},
#     {repo: demo/web, path: deploy, directories:
#     [{path: deploy, diff_url: <github>/demo/web/compare/main...<sha>}]}]}
block demo                                 # the same block as JSON (MCP: get_staging)
curl -sS "<a diff_url>"                    # nothing to compare (the stack: main's head); web's: its changes against main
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
#     [{path: deploy, diff_url: <github>/demo/web/compare/main...<sha>}]}]}
curl -sS "<its diff_url>"                  # the compare page: deploy/main.tf's change against main
"$SANDCASTLE_APPROVER_CLI" approve "$(id svc)" && "$cli" wait svc   # the same seq: ready
curl -sS "$("$cli" status svc | sed -n 's/^  web_module: //p')"     # <p>The web module says: changed by module-change.</p>
# an escaping and a remote module source: failed at trust, naming the service
"$cli" create svc web=escaping-module && "$cli" wait svc   # failed, error.step: trust, its message (exit 1)
"$cli" create svc web=remote-module && "$cli" wait svc     # failed at trust (exit 1)
"$cli" destroy svc
```

### Remote modules: `demo/modules`

The stack at `remote-pinned` calls the module `banner` of `demo/modules`
pinned to a commit. Sandcastle fetches it at that commit from the fake
GitHub, and it is part of the stack's component: the approval lists it with
its repository, commit, directory and a link to it at that commit
(`remote_modules`), the bundle holds its files under
`sandcastle-remote/demo/modules/<commit>/`, and materialising the bundle
writes in `modules/notice` an override file of Sandcastle's own
(`sandcastle_override.tf.json`, not stored) pointing the call at that copy,
so OpenTofu downloads no module. Run it on a stand whose `main` and web's
module are approved (the walks above).

```sh
# the pinned call: waits, the remote module under the stack's component
"$SANDCASTLE_STACK_CHANGE" remote-pinned
"$cli" create rm && "$cli" wait rm         # seq 1: awaiting_approval (exit 1)
"$cli" status rm
#   approval: {id: …, components: [{repo: demo/infra, path: stack, directories:
#     [{path: modules/notice, …}, {path: stack, …}],
#     remote_modules: [{repo: demo/modules, commit: e8efb9872c480e38a336180aa1ca138f06f706f9, path: banner,
#       diff_url: <github>/demo/modules/compare/main...e8efb9872c480e38a336180aa1ca138f06f706f9}]}]}
block rm                                   # the same as JSON (MCP: get_staging)
curl -sS "<github>/demo/modules/compare/main...e8efb9872c480e38a336180aa1ca138f06f706f9"   # nothing to compare: pinned at main's head
# approved over REST: the same seq goes on, the page shows the remote module's text
curl -sS -X POST "$SANDCASTLE_REST_URL/approvals/$(id rm)" \
  -H "Authorization: Bearer $SANDCASTLE_APPROVER_TOKEN"
"$cli" wait rm                             # seq 1: ready
curl -sS "$("$cli" status rm | sed -n 's/^  notice: //p')"   # <p>The banner module of demo/modules says: hello from main.</p>
# the stored bundle holds the remote module's files, and no override file
grep -o '"path":"[^"]*","exec"' "$SANDCASTLE_DATA_DIR/data/store/bundles/rm-1/$(digest rm 1)" | cut -d'"' -f4
#   modules/notice/banner.tf / modules/notice/banner_override.tf / modules/notice/main.tf /
#   sandcastle-modules/web/deploy/main.tf /
#   sandcastle-remote/demo/modules/e8efb9872c480e38a336180aa1ca138f06f706f9/banner/main.tf /
#   stack/.terraform.lock.hcl / stack/main.tf
# a commit pushed to demo/modules' branch: the pin holds, no approval, the old text
"$SANDCASTLE_STACK_CHANGE" demo/modules banner-change
"$cli" create rm2 && "$cli" wait rm2       # ready, approval: null
curl -sS "$("$cli" status rm2 | sed -n 's/^  notice: //p')"  # … hello from main.
"$cli" destroy rm2
# the pin of the changed commit: another id, listing that commit; approved with the CLI
"$SANDCASTLE_STACK_CHANGE" remote-pin-change
"$cli" create rm2 && "$cli" wait rm2       # awaiting_approval, commit 509aef8862e5512c1e758c6924acbb33c3d20104 (exit 1)
curl -sS "<github>/demo/modules/compare/banner-change...509aef8862e5512c1e758c6924acbb33c3d20104"   # its diff_url: nothing to compare, demo/modules' default is banner-change now
"$SANDCASTLE_APPROVER_CLI" approve "$(id rm2)" && "$cli" wait rm2   # ready
curl -sS "$("$cli" status rm2 | sed -n 's/^  notice: //p')"  # … hello from banner-change.
"$cli" destroy rm2
# refused at trust, each with its message in the table above; nothing fetched or built
for r in remote-unlisted remote-registry remote-other-host remote-module; do
  "$SANDCASTLE_STACK_CHANGE" "$r"; "$cli" create bad && "$cli" wait bad   # failed, error.step: trust (exit 1)
done
"$cli" destroy bad
# with the fake GitHub stopped, destroy runs from the bundle, the remote module in it
"$SANDCASTLE_GITHUB_STOP"
"$cli" destroy rm && "$cli" wait rm        # seq 2: destroyed
"$SANDCASTLE_GITHUB_START"
# expiry, the same way: a staging that calls the remote module, left past the TTL
"$SANDCASTLE_STACK_CHANGE" remote-pinned
"$cli" create rmx && "$cli" wait rmx       # ready (approved above)
"$SANDCASTLE_GITHUB_STOP"
sleep 180; "$cli" wait rmx --seq 2         # destroyed, by the expiry
"$SANDCASTLE_GITHUB_START"
"$SANDCASTLE_STACK_CHANGE" main
"$SANDCASTLE_STACK_CHANGE" demo/modules main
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
