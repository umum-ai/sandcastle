# The stand and its demo project

How the stand works (`stack-up`, `stack-down`, what they print, the fake
GitHub, the registry, the approver), the demo project its fake GitHub serves,
and the walks of each case on MCP, REST and the CLI, of a foreign lock
on a staging's state, of containers outside a staging's state, and of
`validate`.

## The stand: `stack-up` and `stack-down`

The stand, the local instance, is started by `scripts/stack-up.sh` and stopped
by `scripts/stack-down.sh` (the `stack-up` / `stack-down` scripts of
`t3.json`): `serve` on the local adapter, a fake GitHub serving a demo
project, all of it keyed by `EPIC_ID`. The `stack-up` entry of `t3.json`
starts it with `limits.ttl` 2m, `limits.expiry_interval` 30s and
`limits.stagings` 3 (`SANDCASTLE_TTL`, `SANDCASTLE_EXPIRY_INTERVAL`,
`SANDCASTLE_STAGINGS`); the script's own defaults are 72h, 5m and 6.

It prints the instance URL (the tokens' audience), a ready Sandcastle token of
the allowed demo account, the fake GitHub's tokens of an allowed and a
not-allowed demo account, a ready command that exchanges a GitHub token for a
fresh Sandcastle token, and for the browser flow a ready authorization URL of
the pre-registered `demo-client` and one of the document client (each a fixed
state, the challenge of a verifier made once per stand, which it prints too),
the document client's id, a ready command that redeems a code of either client
(its id given, `demo-client` by default) and prints the access and the refresh
token, and a ready command that, given a refresh token and its client, prints
the new pair, or the OAuth error's code (e.g. `invalid_grant`) and fails; the
exchange command prints the access token alone.

The fake GitHub serves the document client's Client ID Metadata Document
(`/clients/demo.json`, its redirect URI the demo page, its URLs at the host
the request reached), and one wrong document per refusal: another `client_id`,
the demo page not listed, not JSON, valid but over 64 KiB, a `client_secret`,
and auth method `client_secret_basic`; the config allows plain `http` client
ids for them. The fake GitHub is also the stand's GitHub App: its user
authorization page (pick `demo-agent`, `demo-outsider`, `demo-approver` or
cancel), its token endpoint (client id and secret, PKCE verifier,
`redirect_uri`; GitHub's 200 with `error` for a refusal; user tokens `ghu_…`,
codes `fakecode_…`) and the demo client's redirect page, which shows the code
and state, or the error. `stack-up` makes the App's client secret once per
stand in the secret area of `serve`'s data directory, where `serve` and the
fake GitHub read it at every start; nothing prints it. The instance
settings (`settings.yaml`) pre-register a second client, `demo-other-client`,
with the same redirect URI, to check that a code is bound to its client. The
config is the control repository's (`demo/control`, its file
`sandcastle.yaml`), which `stack-up` generates under the stand's directory
(`control/`) before the fake GitHub first loads it: one branch per config,
each holding only its file, `main` the stand's; `SANDCASTLE_CONFIG_CHANGE`,
run as copied with one of `no-agent` (demo-agent out of `allow`),
`no-approver` (the approver out of `allow`), `low-stagings`
(`limits.stagings` 1) and `missing-repo` (`demo/site` out of `repos`), or
with none for `main`, makes that branch the default one. Only an approved
config is in effect, and `serve` starts with none: on a fresh stand,
`stack-up` approves the first one as an approver does on any instance (the
approver's CLI logs in by exchange, waits for the config to show as pending,
then `approve-config <id>`), and only then exchanges demo-agent's token;
`SANDCASTLE_UNAPPROVED=1` leaves it pending and prints `SANDCASTLE_TOKEN`
empty ([the config on the stand](#the-config-on-the-stand) walks both). Its
header says how to switch the config, where the wrong documents are and
which document URL cannot be reached
(`http://127.0.0.1:1/clients/demo.json`), and where to search for leaked
GitHub tokens, codes, refresh tokens or the secret.

It prints the MCP URL and REST's base (`SANDCASTLE_REST_URL`, the instance URL
with `/v1`) beside the token, and the CLI of the stand: `SANDCASTLE_BIN` (the
binary it built), `SANDCASTLE_CLI` (a script that runs it with
`SANDCASTLE_URL` the stand's and `SANDCASTLE_TOKEN_DIR` a throwaway token
directory of the stand, `SANDCASTLE_CLI_TOKENS`, each unless the caller
exports another; it sets no `SANDCASTLE_TOKEN`). Its header says how to set
and unset [the link password](#the-link-password-on-the-stand) and where to
search for its leak.

The stand's human approver is `demo-approver` (`SANDCASTLE_APPROVER`): in
`allow` and the one login of `SANDCASTLE_APPROVERS`, which `stack-up` puts in
`serve`'s environment at every start of it; `demo-agent` is no approver.
`stack-up` prints the approver's Sandcastle token
(`SANDCASTLE_APPROVER_TOKEN`, by exchange, beside `SANDCASTLE_TOKEN`), its
GitHub token (`SANDCASTLE_APPROVER_GITHUB_TOKEN`), `SANDCASTLE_APPROVER_CLI`
(the stand's CLI as the approver whatever the caller exports: the stand's URL,
the token directory `SANDCASTLE_APPROVER_CLI_TOKENS`, no `SANDCASTLE_TOKEN`)
and `SANDCASTLE_APPROVER_LOGIN` (that CLI's `login --github-token` with the
approver's GitHub token).

The fake GitHub answers a directory's `diff_url`,
`<github.web>/<owner>/<repo>/tree/<sha>/<path>`, with a page listing that
directory's files at that commit with their contents, and names as a
repository's default branch the one its file of default branches
(`$SANDCASTLE_DATA_DIR/default-branches`, read at every request) names, else
`main`.

Whether the stand is alive or `serve` is back up is judged without the printed
token (it expires, and its account may be out of `allow`): a refused token
never makes `stack-up` tear the stand down. `stack-down` removes the registry,
any collector and the gate. When the stand exists and only `serve` died,
`stack-up` starts `serve` again on the same address with the same settings and
signing key, keeping the data (the approved config with it: a restart
approves nothing), the registry's content, the running stagings
and the earlier lines of `serve`'s log.

## The demo project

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
| `pr-greeting` | the head branch of the pull request `#3`: `main` with the greeting `hello from pull request 3` |
| `pr-closed` | the head branch of the closed pull request `#4`: `main` with the greeting `hello from closed pull request 4` |
| `pr-merged` | the head branch of the merged pull request `#6`: `main` with the greeting `hello from merged pull request 6` |

The slow refs otherwise behave like `main`: the staging ends `ready`.

### Pull requests of `demo/hello`

The fake GitHub serves four pull requests of `demo/hello` on GitHub's
route, `GET $SANDCASTLE_GITHUB_URL/repos/demo/hello/pulls/<n>`, numbered
apart from its issues (1 and 2, whose numbers answer 404 there, as on
GitHub): a ref `hello=#<n>` deploys the PR's head commit
([docs/github.md](../docs/github.md)).

| PR | state | head | a staging with `hello=#<n>` |
|---|---|---|---|
| `#3` | open | `pr-greeting` of `demo/hello` | ready, answering `hello from pull request 3` (or the greeting of its last push) |
| `#4` | closed | `pr-closed` of `demo/hello` | ready at its last head, answering `hello from closed pull request 4` |
| `#5` | open | `patch-1` of `demo-fork/hello`, a fork | refused `fork_pr`: fork PRs are not deployed |
| `#6` | closed, `merged: true` | `pr-merged` of `demo/hello` | ready at its last head, answering `hello from merged pull request 6` |

Each of them takes comments as an issue does, by its number: its page
`$SANDCASTLE_GITHUB_URL/demo/hello/pull/<n>` (`SANDCASTLE_PR_PAGE` for `#3`)
shows its head branch, its state, its comments (Sandcastle's replies
included) and the form to post one; `SANDCASTLE_COMMENT` posts on its
number; the delivery of each comment marks the issue as a pull request
(`issue.pull_request`), as GitHub's does. A command there has the PR as
its basis ([below](#commands-by-comment-on-pull-requests)).

Any other number answers 404, and a `hello=#<n>` of it is refused
`unresolved_ref`: `#<n> is no pull request of demo/hello`; so is a number
too large for a PR (past `u64`, as `#99999999999999999999`), even if a
branch had that name.

A push to `#3`'s head, from a shell on the stand: a new commit on
`pr-greeting`, its tree that of the head before with the greeting `hello from
pull request 3, push <k>` (k counting the pushes since the fake GitHub
started), under a SHA of its own. The PR and the branch then name it; every
earlier head stays fetchable and buildable by its SHA. Pushes are kept in
the fake GitHub's memory: a restart of the stand forgets them, and `#3`'s
head is `pr-greeting` again.

```sh
curl -sS -X POST "$SANDCASTLE_GITHUB_URL/_stand/repos/demo/hello/pulls/3/push"
#   {"number":3,"ref":"pr-greeting","sha":"<40 hex>","greeting":"hello from pull request 3, push 1"}
curl -sS "$SANDCASTLE_GITHUB_URL/repos/demo/hello/pulls/3" | jq -r .head.sha   # that SHA
```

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
| `tf-module` | `main` plus `stack/calls.tf`, which calls `../modules/tf-only` (a module of one output, no resource), and `stack/calls.tofu`, which OpenTofu reads in its place and which calls nothing | under OpenTofu, waits (other content) listing `modules/notice` and `stack`; under Terraform, waits on another id listing `modules/notice`, `modules/tf-only` and `stack` ([Terraform on the stand](#terraform-on-the-stand)) |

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
| `pr-greeting` | `main` with only its greeting changed (`web from pr-greeting`): the same module; named like `#3`'s head branch of `demo/hello`, so a create by comment on `#3` deploys it ([below](#commands-by-comment-on-pull-requests)) | ready, `approval: null` |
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
#       diff_url: <github>/demo/modules/tree/e8efb9872c480e38a336180aa1ca138f06f706f9/banner}]}]}
block rm                                   # the same as JSON (MCP: get_staging)
curl -sS "<github>/demo/modules/tree/e8efb9872c480e38a336180aa1ca138f06f706f9/banner"   # banner/main.tf at that commit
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

## The config on the stand

The config is the control repository's file, in effect only once approved
([REST](../docs/rest.md): `GET /v1/config`, `POST /v1/config/{id}`; the CLI's
`config` and `approve-config`; never over MCP). `"$SANDCASTLE_CONFIG_CHANGE"
<config>` switches the head; the next reconciler pass (`serve`'s, every 30s on
the stand, or `"$SANDCASTLE_RECONCILE"` at once) shows it as pending, with
its id, commit, link and problems; the approver approves it, and it applies
from the next call, `serve` not restarted. Run on a fresh stand (`stack-up`
approved `main`; the first create waits for the approver, as in [the walk of
each case](#each-case-on-mcp-rest-and-the-cli)), within the 2-minute TTL of
each wait:

```sh
eval "$(EPIC_ID=… env SANDCASTLE_TTL=2m SANDCASTLE_EXPIRY_INTERVAL=30s SANDCASTLE_STAGINGS=3 ./scripts/stack-up.sh)"
unset SANDCASTLE_TOKEN
cli="$SANDCASTLE_CLI" acli="$SANDCASTLE_APPROVER_CLI"
printf %s "$SANDCASTLE_GITHUB_TOKEN" | "$cli" login --github-token
"$SANDCASTLE_APPROVER_LOGIN"
id() { "$cli" status "$1" | sed -n 's/^  id: //p'; }                        # a staging's approval id
pending() { "$acli" config | sed -n "/^pending:/,\$ s/^  id: '\{0,1\}\([0-9a-f]*\).*/\1/p"; }   # the pending config's id
pid() { cut -d' ' -f1 "$SANDCASTLE_DATA_DIR/serve.id"; }                      # serve's
"$acli" config                 # current: {commit: <sha>, id: <16 hex>} (stack-up's approval), pending: null
curl -sS "$SANDCASTLE_REST_URL/config" -H "Authorization: Bearer $SANDCASTLE_APPROVER_TOKEN"   # the same as JSON
# demo-agent out of allow: pending within one pass, the current config still in effect
"$SANDCASTLE_CONFIG_CHANGE" no-agent
"$SANDCASTLE_RECONCILE"        # the config <id> of demo/control at <commit> is pending, with 0 problems
"$acli" config                 # pending: {commit, id, link: <github>/demo/control/blob/<commit>/sandcastle.yaml, problems: []}
curl -sS "$SANDCASTLE_REST_URL/config" -H "Authorization: Bearer $SANDCASTLE_APPROVER_TOKEN"   # {"current":{…},"pending":{…}}
curl -sS "$("$acli" config | sed -n 's/^  link: //p')"   # the file at that commit: allow: [demo-approver]
"$cli" create cfg && "$cli" wait cfg      # still allowed: awaiting_approval (exit 1)
"$acli" approve "$(id cfg)" && "$cli" wait cfg   # ready
"$cli" approve-config "$(pending)"        # not_approver: … (exit 1): demo-agent is no approver
p="$(pid)"; nope="$(pending)"
"$acli" approve-config "$nope"            # commit: <commit>, id: <id>
"$cli" list                               # unauthorized: … (exit 1): out of allow from this call on
"$SANDCASTLE_EXCHANGE" "$SANDCASTLE_GITHUB_TOKEN"   # invalid_request: … (exit 1)
[ "$(pid)" = "$p" ] && echo "serve not restarted"
"$acli" approve-config "$nope"            # stale_config: … (exit 1): it was pending, no longer
"$acli" approve-config 0123456789abcdef   # unknown_config: … (exit 1): never pending
# back to the stand's: pending, approved, demo-agent creates again
"$SANDCASTLE_CONFIG_CHANGE" && "$SANDCASTLE_RECONCILE" && "$acli" approve-config "$(pending)"
"$cli" create cfg && "$cli" wait cfg      # ready
# MCP has no config tool: the six staging tools alone
curl -sS "$SANDCASTLE_MCP_URL" -H "Authorization: Bearer $("$SANDCASTLE_EXCHANGE" "$SANDCASTLE_GITHUB_TOKEN")" \
  -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' \
  -H 'Mcp-Protocol-Version: 2026-07-28' -H 'Mcp-Method: tools/list' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientInfo":{"name":"walk","version":"0"},"io.modelcontextprotocol/clientCapabilities":{}}}}'
# the broken config: pending with its problem, refused naming it, the current one in effect
"$SANDCASTLE_CONFIG_CHANGE" missing-repo
"$SANDCASTLE_RECONCILE"        # … is pending, with 1 problem
"$acli" config                 # pending: problems: ["repos does not list demo/site (the service site's): …"]
"$acli" approve-config "$(pending)"   # config_problems: the config <id> has problems, and is not approved: repos does not list demo/site … (exit 1)
"$acli" config                 # current: unchanged
"$cli" create cfg && "$cli" wait cfg  # ready
# low-stagings (limits.stagings 1): with cfg live, another name is refused
"$SANDCASTLE_CONFIG_CHANGE" low-stagings && "$SANDCASTLE_RECONCILE" && "$acli" approve-config "$(pending)"
"$cli" create cfg2             # staging_limit: 1 stagings are live, the staging limit (limits.stagings) is 1: … (exit 1)
# no-approver: the approver approves what a staging waits on, and runs no staging operation
"$SANDCASTLE_CONFIG_CHANGE" no-approver && "$SANDCASTLE_RECONCILE" && "$acli" approve-config "$(pending)"
"$SANDCASTLE_STACK_CHANGE"     # stack-comment, which nothing approved yet
"$cli" create cfg && "$cli" wait cfg      # awaiting_approval (exit 1)
"$acli" approve "$(id cfg)" && "$cli" wait cfg   # the same seq: ready
"$acli" create mine            # unauthorized: … (exit 1)
curl -sS -X POST "$SANDCASTLE_REST_URL/stagings" -H "Authorization: Bearer $SANDCASTLE_APPROVER_TOKEN" \
  -d '{"name": "mine"}'        # {"code":"unauthorized",…} (401)
"$SANDCASTLE_STACK_CHANGE" main
"$SANDCASTLE_CONFIG_CHANGE" && "$SANDCASTLE_RECONCILE" && "$acli" approve-config "$(pending)"
```

A restart of `serve` with a head no one approved: `serve` keeps the approved
config (in the Store) and shows the head's as pending after the pass at its
start; nothing is approved by the restart.

```sh
"$SANDCASTLE_CONFIG_CHANGE" no-agent
kill "$(pid)"                                     # serve alone
EPIC_ID=$SANDCASTLE_EPIC_ID ./scripts/stack-up.sh >/dev/null   # starts serve again
"$acli" config                 # current: main's id, as before the restart; pending: no-agent's
"$cli" list                    # main's allow applies: demo-agent's call answers
"$SANDCASTLE_CONFIG_CHANGE" && "$SANDCASTLE_RECONCILE"   # the pending config <id> is withdrawn: the head of demo/control at <commit> is the current config
```

A fresh instance with nothing approved (another `EPIC_ID`, or after
`stack-down`): `SANDCASTLE_UNAPPROVED=1` makes `stack-up` skip the approval;
`SANDCASTLE_TOKEN` is empty, every staging operation is refused `no_config`
(409) until the approver approves, while health, the metadata and OAuth
answer.

```sh
export SANDCASTLE_UNAPPROVED=1
eval "$(EPIC_ID=… env SANDCASTLE_TTL=2m SANDCASTLE_EXPIRY_INTERVAL=30s SANDCASTLE_STAGINGS=3 ./scripts/stack-up.sh)"
unset SANDCASTLE_UNAPPROVED
echo "${SANDCASTLE_TOKEN:-empty}"                 # empty
"$SANDCASTLE_EXCHANGE" "$SANDCASTLE_GITHUB_TOKEN" # invalid_request: … (exit 1): no approved config allows demo-agent
curl -sS "$SANDCASTLE_REST_URL/stagings" -H "Authorization: Bearer $SANDCASTLE_APPROVER_TOKEN"
#   {"code":"no_config","message":"no config is approved yet: …"} (409)
curl -sS "$SANDCASTLE_HEALTH_URL"                 # answers
"$SANDCASTLE_APPROVER_LOGIN"
"$SANDCASTLE_APPROVER_CLI" config                 # current: null, pending: the head's (the pass at serve's start), problems: []
"$SANDCASTLE_APPROVER_CLI" approve-config "$("$SANDCASTLE_APPROVER_CLI" config | sed -n "/^pending:/,\$ s/^  id: '\{0,1\}\([0-9a-f]*\).*/\1/p")"
SANDCASTLE_TOKEN="$("$SANDCASTLE_EXCHANGE" "$SANDCASTLE_GITHUB_TOKEN")"   # now a token
curl -sS -X POST "$SANDCASTLE_REST_URL/stagings" -H "Authorization: Bearer $SANDCASTLE_TOKEN" \
  -d '{"name": "demo"}'                           # {"name":"demo","seq":1,…}
```

`validate` checks a file of the control repository as a config with the
stack's and the module services' checkouts (only `web` has a module); the
problems a pending config shows are among what it reports. [`validate` on
the stand](#validate-on-the-stand) walks it on the stand's file (`main`,
which passes) and on the broken one (`missing-repo`, without `demo/site` in
`repos`).

## The IaC binary on the stand

The stand's `tofu` (mise.toml's 1.13.11, the first on `serve`'s `PATH`) is the
shipped binary: the stand's config names it, and nothing is downloaded. A
config naming another version makes the next execution download it from the
release source, `iac_releases` in `settings.yaml` (OpenTofu's GitHub releases
by default), verify the archive against the release's `SHA256SUMS` and keep
the executable as `$SANDCASTLE_DATA_DIR/data/iac/tofu/<version>/<sha256>`
([bundles](../docs/bundles.md#the-iac-binary)). `"$SANDCASTLE_IAC_SOURCE"
tampered|silent|official|<url>` points `iac_releases` elsewhere; the next
execution reads it, `serve` not restarted. It points `terraform_releases`,
Terraform's source (HashiCorp's releases,
`https://releases.hashicorp.com/terraform`, by default; `official` gives it
back), the same way. The tampered source is the fake GitHub's
(`<github>/tampered-releases`, serving OpenTofu's layout
`v<version>/tofu_<file>` and Terraform's `<version>/terraform_<file>`): its
archives do not match the checksums it serves. The silent one
(`<github>/silent-releases`) never answers: a fetch fails after its bound,
120 s.

The walks that hold OpenTofu as it was before Terraform (milestone 27's
criteria 14–19), each named by its heading and steps:

| criterion | the walk |
|---|---|
| 14, the shipped `tofu` | [OpenTofu on the stand](#opentofu-on-the-stand), step 1 |
| 15, a downloaded OpenTofu version | [OpenTofu on the stand](#opentofu-on-the-stand), steps 2–6 |
| 16, the tampered, missing and silent sources | [OpenTofu on the stand](#opentofu-on-the-stand), steps 7–9 |
| 17, trust and approval | [Each case on MCP, REST and the CLI](#each-case-on-mcp-rest-and-the-cli), [the service's module](#the-services-module-on-the-cli), [remote modules](#remote-modules-demomodules), [REST on the stand](#rest-on-the-stand) |
| 18, the config | [The config on the stand](#the-config-on-the-stand) |
| 19, expiry | [The bundle in the Store](#the-bundle-in-the-store-and-the-digest-a-destroy-runs-from), its last block |

Terraform's walk, criteria 1–13, is [Terraform on the
stand](#terraform-on-the-stand).

### OpenTofu on the stand

This walk and [Terraform's](#terraform-on-the-stand) are the only places
where Sandcastle makes an HTTPS call to a real service (`github.com`, then
its release storage; `releases.hashicorp.com` for Terraform): `ci` replaces
the fetch with a double. Run it on a fresh stand, after [the config's
walk](#the-config-on-the-stand) or on its own (log in as there):

```sh
cli="$SANDCASTLE_CLI" acli="$SANDCASTLE_APPROVER_CLI"
pending() { "$acli" config | sed -n "/^pending:/,\$ s/^  id: '\{0,1\}\([0-9a-f]*\).*/\1/p"; }
approve() { "$SANDCASTLE_CONFIG_CHANGE" "$@" && "$SANDCASTLE_RECONCILE" && "$acli" approve-config "$(pending)"; }
iac() { "$cli" logs "$1" ${2:+--seq "$2"} | grep -A4 'iac_'; }                 # a seq's download or reuse
bundle_iac() { grep -o '"iac":{[^}]*}' "$SANDCASTLE_DATA_DIR/data/store/bundles/$1/$2"; }
digest() { "$cli" logs "$1" --seq "$2" | sed -n 's/^ *bundle: //p'; }
kept() { find "$SANDCASTLE_DATA_DIR/data/iac" -type f | while read -r f; do echo "$f $(sha256sum <"$f" | cut -d' ' -f1)"; done; }
# after the config's walk only: its staging cfg, so that the stand's three
# live stagings (limits.stagings) leave room for this walk's
"$cli" destroy cfg && "$cli" wait cfg      # destroyed
# 1. the stand's config: shipped tofu, no download, deployed and destroyed
"$cli" create base && "$cli" wait base     # ready (after the first approval, as in the walk of each case)
iac base                                   # nothing: no iac_ event
"$cli" destroy base && "$cli" wait base    # destroyed
iac base 2                                 # nothing: the destroy downloaded nothing either
# 2. an earlier release, approved with no restart of serve
"$cli" create before && "$cli" wait before   # ready under 1.13.11, before the switch
approve tofu-older
# 6. the staging created under 1.13.11 is destroyed with it, within the TTL
# (2m on the stand, so right after the switch), the config naming 1.12.13
"$cli" destroy before && "$cli" wait before && iac before 2   # destroyed; nothing: the shipped tofu
bundle_iac before-1 "$(digest before 1)"   # "version":"1.13.11"
digest before 2                            # destroy_bundle: seq 1's digest
"$cli" create one && "$cli" wait one       # ready
iac one                                    # iac_downloaded: binary tofu, version 1.12.13,
                                           #   url https://github.com/opentofu/opentofu/releases/download/v1.12.13/tofu_1.12.13_linux_amd64.zip,
                                           #   checksum: the archive's SHA-256 as tofu_1.12.13_SHA256SUMS publishes it
bundle_iac one-1 "$(digest one 1)"         # "iac":{"binary":"tofu","version":"1.12.13","checksum":"<c>"}
kept                                       # …/iac/tofu/1.12.13/<c> <c>: the name is the bytes' SHA-256
# 3. reuse: an update (or a second staging) downloads nothing
"$cli" create one && "$cli" wait one && iac one 2   # iac_reused: tofu, 1.12.13, checksum <c>
# 4. the kept copy removed: the destroy downloads it again, from the same bundle
rm "$SANDCASTLE_DATA_DIR"/data/iac/tofu/1.12.13/*
"$cli" destroy one && "$cli" wait one      # destroyed
iac one 3; digest one 3                    # iac_downloaded; destroy_bundle: seq 2's digest
kept                                       # …/1.12.13/<c> <c> again
# 5. the kept copy's bytes altered: a new download, no reuse
"$cli" create two && "$cli" wait two       # reuses
f="$(ls "$SANDCASTLE_DATA_DIR"/data/iac/tofu/1.12.13/*)"; chmod u+w "$f"; echo altered >>"$f"
"$cli" destroy two && "$cli" wait two && iac two 2   # destroyed; iac_downloaded, no iac_reused
kept                                       # name and SHA-256 agree again
# 7. the tampered source, a version not kept: fails at iac, nothing kept, nothing planned
"$SANDCASTLE_IAC_SOURCE" tampered
approve tofu-tampered
"$cli" create bad && "$cli" wait bad       # failed (exit 1): step iac: tofu 1.11.14: the archive <github>/tampered-releases/v1.11.14/tofu_1.11.14_linux_amd64.zip
                                           #   has the SHA-256 <received>, and its release publishes <published>; nothing of it is kept or run
ls "$SANDCASTLE_DATA_DIR/data/iac/tofu"    # 1.12.13 alone
"$cli" logs bad | grep -c 'step: apply'   # 0
"$cli" destroy bad && "$cli" wait bad      # destroyed: nothing resolved, no IaC command
"$SANDCASTLE_IAC_SOURCE" official
# 8. a version OpenTofu never released, approved: fails at iac naming the URL
approve tofu-missing
"$cli" create none && "$cli" wait none     # failed: step iac: tofu 0.0.1: downloading https://github.com/opentofu/opentofu/releases/download/v0.0.1/tofu_0.0.1_SHA256SUMS failed: … 404 Not Found
"$cli" destroy none && "$cli" wait none    # destroyed
# 9. a source that does not answer: fails at iac after 120 s
"$SANDCASTLE_IAC_SOURCE" silent
approve tofu-tampered                      # a version not kept, as in 7
"$cli" create mute && "$cli" wait mute     # failed after about 120 s: step iac: tofu 1.11.14: <github>/silent-releases/v1.11.14/tofu_1.11.14_SHA256SUMS did not answer within 120s
"$cli" destroy mute && "$cli" wait mute
"$SANDCASTLE_IAC_SOURCE" official
# 10, 11. kubectl and latest: problems of the pending config, never approved
for c in kubectl latest; do
  "$SANDCASTLE_CONFIG_CHANGE" "$c" && "$SANDCASTLE_RECONCILE"
  "$acli" config                           # pending: problems: ["iac.binary: \"kubectl\" …"] / ["iac.version: \"latest\" …"]
  "$acli" approve-config "$(pending)"      # config_problems: … (exit 1)
  "$SANDCASTLE_BIN" validate --config "$SANDCASTLE_DATA_DIR/control/demo/control/$c/sandcastle.yaml"
  # the same problem first, after the file's name, then the checkouts not given (exit 1;
  # with --checkout as in "`validate` on the stand", that problem alone)
done
approve                                    # back to the stand's
```

### Terraform on the stand

A config naming `binary: terraform` makes each execution download that
release from `terraform_releases` (`<version>/terraform_<version>_<os>_<arch>.zip`,
verified against `<version>/terraform_<version>_SHA256SUMS`) and keep it as
`$SANDCASTLE_DATA_DIR/data/iac/terraform/<version>/<sha256>`; the shipped
`tofu` never stands in for it. Each Terraform execution gets its own
provider cache under its work directory; OpenTofu's share `<data>/plugins`
([bundles](../docs/bundles.md#the-iac-binary)). What a component is made of
follows the binary: under Terraform the `.tf…` files give the module calls
and `.tofu…` files are left out of the digest and the bundle
([trust](../docs/trust.md#the-files-each-binary-reads)). `main`'s stack and
web's module have no `.tofu` file, so their approval under OpenTofu holds
under Terraform; `tf-module`'s does not.

The stand's configs `terraform` (1.17.3, current), `terraform-missing`
(0.0.1, never released) and `terraform-tampered` (1.17.2, named by no other
config, so never kept before the tampered source serves it) are approved
like the OpenTofu ones. Run the walk on a fresh stand, or after the
OpenTofu walk above, with its helpers, and with no other live staging
(limits.stagings is 3). Steps 1 to 5 run within the 2-minute TTL: `tfa`'s
update (step 3) is younger than the TTL when step 4 destroys it, and `tfb`
is created right before the switch to OpenTofu, so that its expiry comes
after step 4.

```sh
cli="$SANDCASTLE_CLI" acli="$SANDCASTLE_APPROVER_CLI"
pending() { "$acli" config | sed -n "/^pending:/,\$ s/^  id: '\{0,1\}\([0-9a-f]*\).*/\1/p"; }
approve() { "$SANDCASTLE_CONFIG_CHANGE" "$@" && "$SANDCASTLE_RECONCILE" && "$acli" approve-config "$(pending)"; }
iac() { "$cli" logs "$1" ${2:+--seq "$2"} | grep -A4 'iac_'; }
bundle_iac() { grep -o '"iac":{[^}]*}' "$SANDCASTLE_DATA_DIR/data/store/bundles/$1/$2"; }
digest() { "$cli" logs "$1" --seq "$2" | sed -n 's/^ *bundle: //p'; }
kept() { find "$SANDCASTLE_DATA_DIR/data/iac" -type f | while read -r f; do echo "$f $(sha256sum <"$f" | cut -d' ' -f1)"; done; }
files() { grep -o '"path":"[^"]*","exec"' "$SANDCASTLE_DATA_DIR/data/store/bundles/$1/$2" | cut -d'"' -f4; }
id() { "$cli" status "$1" | sed -n 's/^  id: //p'; }
url() { "$cli" status "$1" | sed -n "s/^  $2: //p"; }
left() { docker ps -a --format '{{.Names}}' | grep -c "_$1_"; }          # a staging's containers
# 0. the demo stack trusted under OpenTofu only, under the stand's config
#    (skip on a stand where the walk of each case or the OpenTofu walk ran)
"$cli" create tf0 && "$cli" wait tf0       # awaiting_approval (exit 1)
"$acli" approve "$(id tf0)" && "$cli" wait tf0   # ready
"$cli" destroy tf0 && "$cli" wait tf0      # destroyed
# 1. Terraform 1.17.3 approved: tfa waits for no approval, downloads it at iac, deploys
approve terraform
"$cli" create tfa && "$cli" wait tfa       # ready, approval: null
iac tfa                                    # iac_downloaded: binary terraform, version 1.17.3,
                                           #   url https://releases.hashicorp.com/terraform/1.17.3/terraform_1.17.3_linux_amd64.zip,
                                           #   checksum: the archive's SHA-256 as terraform_1.17.3_SHA256SUMS publishes it
for u in hello web notice web_module; do curl -sS "$(url tfa "$u")"; done   # each answers
bundle_iac tfa-1 "$(digest tfa 1)"         # "iac":{"binary":"terraform","version":"1.17.3","checksum":"<t>"}
kept                                       # …/iac/terraform/1.17.3/<t> <t>
# 3. tfa updated with web=feature: ready, reusing the kept executable
"$cli" create tfa web=feature && "$cli" wait tfa   # seq 2: ready
iac tfa 2                                  # iac_reused: terraform, 1.17.3, checksum <t>
curl -sS "$(url tfa web)"                  # web from feature
# 2. tfb, created right before the switch: reuses, downloads nothing
"$cli" create tfb && "$cli" wait tfb       # ready
iac tfb                                    # iac_reused: terraform, 1.17.3, checksum <t>; no iac_downloaded
b="$(bundle_iac tfb-1 "$(digest tfb 1)")"; echo "$b"   # tfb's checksum, taken while it lives
# 4. the config switched to OpenTofu, the kept copy removed: tfa's destroy downloads Terraform again
approve                                    # the stand's config (the shipped tofu)
rm -r "$SANDCASTLE_DATA_DIR/data/iac/terraform/1.17.3"
"$cli" destroy tfa && "$cli" wait tfa      # destroyed
iac tfa 3                                  # iac_downloaded: terraform, 1.17.3, the archive's URL as in 1
digest tfa 3                               # destroy_bundle: seq 2's digest
kept                                       # …/iac/terraform/1.17.3/<the checksum of tfa's bundle> again
left tfa                                   # 0
# 5. removed again: tfb's expiry downloads it too
rm -r "$SANDCASTLE_DATA_DIR/data/iac/terraform/1.17.3"
sleep 150; "$cli" wait tfb --seq 2         # destroyed, by the expiry
iac tfb 2                                  # iac_downloaded: terraform, 1.17.3
kept; echo "$b"                            # the kept copy's name is the checksum in $b
left tfb                                   # 0
# 6. Terraform 1.17.2 from the tampered source, not kept: fails at iac, nothing kept, nothing run
"$SANDCASTLE_IAC_SOURCE" tampered
approve terraform-tampered
"$cli" create tfbad && "$cli" wait tfbad   # failed (exit 1): step iac: terraform 1.17.2: the archive <github>/tampered-releases/1.17.2/terraform_1.17.2_linux_amd64.zip
                                           #   has the SHA-256 <received>, and its release publishes <published>; nothing of it is kept or run
ls "$SANDCASTLE_DATA_DIR/data/iac/terraform"   # 1.17.3 alone
"$cli" logs tfbad | grep -c 'step: apply'  # 0
"$cli" destroy tfbad && "$cli" wait tfbad  # destroyed: nothing resolved, no IaC command
"$SANDCASTLE_IAC_SOURCE" official
# 7. a release HashiCorp never made: fails at iac naming its SHA256SUMS and the 404
approve terraform-missing
"$cli" create tfnone && "$cli" wait tfnone # failed: step iac: terraform 0.0.1: downloading https://releases.hashicorp.com/terraform/0.0.1/terraform_0.0.1_SHA256SUMS failed: … 404 Not Found
"$cli" logs tfnone | grep -c 'step: apply' # 0
"$cli" destroy tfnone && "$cli" wait tfnone
# 8. a source that does not answer: fails at iac after 120 s
"$SANDCASTLE_IAC_SOURCE" silent
approve terraform-tampered                 # 1.17.2, not kept, as in 6
"$cli" create tfmute && "$cli" wait tfmute # failed after about 120 s: step iac: terraform 1.17.2: <github>/silent-releases/1.17.2/terraform_1.17.2_SHA256SUMS did not answer within 120s
"$cli" logs tfmute | grep -c 'step: apply' # 0
"$cli" destroy tfmute && "$cli" wait tfmute
"$SANDCASTLE_IAC_SOURCE" official
# 13. two Terraform stagings created at once: both ready, each with its own provider cache
approve terraform
"$cli" create tfp & "$cli" create tfq & wait
"$cli" wait tfp; "$cli" wait tfq           # ready, both
"$cli" destroy tfp & "$cli" destroy tfq & wait
"$cli" wait tfp; "$cli" wait tfq           # destroyed, both
# 9. under OpenTofu, the fixture tf-module: its approval does not name modules/tf-only
approve                                    # the stand's config
"$SANDCASTLE_STACK_CHANGE" tf-module
"$cli" create tfx && "$cli" wait tfx       # awaiting_approval (exit 1): the stack alone
"$cli" status tfx                          # directories: modules/notice, stack
t="$(id tfx)"; "$acli" approve "$t" && "$cli" wait tfx   # ready
files tfx-1 "$(digest tfx 1)"              # modules/notice/main.tf / sandcastle-modules/web/deploy/main.tf /
                                           #   stack/.terraform.lock.hcl / stack/calls.tf / stack/calls.tofu / stack/main.tf
"$cli" destroy tfx && "$cli" wait tfx      # destroyed
# 10. Terraform approved: a new staging on the same ref waits on another id
approve terraform
"$cli" create tfy && "$cli" wait tfy       # awaiting_approval (exit 1): the stack alone
"$cli" status tfy                          # an id other than $t; directories: modules/notice, modules/tf-only, stack
# 11. approved: it deploys under Terraform; its bundle holds what Terraform reads
"$acli" approve "$(id tfy)" && "$cli" wait tfy   # ready
files tfy-1 "$(digest tfy 1)"              # modules/notice/main.tf / modules/tf-only/main.tf /
                                           #   sandcastle-modules/web/deploy/main.tf / stack/.terraform.lock.hcl /
                                           #   stack/calls.tf / stack/main.tf: no .tofu file
"$cli" destroy tfy && "$cli" wait tfy      # destroyed
"$SANDCASTLE_STACK_CHANGE" main
approve                                    # back to the stand's
# 12. offline: validate follows the binary of the config it checks
co="$(mktemp -d)"; mkdir -p "$co/infra" "$co/web"
curl -sSfL "$SANDCASTLE_GITHUB_URL/repos/demo/infra/tarball/tf-module" | tar xz --strip-components=1 -C "$co/infra"
curl -sSfL "$SANDCASTLE_GITHUB_URL/repos/demo/web/tarball/main" | tar xz --strip-components=1 -C "$co/web"
rm -r "$co/infra/modules/tf-only"          # the module only calls.tf calls
for c in terraform main; do
  "$SANDCASTLE_BIN" validate --config "$SANDCASTLE_DATA_DIR/control/demo/control/$c/sandcastle.yaml" \
    --checkout "demo/infra=$co/infra" --checkout "demo/web=$co/web"; echo "exit $?"
done
# terraform: on standard error
#   - stack/calls.tf: module "tf_only" has the source "../modules/tf-only", which names no directory of the repository
#   1 problem in <data dir>/control/demo/control/terraform/sandcastle.yaml and its checkouts
#   exit 1
# main (OpenTofu): no problems, exit 0
```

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

## REST on the stand

A call of each route of [REST](../docs/rest.md).

On the stand (`eval "$(EPIC_ID=… env SANDCASTLE_TTL=2m SANDCASTLE_EXPIRY_INTERVAL=30s SANDCASTLE_STAGINGS=3 ./scripts/stack-up.sh)"`; a fresh token:
`SANDCASTLE_TOKEN="$("$SANDCASTLE_EXCHANGE" "$SANDCASTLE_GITHUB_TOKEN")"`).
The answers shown are those of a fresh stand, where `demo` was never
created: the fixed keys replay their first answer, and the seqs go on.

```sh
auth="Authorization: Bearer $SANDCASTLE_TOKEN"
# create: {"name":"demo","seq":1,"request_id":"create-demo-1"}
curl -sS -X POST "$SANDCASTLE_REST_URL/stagings" -H "$auth" \
  -H 'Idempotency-Key: create-demo-1' -d '{"name": "demo"}'
# wait for seq 1: on a fresh stand the stack and web's module are untrusted, so at once
# {"status":"awaiting_approval",…,"approval":{"id":"<16 hex>","components":
#  [{"repo":"demo/infra","path":"stack","directories":[
#    {"path":"modules/notice","diff_url":"http://127.0.0.1:<port>/demo/infra/tree/<sha>/modules/notice"},
#    {"path":"stack","diff_url":"http://127.0.0.1:<port>/demo/infra/tree/<sha>/stack"}]},
#   {"repo":"demo/web","path":"deploy","directories":[
#    {"path":"deploy","diff_url":"http://127.0.0.1:<port>/demo/web/tree/<sha>/deploy"}]}]},…}
curl -sS "$SANDCASTLE_REST_URL/stagings/demo/wait?seq=1&timeout_seconds=600" -H "$auth"
id=…   # the approval's id
curl -sS "<a diff_url>"                            # that directory's files at that commit
# demo-agent is no approver: {"code":"not_approver",…} (403); nothing changes
curl -sS -X POST "$SANDCASTLE_REST_URL/approvals/$id" -H "$auth"
# the approver: {"id":…,"components":[…both…],"restarted":[{"name":"demo","seq":1}]}
curl -sS -X POST "$SANDCASTLE_REST_URL/approvals/$id" \
  -H "Authorization: Bearer $SANDCASTLE_APPROVER_TOKEN"
# the same seq goes on, within the stand's 2-minute TTL: the result block
# once ready (status "ready", its urls, notice and web_module among them)
curl -sS "$SANDCASTLE_REST_URL/stagings/demo/wait?seq=1&timeout_seconds=600" -H "$auth"
# the id again, now that it ran: {"code":"unknown_approval",…} (404)
curl -sS -X POST "$SANDCASTLE_REST_URL/approvals/$id" \
  -H "Authorization: Bearer $SANDCASTLE_APPROVER_TOKEN"
# get: the result block of the latest seq
curl -sS "$SANDCASTLE_REST_URL/stagings/demo" -H "$auth"
# logs of seq 1: {"name":"demo","seq":1,"events":[…]}
curl -sS "$SANDCASTLE_REST_URL/stagings/demo/logs?seq=1" -H "$auth"
# list: {"stagings":[{"name":"demo","seq":1,"status":"ready",…}]}
curl -sS "$SANDCASTLE_REST_URL/stagings" -H "$auth"
# destroy: {"name":"demo","seq":2,"status":"converging","request_id":"destroy-demo-1"}
curl -sS -X DELETE "$SANDCASTLE_REST_URL/stagings/demo" -H "$auth" \
  -H 'Idempotency-Key: destroy-demo-1'
```

## The CLI on the stand

Each command of [the CLI](../docs/cli.md).

On the stand (`eval "$(EPIC_ID=… env SANDCASTLE_TTL=2m SANDCASTLE_EXPIRY_INTERVAL=30s SANDCASTLE_STAGINGS=3 ./scripts/stack-up.sh)"`), each command
through the printed `SANDCASTLE_CLI`. The printed `SANDCASTLE_TOKEN`
overrides a stored token wherever it is exported, so the walk unsets it.
The answers shown are those of a fresh stand, whose stack no approval
has trusted yet: the first create waits for the approver, on one id that
lists two components (the stack, then web's module). Each approval below
follows its wait at once: a waiting staging expires by the stand's 2-minute
TTL.

```sh
unset SANDCASTLE_TOKEN
cli="$SANDCASTLE_CLI"; tokens="$SANDCASTLE_CLI_TOKENS"
# login by token exchange: the GitHub token on standard input
printf %s "$SANDCASTLE_GITHUB_TOKEN" | "$cli" login --github-token
#   logged in to http://127.0.0.1:<port>
ls -l "$tokens"                                    # one file, -rw-------, its "url" the stand's
grep -c "$SANDCASTLE_GITHUB_TOKEN" "$tokens"/*     # 0: no GitHub token stored
printf %s "$SANDCASTLE_GITHUB_TOKEN_DENIED" | "$cli" login --github-token
#   invalid_request: the subject_token names no account allowed on this instance  (exit 1)
"$cli" create demo --request-id cli-demo-1
#   name: demo / seq: 1 / request_id: cli-demo-1
"$cli" wait demo                                   # at once: status: awaiting_approval, its approval:
#   two components, demo/infra (path stack) then demo/web (path deploy)  (exit 1)
id="$("$cli" status demo | sed -n 's/^  id: //p')"  # the approval's id
"$cli" list                                        # demo, awaiting_approval, the same approval (both components)
"$cli" approve "$id"                               # not_approver: …  (exit 1): demo-agent is no approver
"$SANDCASTLE_APPROVER_LOGIN"                       # logged in to http://127.0.0.1:<port> (its own token directory)
"$SANDCASTLE_APPROVER_CLI" approve "$id"           # id, both components, restarted: [{name: demo, seq: 1}]
"$cli" wait demo                                   # the same seq: status: ready, its urls; exit 0
"$SANDCASTLE_APPROVER_CLI" approve "$id"           # unknown_approval: …  (exit 1): it ran
"$cli" create other && "$cli" wait other           # the same stack and module, trusted now: ready; exit 0
"$cli" destroy other
# the stack changed (web's module not): the next update or create waits on a new id,
# listing the stack alone; the old one is refused
"$SANDCASTLE_STACK_CHANGE"                         # demo/infra's default branch is stack-comment
"$cli" create demo web=feature && "$cli" wait demo # seq 2, awaiting_approval, another id (exit 1)
"$SANDCASTLE_APPROVER_CLI" approve "$id"           # unknown_approval: …  (exit 1)
new="$("$cli" status demo | sed -n 's/^  id: //p')"
"$SANDCASTLE_APPROVER_CLI" approve "$new" && "$cli" wait demo   # restarted seq 2; ready
"$SANDCASTLE_STACK_CHANGE" main                    # back to main's stack (trusted already)
"$cli" status demo                                 # the same block REST's GET answers
"$cli" logs demo                                   # name, seq: 2, events with their links
"$cli" list                                        # stagings: [{name: demo, seq: 2, status: ready, …}]
"$cli" destroy demo --request-id cli-destroy-1
#   name: demo / seq: 3 / status: converging / request_id: cli-destroy-1
"$cli" wait demo                                   # status: destroyed; exit 0
"$cli" logs demo --seq 1                           # seq 1's events (its wait, trusted, its run), not seq 3's
# the same command again answers the first handle; another command with its id is refused
"$cli" create demo --request-id cli-demo-1         # name: demo / seq: 1 / request_id: cli-demo-1
"$cli" destroy demo --request-id cli-demo-1        # request_id_reused: …  (exit 1)
# a receipt records cli; one of curl (SANDCASTLE_TOKEN from the exchange script) api
grep -o '"surface":"[a-z]*"' "$SANDCASTLE_DATA_DIR/data/store/receipts/cli-demo-1"   # "surface":"cli"
# the endings of wait other than ready and destroyed exit 1, printing the block
# (a fresh slow build, about 30 s: seq 4 is still building when seq 5 comes)
slow="hello=slow-build-$(date +%H%M%S)"
"$cli" create demo "$slow" && "$cli" wait demo --timeout 5s     # seq 4, status: converging (exit 1)
"$cli" create demo "$slow" web=feature
"$cli" wait demo --seq 4                                        # status: superseded, superseded_by: 5 (exit 1)
"$cli" create broken hello=broken-build && "$cli" wait broken  # status: failed, its error (exit 1)
# refusals: <code>: <message> on standard error, exit 1
"$cli" create Bad                                  # invalid_name: …
"$cli" create demo nope=main                       # unknown_service: …
"$cli" status nosuch                               # not_found: …
SANDCASTLE_TOKEN="$SANDCASTLE_GITHUB_TOKEN_DENIED" "$cli" list  # unauthorized: …
# past limits.stagings live stagings (3 on the stand): staging_limit: …
# the instance: the flag, else SANDCASTLE_URL; none, unreachable, or http off loopback
env -u SANDCASTLE_URL "$SANDCASTLE_BIN" list       # no instance: give --url … (exit 1)
SANDCASTLE_TOKEN=x "$cli" list --url http://127.0.0.1:1   # cannot reach the instance at … (exit 1)
"$cli" list --url http://example.com               # refusing the instance URL …; nothing sent (exit 1)
SANDCASTLE_TOKEN_DIR="$(mktemp -d)" "$cli" list    # no token for …: run `sandcastle login …` (exit 1)
```

The browser `login`, by curl (a browser does the same by following the
printed URL): the CLI waits in the background while the person goes
through Sandcastle's consent page, which names "Sandcastle CLI", and the
fake GitHub's account page.

```sh
out="$(mktemp)"; jar="$(mktemp)"
"$cli" login >"$out" & login=$!
until url="$(grep '/authorize?' "$out")"; do sleep 1; done
id="$(curl -sS -c "$jar" "$url" | sed -n 's/.*name="id" value="\([^"]*\)".*/\1/p')"
github="$(curl -sS -b "$jar" -o /dev/null -w '%{redirect_url}' \
  -d "id=$id&decision=approve" "$SANDCASTLE_URL/authorize")"
# (with decision=decline, $github is the CLI's callback with access_denied:
#  `curl -sS "$github"`, and `login` ends with it; the lines below are skipped)
back="$(curl -sS -o /dev/null -w '%{redirect_url}' \
  -d "${github#*\?}&login=demo-agent" "${github%%\?*}")"        # login=demo-outsider, or cancel=1: access_denied
to_cli="$(curl -sS -b "$jar" -o /dev/null -w '%{redirect_url}' "$back")"
curl -sS "$to_cli"                                 # the CLI's page: the login goes on in the terminal
wait "$login"; cat "$out"                          # … logged in to http://127.0.0.1:<port>; exit 0
"$cli" list                                        # works with the stored token
```

A GitHub failure: run `"$SANDCASTLE_GITHUB_STOP"` before the `curl` of
`$back` (and `"$SANDCASTLE_GITHUB_START"` after): `login` ends with
`temporarily_unavailable: GitHub did not tell the account`, exit 1, and a
fresh `SANDCASTLE_TOKEN_DIR` stays empty. The built-in client's redirect
rule, by hand (any S256 challenge of 43 characters):

```sh
authorize() { curl -sS -o /dev/null -w '%{http_code}\n' "$SANDCASTLE_URL/authorize?response_type=code&client_id=sandcastle-cli&state=s&code_challenge=E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM&code_challenge_method=S256&redirect_uri=$1"; }
authorize 'http%3A%2F%2F127.0.0.1%3A5555%2Fcallback'          # 200: the consent page, any port
authorize 'http%3A%2F%2F127.0.0.1%3A5555%2Fother'             # 400: Sandcastle's error page
authorize 'http%3A%2F%2F127.0.0.1%3A5555%2Fcallback%3Fx%3D1'  # 400
authorize 'http%3A%2F%2Fexample.com%3A5555%2Fcallback'        # 400
```

Renewal: make the stored access token look expired, and compare the
refresh token by its hash, without printing it:

```sh
rt() { sed -n 's/.*"refresh_token":"\([^"]*\)".*/\1/p' "$tokens"/*.json | sha256sum; }
before="$(rt)"
sed -i 's/"expires_at":[0-9]*/"expires_at":0/' "$tokens"/*.json
"$cli" list && [ "$(rt)" != "$before" ]             # renewed and rotated (again for a second time)
sed -i 's/"expires_at":[0-9]*/"expires_at":0/; s/,"refresh_token":"[^"]*"//' "$tokens"/*.json
"$cli" list                                        # the stored token … has expired: run `sandcastle login …` again (exit 1)
```

## A foreign lock on the stand

An apply or a destroy holds the staging's state lock, a record the local
adapter keeps beside the state file, and a lock that no dead execution of the
staging left ends the seq `needs_attention` ([PRD §10](../docs/PRD.md);
`unlock`: [REST](../docs/rest.md#calls), [the CLI](../docs/cli.md)). On the
stand the state directory is `$SANDCASTLE_DATA_DIR/data/state`. For the
staging `<name>` it holds `<name>.tfstate`, the state; `<name>.lock`, the
record, one JSON object `{"id": "<16 hex>", "holder": "<holder>"}` that exists
only while someone holds the lock (Sandcastle's executions write a random id
and their execution id as holder; anyone may put any text); and `<name>.guard`,
an empty file whose exclusive `flock` serialises every take, release and read
of the record, and stays after a destroy. Every hand edit of the record goes
under that `flock` (`flock(1)`), as the walk does; a record that is not that
JSON object fails the apply or destroy as an error naming the file.

The walk leaves a foreign lock by hand, so that each update or destroy
meets it. It runs on a stand whose stack content is trusted (a fresh stand's
first create waits for the approver: `ready` approves it), as it comes from
`stack-up` (`limits.ttl` 2m, `limits.stagings` 3), and the answers shown are
those of a fresh stand, where `demo` was never created: the seqs go on. Steps
1 to 7 run within the 2-minute TTL of the creates they follow; step 8 waits
past it on purpose.

```sh
unset SANDCASTLE_TOKEN
cli="$SANDCASTLE_CLI" acli="$SANDCASTLE_APPROVER_CLI"
printf %s "$SANDCASTLE_GITHUB_TOKEN" | "$cli" login --github-token
"$SANDCASTLE_APPROVER_LOGIN"
state="$SANDCASTLE_DATA_DIR/data/state" lock=0123456789abcdef
id() { "$cli" status "$1" | sed -n 's/^  id: //p'; }
ready() { "$cli" wait "$1" || { "$acli" approve "$(id "$1")" && "$cli" wait "$1"; }; }
page() { curl -sS "$("$cli" status "$1" | sed -n "s/^  $2: //p")"; }   # a staging's url, its page
# the foreign lock: written only while there is none, under the guard's flock
foreign() { flock "$state/$1.guard" sh -c 'test -e "$1" || printf "{\"id\": \"%s\", \"holder\": \"%s\"}\n" "$2" "$3" > "$1"' sh "$state/$1.lock" "$lock" me@laptop; }
auth() { printf 'Authorization: Bearer %s' "$("$SANDCASTLE_EXCHANGE" "$SANDCASTLE_GITHUB_TOKEN")"; }
mcp() {   # mcp <tool> <arguments JSON>: the answer of the tool, as demo-agent
  curl -sS "$SANDCASTLE_MCP_URL" -H "$(auth)" -H 'Content-Type: application/json' \
    -H 'Accept: application/json, text/event-stream' -H 'Mcp-Protocol-Version: 2026-07-28' \
    -H 'Mcp-Method: tools/call' -H "Mcp-Name: $1" \
    -d '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"'"$1"'","arguments":'"$2"',"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientInfo":{"name":"walk","version":"0"},"io.modelcontextprotocol/clientCapabilities":{}}}}'
}

# 1. a ready staging, its service answering
"$cli" create demo && ready demo           # seq 1: ready
page demo web                              # web from main (and its sha)

# 2. the foreign lock, by hand
foreign demo
cat "$state/demo.lock"                     # {"id": "0123456789abcdef", "holder": "me@laptop"}
ls "$state"                                # demo.guard demo.lock demo.tfstate (and other stagings')

# 3. an update that changes a service meets it: nothing is applied
"$cli" create demo web=feature             # seq 2
"$cli" wait demo                           # at once: status: needs_attention (exit 1); attention:
#   cause: lock, lock: {id: 0123456789abcdef, holder: me@laptop}
"$cli" status demo                         # the same block, attention included
"$cli" list                                # demo, seq 2, needs_attention, the same attention
curl -sS "$SANDCASTLE_REST_URL/stagings/demo" -H "$(auth)"
#   {"status":"needs_attention",…,"attention":{"cause":"lock","lock":{"id":"0123456789abcdef","holder":"me@laptop"}},…}
curl -sS "$SANDCASTLE_REST_URL/stagings/demo/wait?seq=2&timeout_seconds=600" -H "$(auth)"   # at once, the same
curl -sS "$SANDCASTLE_REST_URL/stagings" -H "$(auth)"     # {"stagings":[{"name":"demo","seq":2,"status":"needs_attention",…,"attention":{…},…}]}
mcp get_staging '{"name": "demo"}'         # the same block
mcp wait_staging '{"name": "demo", "seq": 2}'              # at once, the same
mcp list_stagings '{}'                     # the same entry; MCP has no unlock
page demo web                              # still web from main: nothing was applied

# 4. only an approver clears it
"$cli" create demo                         # approver_required: staging demo seq 2 needs attention, and demo-agent is no approver: an approver must act; its seq stopped on the lock 0123456789abcdef of me@laptop on its IaC state, as recorded then: an approver runs `unlock demo 0123456789abcdef` once that holder is done, or sends an update or a destroy, which reads the lock again (exit 1)
"$cli" destroy demo                        # approver_required: … (exit 1)
mcp create_staging '{"name": "demo"}'      # approver_required: … (a tool error)
curl -sS -X POST "$SANDCASTLE_REST_URL/stagings/demo/unlock/$lock" -H "$(auth)"   # {"code":"not_approver",…} (403)
"$cli" unlock demo "$lock"                 # not_approver: … (exit 1)
"$acli" unlock demo ffffffffffffffff       # wrong_lock: staging demo seq 2 waits on the lock 0123456789abcdef (held by me@laptop), not ffffffffffffffff (exit 1)
"$acli" unlock nosuch "$lock"              # not_found: … (exit 1)
"$cli" status demo                         # unchanged: seq 2, needs_attention

# 5. the approver's unlock: the same seq runs again, and goes on
"$acli" unlock demo "$lock"                # name: demo / seq: 2 / lock: {id: 0123456789abcdef, holder: me@laptop}
"$cli" wait demo                           # status: ready (exit 0)
page demo web                              # web from feature
ls "$state"                                # demo.guard demo.tfstate: the record is deleted
"$cli" logs demo --seq 2                   # …, needs_attention, unlocked (by demo-approver), lock_released, …
"$acli" unlock demo "$lock"                # not_waiting_on_lock: staging demo seq 2 is ready: it waits on no lock (exit 1)
curl -sS -X POST "$SANDCASTLE_REST_URL/stagings/demo/unlock/$lock" \
  -H "Authorization: Bearer $SANDCASTLE_APPROVER_TOKEN"   # {"code":"not_waiting_on_lock",…} (409)

# 6. the lock removed by hand instead: the staging stays as it is until an approver acts
foreign demo
"$cli" create demo && "$cli" wait demo     # seq 3: needs_attention (exit 1)
flock "$state/demo.guard" rm "$state/demo.lock"
"$acli" unlock demo "$lock"                # stale_lock: the lock 0123456789abcdef is no longer on the state of demo: … (exit 1)
"$SANDCASTLE_RECONCILE"; "$SANDCASTLE_RECONCILE"
"$cli" status demo                         # still seq 3, needs_attention: no pass resumes or restarts it
"$cli" create demo                         # approver_required: … its seq stopped on the lock 0123456789abcdef of me@laptop …, as recorded then … (exit 1): the lock is gone, the refusal names it as recorded, and an approver must still act
"$acli" create demo && "$cli" wait demo    # seq 4: ready, the lock read again and none there
"$cli" wait demo --seq 3                   # status: superseded, superseded_by: 4 (exit 1)
page demo web                              # web from main

# 7. a destroy meets a foreign lock too
foreign demo
"$cli" destroy demo && "$cli" wait demo    # seq 5: needs_attention (exit 1), attention as above
page demo web                              # web from main: nothing was destroyed
"$acli" unlock demo "$lock"
"$cli" wait demo                           # status: destroyed (exit 0)
"$cli" create demo && ready demo           # seq 6: ready
foreign demo
"$cli" destroy demo && "$cli" wait demo    # seq 7: needs_attention (exit 1)
flock "$state/demo.guard" rm "$state/demo.lock"
"$acli" destroy demo && "$cli" wait demo   # seq 8: destroyed (exit 0): the approver's destroy reads the lock again
ls "$state"                                # demo.guard stays after a destroy

# 8. a staging that needs attention is not expired, and keeps its slot of limits.stagings
"$cli" create demo && ready demo           # seq 9: ready
foreign demo
"$cli" create demo web=feature && "$cli" wait demo   # seq 10: needs_attention (exit 1)
sleep 180                                  # past the 2-minute TTL and several reconciler passes
"$cli" status demo                         # still seq 10, needs_attention
"$cli" create aa && ready aa
"$cli" create bb && ready bb
"$cli" create cc                           # staging_limit: 3 stagings are live, the staging limit (limits.stagings) is 3: … (exit 1)
"$acli" unlock demo "$lock" && "$cli" wait demo   # ready
for n in demo aa bb; do "$cli" destroy "$n"; done
```

A `tofu` run by hand that holds tofu's own lock on `<name>.tfstate` (an OS
lock, `fcntl`, which tofu takes while it runs) is not Sandcastle's record: an
apply meeting it fails as a tool error, the seq's status is `failed`, not
`needs_attention`, and `unlock` does not touch it.

## Containers outside the state on the stand

Before an apply, a container labelled with the staging and the instance
(`sandcastle=<name>`, `sandcastle-instance=<EPIC_ID>`) that no managed
`docker_container` resource of the staging's state is, matched by its id,
ends the seq `needs_attention` with `attention.cause` `outside_state`,
nothing applied ([PRD §10](../docs/PRD.md), *Resources outside the state*).
Each entry of `attention.resources` has the container's `name`, its full
`id` and `import`, a command for a POSIX shell on the instance's host: with
`<address>` replaced by the stack's resource address of that container it
initialises the apply's directory and imports the container into the
staging's state file with the staging's own IaC binary, environment and
inputs.

The walk takes the notice container out of the state by hand (`state rm`,
as a crash mid-apply would leave it: created, not in the state), imports it
as printed, then starts a labelled container by hand and removes it by hand.
It runs with the helpers of [the foreign lock's walk](#a-foreign-lock-on-the-stand)
(`cli`, `acli`, `state`, `ready`, `page`, `auth`, `mcp`) on a stand as
`stack-up` leaves it (`limits.ttl` 2m, `limits.stagings` 3) with no other
staging live, and needs `jq`. It names seqs 1 to 10 of `demo`, so `demo`
must never have been created on the stand (a fresh `stack-up`): a destroyed
staging's seqs go on from its last. The stand's config names no IaC binary, so the
staging's binary is the shipped `tofu`, the first on `serve`'s `PATH`.

```sh
rest() { curl -sS "$SANDCASTLE_REST_URL$1" -H "$(auth)"; }
import() { rest /stagings/demo | jq -r ".attention.resources[$1].import"; }   # the n-th import command
labelled() { docker ps -a --no-trunc --filter "label=sandcastle=$1" \
  --filter "label=sandcastle-instance=$SANDCASTLE_EPIC_ID" --format '{{.ID}} {{.Names}}'; }
stray() { docker run -d --name "$1" --label "sandcastle=$2" --label "sandcastle-instance=$3" busybox:1.37 sleep 3600; }

# 1. a ready staging; its notice container then taken out of its state by hand
"$cli" create demo && ready demo           # seq 1: ready
page demo web                              # web from main
tofu state rm -state="$state/demo.tfstate" module.notice.docker_container.notice
labelled demo                              # <id> sandcastle_<EPIC_ID>_demo_notice among them: the id as docker inspect gives it

# 2. an update that changes a service meets it: nothing is applied
"$cli" create demo web=feature             # seq 2
"$cli" wait demo                           # at once: status: needs_attention (exit 1); attention:
#   cause: outside_state
#   resources: [{name: sandcastle_<EPIC_ID>_demo_notice, id: <its full id>, import: …}]
#   message: … replaced by the stack's resource address of that container …
"$cli" status demo; "$cli" list            # the same attention
rest /stagings/demo                        # {"status":"needs_attention",…,"attention":{"cause":"outside_state","resources":[…],"message":"…"},…}
rest '/stagings/demo/wait?seq=2&timeout_seconds=600'   # at once, the same
rest /stagings                             # the same attention in demo's entry
mcp get_staging '{"name": "demo"}'         # the same block
mcp wait_staging '{"name": "demo", "seq": 2}'          # at once, the same
mcp list_stagings '{}'                     # the same entry
"$cli" logs demo --seq 2                   # …, needs_attention with the same resources, finished
page demo web                              # still web from main: nothing was applied
import 0                                   # env TF_IN_AUTOMATION=1 TF_PLUGIN_CACHE_DIR=… TF_VAR_…=… <tofu> '-chdir=<data>/work/demo/2/<attempt>/stack/stack' init -input=false && … import -input=false '-state=<data>/state/demo.tfstate' -var name=demo -var 'images={…}' … '<address>' <id>
ls -d "$(import 0 | grep -o "chdir=[^' ]*" | head -1 | cut -d= -f2)"   # the directory it names is there

# 3. expiry passes leave it, and it keeps its slot of limits.stagings
sleep 180                                  # past the 2-minute TTL and several reconciler passes
"$cli" status demo                         # still seq 2, needs_attention
"$cli" create aa && ready aa
"$cli" create bb && ready bb
"$cli" create cc                           # staging_limit: … (exit 1)
for n in aa bb; do "$cli" destroy "$n" && "$cli" wait "$n"; done

# 4. only an approver clears it; it waits on no lock
"$cli" create demo web=feature             # approver_required: staging demo seq 2 needs attention, and demo-agent is no approver: an approver must act; containers labelled with it are outside its IaC state (sandcastle_<EPIC_ID>_demo_notice <id>): … (exit 1)
"$cli" destroy demo                        # approver_required: … (exit 1)
mcp create_staging '{"name": "demo"}'      # approver_required: … (a tool error)
"$acli" unlock demo 0123456789abcdef       # not_waiting_on_lock: staging demo seq 2 is needs_attention: it waits on no lock (exit 1)
"$cli" status demo                         # unchanged: seq 2, needs_attention

# 5. the import as printed, only <address> replaced; the approver's update converges
sh -c "$(import 0 | sed 's/<address>/module.notice.docker_container.notice/')"   # … Import successful!
"$acli" create demo web=feature && "$cli" wait demo   # seq 3: ready (exit 0)
"$cli" wait demo --seq 2                   # status: superseded, superseded_by: 3 (exit 1)
page demo web                              # web from feature
labelled demo                              # each one's id is in the state: none outside
tofu state list -state="$state/demo.tfstate"   # module.notice.docker_container.notice among them

# 6. a container started by hand with the staging's labels, then removed by hand
stray by-hand demo "$SANDCASTLE_EPIC_ID"
"$acli" create demo && "$cli" wait demo    # seq 4: needs_attention (exit 1), naming by-hand and its id
"$acli" create demo && "$cli" wait demo    # seq 5: needs_attention again, naming by-hand
"$cli" wait demo --seq 4                   # status: superseded, superseded_by: 5 (exit 1)
docker rm -f by-hand
"$acli" create demo && "$cli" wait demo    # seq 6: ready (exit 0)

# 7. another staging's and another instance's labelled containers cause nothing
stray of-zz zz "$SANDCASTLE_EPIC_ID"
stray of-another demo another-instance
"$cli" create demo web=feature && "$cli" wait demo   # seq 7: ready, as before
"$cli" create ee && ready ee               # a create, as before
docker rm -f of-zz of-another

# 8. an approver's destroy with a container outside the state
stray by-hand demo "$SANDCASTLE_EPIC_ID"
"$acli" create demo && "$cli" wait demo    # seq 8: needs_attention (exit 1), naming by-hand
"$acli" destroy demo && "$cli" wait demo   # seq 9: failed (exit 1): demo is not destroyed; remaining containers labelled sandcastle=demo: by-hand
labelled demo                              # by-hand alone: what the state held is destroyed
docker rm -f by-hand
"$cli" destroy demo && "$cli" wait demo    # seq 10: destroyed (exit 0)
"$cli" destroy ee
```

With the imported container in the state, the update of step 5 may replace
it (the Docker provider imports no `upload`): it converges either way, and
no labelled container of the staging is left outside the state.

## The link password on the stand

[The link password](../docs/auth.md#the-link-password) is set and unset by
writing or removing the owner-only file and restarting `serve` through
`stack-up`:

```sh
(umask 077 && printf %s 'a-test-password' >"$SANDCASTLE_DATA_DIR/data/link-password")
kill "$(cut -d' ' -f1 "$SANDCASTLE_DATA_DIR/serve.id")"   # serve alone
EPIC_ID=$SANDCASTLE_EPIC_ID ./scripts/stack-up.sh          # starts serve again
curl -sS -u "any:$(cat "$SANDCASTLE_DATA_DIR/data/link-password")" "<a link>"  # its output
rm "$SANDCASTLE_DATA_DIR/data/link-password"                # then the same restart
```

## Commands by comment

[Commands by comment](../docs/github.md) on the stand's fake GitHub: the
demo repository `demo/hello` has two issues, `demo/hello#1` and
`demo/hello#2`, whose pages `stack-up` prints (`SANDCASTLE_ISSUE_PAGE`,
`SANDCASTLE_OTHER_ISSUE_PAGE`, `$SANDCASTLE_GITHUB_URL/demo/hello/issues/<n>`),
and the pull requests `#3` to `#6` ([above](#pull-requests-of-demohello)),
whose pages are `$SANDCASTLE_GITHUB_URL/demo/hello/pull/<n>` (`#3`'s
printed as `SANDCASTLE_PR_PAGE`).
A page shows the issue's comments (author, id, body), a form to post one as
a chosen account, and the switch of Sandcastle's comment writes.

The accounts, and what a command of each gets:

| Account | `allow` | Permission on `demo/hello` | A `sandcastle list` gets |
|---|---|---|---|
| `demo-agent` | yes | `write` | a reply |
| `demo-approver` | yes | `admin` | a reply |
| `demo-reader` | yes | `read` | nothing (no write access) |
| `demo-outsider` | no | `write` | nothing (not in `allow`) |
| `demo-bot[bot]` (type Bot) | no | `none` | nothing (a bot) |
| `sandcastle-stand[bot]` (type Bot) | no | `none` | nothing: Sandcastle's own bot, the author of its replies |

Posting a comment: the page's form (pick the account, write the body,
*Comment*), or `SANDCASTLE_COMMENT`, the script `stack-up` prints, with an
account (`demo-agent`, `demo-outsider`, `demo-approver`, `demo-reader` or
`sandcastle-stand[bot]`), the issue's or PR's number and the body; it prints the
comment's JSON, its `id` among it. `SANDCASTLE_POST_COMMENT` is its first
example written out. The demo bot posts from the page's form, or with its
token over GitHub's API:

```sh
"$SANDCASTLE_COMMENT" demo-agent 1 'sandcastle list'
bot=ghs_fake_demo_bot_0123456789abcdefgh   # demo-bot[bot]'s token (BOTS of `sandcastle_local::fake_github`)
curl -sS -H "Authorization: Bearer $bot" -H 'Content-Type: application/json' \
  -d '{"body":"sandcastle list"}' "$SANDCASTLE_GITHUB_URL/repos/demo/hello/issues/1/comments"
```

Editing a comment (its author's only): the script with `edit` and the
comment's id, or GitHub's `PATCH /repos/demo/hello/issues/comments/<id>` with
the author's token:

```sh
"$SANDCASTLE_COMMENT" demo-agent edit <comment-id> 'sandcastle list'
curl -sS -X PATCH -H "Authorization: Bearer $SANDCASTLE_GITHUB_TOKEN" -H 'Content-Type: application/json' \
  -d '{"body":"sandcastle list"}' "$SANDCASTLE_GITHUB_URL/repos/demo/hello/issues/comments/<comment-id>"
```

Every comment created or edited, the bot's included, is delivered to `serve`
(`SANDCASTLE_WEBHOOK_URL`) as an `issue_comment` event, signed. The fake
GitHub's log (`$SANDCASTLE_DATA_DIR/logs/github.log`) says each delivery's
status, in a line `delivery <guid>: issue_comment created of comment <id>:
202 Accepted`: 202 for a command, 204 for a comment ignored (or delivered
again), 401 for a bad signature, 502 when the permission could not be read.
The delivery is sent after the comment is stored: the comment's JSON comes
back first, and its delivery's line a moment later.

The switch of Sandcastle's comment writes: the page's button (*Refuse* or
*Allow*, under "Sandcastle's comment writes: allowed" or "refused"), or by curl. While refused, the fake GitHub answers the bot's comment
writes 503 and stores nothing; everyone else still posts, and permissions
are still read:

```sh
curl -sS -d refused=true "$SANDCASTLE_GITHUB_URL/_stand/comment-writes"   # {"refused":true}
curl -sS -d refused=false "$SANDCASTLE_GITHUB_URL/_stand/comment-writes"  # {"refused":false}
curl -sS "$SANDCASTLE_GITHUB_URL/_stand/comment-writes"                   # the state
```

The fake GitHub keeps each comment's last delivery, the exact bytes it
sent: `GET $SANDCASTLE_GITHUB_URL/_stand/deliveries/<comment id>` (404 when
none was sent), which block 21 below signs and sends again.

### Each criterion on the stand

The walk of commands by comment, `create` and `destroy` included, numbered
by the criteria of milestone 32. It runs on a **freshly started** stand,
started as `t3.json` starts it (`limits.ttl` 2m, `limits.expiry_interval`
30s, `limits.stagings` 3), its config unchanged. Blocks 1–4 come first: they
use the fresh stand's one approval wait (the stack and web's module); trust
records are never removed, so no later create waits. No block uses
`web=module-change` or `$SANDCASTLE_STACK_CHANGE`, which stay for the walks of
the stack's trust above.

A reply of a `create` or `destroy` is posted at admission, showing its seq
`converging` (or the refusal), and then edited in place, the same comment,
by `serve`'s pass (every `limits.expiry_interval`, 30s) as its seq moves on:
it may skip a state that passed between two passes, and it ends at its seq's
result as `get` shows it. Each block starts with its own create or update of
the staging it uses, so that it fits the 2-minute TTL (but block 19, which
waits for the expiry), and moves on by the states it observes, never by a
fixed delay; `until_shows` gives up after 150s and says what it saw. Blocks
1–4 run one after another without a pause: `hello-1`'s TTL runs from its
create, through its wait for approval. `bound <issue>` is the setup of the
blocks that need `hello-1` live and bound to that issue: a create by comment
from it, an update while it is live, a new create once it expired.

```sh
eval "$(EPIC_ID=… env SANDCASTLE_TTL=2m SANDCASTLE_EXPIRY_INTERVAL=30s SANDCASTLE_STAGINGS=3 ./scripts/stack-up.sh)"
unset SANDCASTLE_TOKEN
cli="$SANDCASTLE_CLI" acli="$SANDCASTLE_APPROVER_CLI"
printf %s "$SANDCASTLE_GITHUB_TOKEN" | "$cli" login --github-token
"$SANDCASTLE_APPROVER_LOGIN"
log="$SANDCASTLE_DATA_DIR/logs/serve.log" glog="$SANDCASTLE_DATA_DIR/logs/github.log"
writes() { curl -sS -d "refused=$1" "$SANDCASTLE_GITHUB_URL/_stand/comment-writes"; }   # writes true|false: Sandcastle's comment writes refused, or allowed
post() { "$SANDCASTLE_COMMENT" demo-agent "$1" "$2" | jq -r .id; }   # post <issue> <body>: demo-agent's comment on demo/hello#<issue>, its id
comments() { curl -sS "$SANDCASTLE_GITHUB_URL/repos/demo/hello/issues/$1/comments?per_page=100" -H "Authorization: Bearer $SANDCASTLE_GITHUB_TOKEN"; }
replies() { comments "$1" | jq -c --arg m "<!-- sandcastle-reply: $2 -->" '[.[] | select(.user.login == "sandcastle-stand[bot]" and (.body | endswith($m)))]'; }   # replies <issue> <comment id>: the bot's replies to it
rid() { replies "$1" "$2" | jq -r 'if length == 1 then .[0].id else error("\(length) replies") end'; }   # the id of its one reply
body() { replies "$1" "$2" | jq -r '.[0].body'; }   # the reply: the command quoted, then the YAML block or the refusal, then the marker
field() { body "$1" "$2" | sed -n "s/^$3: //p" | head -1; }   # field <issue> <comment id> <key>: a top-level field of the reply's block
until_replied() { until [ "$(replies "$1" "$2" | jq length)" = 1 ]; do sleep 1; done; }
until_shows() { local n=0; until [ "$(field "$1" "$2" status)" = "$3" ]; do [ $((n += 2)) -le 150 ] || { echo "the reply to $2 shows $(field "$1" "$2" status), not $3" >&2; return 1; }; sleep 2; done; }
bound() { local i; i=$(post "$1" 'sandcastle create hello-1'); until_shows "$1" "$i" ready; }   # bound <issue>: hello-1 live, bound to demo/hello#<issue>
id() { "$cli" status "$1" | sed -n 's/^  id: //p'; }   # the approval id a staging waits on
auth() { printf 'Authorization: Bearer %s' "$("$SANDCASTLE_EXCHANGE" "$SANDCASTLE_GITHUB_TOKEN")"; }
rest() { curl -sS "$SANDCASTLE_REST_URL$1" -H "$(auth)"; }
mcp() {   # mcp <tool> <arguments JSON>: the answer of the tool, as demo-agent
  curl -sS "$SANDCASTLE_MCP_URL" -H "$(auth)" -H 'Content-Type: application/json' \
    -H 'Accept: application/json, text/event-stream' -H 'Mcp-Protocol-Version: 2026-07-28' \
    -H 'Mcp-Method: tools/call' -H "Mcp-Name: $1" \
    -d '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"'"$1"'","arguments":'"$2"',"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientInfo":{"name":"walk","version":"0"},"io.modelcontextprotocol/clientCapabilities":{}}}}'
}

# 1. a create on demo/hello#1: exactly one reply, at admission, hello-1 (the default name) seq 1 under way
c1=$(post 1 'sandcastle create')
until_replied 1 "$c1"; r1=$(rid 1 "$c1")
body 1 "$c1"        # > sandcastle create / ```yaml name: hello-1, seq: 1, status: converging, basis: demo/hello#1, … ``` / <!-- sandcastle-reply: $c1 -->

# 2. the stack and web's module wait for approval: the same comment, edited
until_shows 1 "$c1" awaiting_approval
body 1 "$c1"        # approval: {id: <as "$cli" status hello-1 shows>, components: [{repo: demo/infra, path: stack, …}, {repo: demo/web, path: deploy, …}]}
rid 1 "$c1"         # $r1: no second reply
grep "issue_comment edited of comment $r1: 204" "$glog"   # the delivery of the bot's own edit: ignored

# 3. writes off before the approval; approved over the CLI: get says ready, the reply still waits
writes true                                       # {"refused":true}
"$acli" approve "$(id hello-1)" && "$cli" wait hello-1   # status: ready
field 1 "$c1" status                              # awaiting_approval
seen=$(grep -c "the reply to comment $c1: PATCH .*/issues/comments/$r1: 503" "$log")
until [ "$(grep -c "the reply to comment $c1: PATCH .*/issues/comments/$r1: 503" "$log")" -gt "$seen" ]; do sleep 2; done
#   serve's log: the reply to comment <c1>: PATCH <github>/repos/demo/hello/issues/comments/<r1>: 503 Service Unavailable,
#   the pass's edit of that reply to ready, refused; the reply still shows awaiting_approval
writes false                                      # {"refused":false}
until_shows 1 "$c1" ready
rid 1 "$c1"                                       # $r1: the same comment, edited

# 4. its end: the basis, the composition and the URLs, which answer
body 1 "$c1"        # status: ready, basis: demo/hello#1, composition: {hello: {requested: main, sha: …}, web: …}, urls: {hello: …, web: …}
curl -sS "$(body 1 "$c1" | sed -n 's/^  hello: \(http.*\)/\1/p')"   # hello's page answers

# 5. the basis on every surface (an update from its issue first: the TTL starts again)
c5=$(post 1 'sandcastle create'); until_shows 1 "$c5" ready
"$cli" status hello-1 | grep '^basis'             # basis: demo/hello#1
"$cli" wait hello-1 | grep '^basis'               # basis: demo/hello#1
rest /stagings/hello-1 | jq .basis                # "demo/hello#1"
rest "/stagings/hello-1/wait?seq=$(field 1 "$c5" seq)" | jq .basis   # "demo/hello#1"
mcp get_staging '{"name": "hello-1"}' | grep -o 'basis[^,]*'        # basis…demo/hello#1
mcp wait_staging '{"name": "hello-1", "seq": '"$(field 1 "$c5" seq)"'}' | grep -o 'basis[^,]*'   # basis…demo/hello#1
s5=$(post 1 'sandcastle status hello-1'); until_replied 1 "$s5"
field 1 "$s5" basis                               # demo/hello#1

# 6. created over the CLI, REST or MCP: no basis
"$cli" create plain && "$cli" wait plain          # status: ready
"$cli" status plain | grep '^basis'               # basis: null
rest /stagings/plain | jq .basis                  # null
mcp get_staging '{"name": "plain"}' | grep -o 'basis[^,]*'          # basis…null

# 7. an update from its issue: its own reply ends ready with the new composition, the basis kept
bound 1
c7=$(post 1 'sandcastle create hello-1 hello=feature'); until_shows 1 "$c7" ready
body 1 "$c7"        # seq: <the next>, composition: {hello: {requested: feature, …}, …}, basis: demo/hello#1

# 8. a create naming it from demo/hello#2: refused naming demo/hello#1, nothing changed
bound 1
before=$("$cli" status hello-1)
c8=$(post 2 'sandcastle create hello-1'); until_replied 2 "$c8"
body 2 "$c8"        # > sandcastle create hello-1 / staging hello-1 is bound to demo/hello#1 until it is destroyed: only a comment there may create or destroy it (`bound_elsewhere`)
[ "$("$cli" status hello-1)" = "$before" ] && echo unchanged

# 9. a destroy naming it from demo/hello#2: the same
bound 1; before=$("$cli" status hello-1)
c9=$(post 2 'sandcastle destroy hello-1'); until_replied 2 "$c9"
body 2 "$c9"        # … bound to demo/hello#1 … (`bound_elsewhere`)
[ "$("$cli" status hello-1)" = "$before" ] && echo unchanged

# 10. an update over the CLI (or REST) is admitted; the basis stays
bound 1
"$cli" create hello-1 hello=main && "$cli" wait hello-1   # status: ready
"$cli" status hello-1 | grep '^basis'             # basis: demo/hello#1

# 11. a bare destroy from its issue
bound 1
c11=$(post 1 'sandcastle destroy'); until_shows 1 "$c11" destroyed
"$cli" status hello-1 | grep '^status'            # status: destroyed

# 12. the name is free: a create of hello-1 from demo/hello#2
c12=$(post 2 'sandcastle create hello-1'); until_shows 2 "$c12" ready
field 2 "$c12" basis                              # demo/hello#2

# 13. a destroy over the CLI (or REST) of a staging bound to an issue
bound 2                                           # hello-1 bound to demo/hello#2
"$cli" destroy hello-1 && "$cli" wait hello-1     # status: destroyed

# 14. a create by comment of a live staging without a basis: admitted, it stays unbound
"$cli" create plain && "$cli" wait plain          # status: ready (an update over the CLI: the TTL starts again)
c14=$(post 1 'sandcastle create plain hello=feature'); until_shows 1 "$c14" ready
field 1 "$c14" basis                              # null
"$cli" status plain | grep '^basis'               # basis: null

# 15. a destroy by comment of it
"$cli" create plain && "$cli" wait plain          # status: ready, basis: null (an update, or a new create once it expired)
c15=$(post 1 'sandcastle destroy plain'); until_shows 1 "$c15" destroyed
field 1 "$c15" basis                              # null

# 16. a failing ref: the reply ends failed, with the step, an excerpt and links
c16=$(post 2 'sandcastle create broken hello=broken-build'); until_shows 2 "$c16" failed
body 2 "$c16"       # error: {step: build, excerpt: …, links: [<instance>/logs/broken/1/…]}
"$cli" destroy broken && "$cli" wait broken       # status: destroyed

# 17. a slow build superseded over the CLI before it ends
x="slow-build-$(date +%H%M%S)"
c17=$(post 1 "sandcastle create slow hello=$x"); until_replied 1 "$c17"
"$cli" status slow | grep '^status'               # status: converging (its build takes about 30s)
"$cli" create slow && "$cli" wait slow            # seq 2: ready
until_shows 1 "$c17" superseded
body 1 "$c17"       # seq: 1, status: superseded, superseded_by: 2
"$cli" destroy slow && "$cli" wait slow           # status: destroyed

# 18. needs_attention, as "A foreign lock on the stand" sets it up; cleared over the CLI
state="$SANDCASTLE_DATA_DIR/data/state" lock=0123456789abcdef
foreign() { flock "$state/$1.guard" sh -c 'test -e "$1" || printf "{\"id\": \"%s\", \"holder\": \"%s\"}\n" "$2" "$3" > "$1"' sh "$state/$1.lock" "$lock" me@laptop; }
c18=$(post 1 'sandcastle create locked'); until_shows 1 "$c18" ready
foreign locked
u18=$(post 1 'sandcastle create locked hello=feature'); until_shows 1 "$u18" needs_attention
body 1 "$u18"       # attention: {cause: lock, lock: {id: 0123456789abcdef, holder: me@laptop}}
"$acli" unlock locked "$lock"                     # name: locked / seq: 2 / lock: …
until_shows 1 "$u18" ready
rid 1 "$u18"                                      # the same comment as before the unlock
"$cli" destroy locked && "$cli" wait locked       # status: destroyed

# 19. expiry: once its down has ended, the name is created from another issue
c19=$(post 1 'sandcastle create hello-1'); until_shows 1 "$c19" ready
until "$cli" status hello-1 | grep -q '^status: destroyed'; do sleep 10; done   # limits.ttl (2m), then a pass's down
field 1 "$c19" status                             # ready: its own seq's result, never edited again
e19=$(post 2 'sandcastle create hello-1'); until_shows 2 "$e19" ready
field 2 "$e19" basis                              # demo/hello#2

# 20. serve restarted while a create by comment converges (a slow build)
y="slow-build-$(date +%H%M%S)"
c20=$(post 2 "sandcastle create slow hello=$y"); until_replied 2 "$c20"; r20=$(rid 2 "$c20")
"$cli" status slow | grep '^status'               # status: converging
kill "$(cut -d' ' -f1 "$SANDCASTLE_DATA_DIR/serve.id")"   # serve alone
EPIC_ID=$SANDCASTLE_EPIC_ID env SANDCASTLE_TTL=2m SANDCASTLE_EXPIRY_INTERVAL=30s SANDCASTLE_STAGINGS=3 ./scripts/stack-up.sh >/dev/null   # serve again
until_shows 2 "$c20" ready
rid 2 "$c20"                                      # $r20: the same comment
"$cli" destroy slow && "$cli" wait slow           # status: destroyed

# 21. the same delivery again: the same payload and comment id, signed with the stand's webhook secret
c21=$(post 2 'sandcastle create hello-1'); until_replied 2 "$c21"
seq=$("$cli" status hello-1 | sed -n 's/^seq: //p'); n=$(comments 2 | jq length)
d=$(mktemp)
curl -sS -o "$d" "$SANDCASTLE_GITHUB_URL/_stand/deliveries/$c21"   # the exact bytes the fake GitHub sent for $c21
jq -c '{action, issue: .issue.number, comment: .comment.id, sender: .sender.login, installation: .installation.id}' "$d"
#   {"action":"created","issue":2,"comment":<c21>,"sender":"demo-agent","installation":1}: the whole event, every field as sent
sig=$(openssl dgst -sha256 -hmac "$(cat "$SANDCASTLE_DATA_DIR/data/github-webhook-secret")" "$d" | sed 's/^.*= //')
curl -s -o /dev/null -w '%{http_code}\n' -H 'X-GitHub-Event: issue_comment' -H 'Content-Type: application/json' \
  -H "X-Hub-Signature-256: sha256=$sig" --data-binary @"$d" "$SANDCASTLE_WEBHOOK_URL"   # 204
"$cli" status hello-1 | sed -n 's/^seq: //p'     # $seq: no new seq
comments 2 | jq length                            # $n: no new comment

# 22. malformed commands: what is wrong, nothing admitted (a #<PR> ref: "Pull requests on the stand")
for cmd in 'sandcastle create demo hello=' 'sandcastle create demo nosuch=main' 'sandcastle create Demo'; do
  i=$(post 1 "$cmd"); until_replied 1 "$i"; body 1 "$i"
done
#   `hello=` is not `svc=ref` / `nosuch` is no service of the config: its services are … /
#   `Demo` is not a staging name
"$cli" status demo                                # not_found (exit 1): nothing admitted
```

Blocks 23 and 24 are the first part's walk, on `hello-1`, which their first
line makes live (bound to `demo/hello#2`): every comment it ignores changes nothing
and gets no reply, and `status` and `list` answer as before. "A reply" is
one comment by `sandcastle-stand[bot]` on the issue's page within a second
or two, quoting the command and ending with `<!-- sandcastle-reply:
<comment id> -->`.

```sh
c="$SANDCASTLE_COMMENT"
bound 2                                         # hello-1 live: an update from demo/hello#2, or a new create once it expired
# 24. status and list
"$c" demo-agent 1 'sandcastle list'             # one reply: stagings: [{name: hello-1, seq, status, …}], as "$cli" list shows them
"$c" demo-agent 1 'sandcastle status hello-1'   # one reply: the result block, as "$cli" status hello-1 (or GET /v1/stagings/hello-1)
"$c" demo-agent 1 'sandcastle status'           # one reply: hello-1's block (the issue's default name)
"$c" demo-agent 1 'sandcastle frobnicate'       # one reply: `frobnicate` is not a command: …
"$c" demo-agent 1 'sandcastle status a b'       # one reply: takes at most one name, not 2
# 23. ignored: no reply, nothing recorded
"$c" demo-outsider 1 'sandcastle create'        # no reply: not in allow
"$c" demo-reader 1 'sandcastle create'          # no reply: no write access
"$c" 'sandcastle-stand[bot]' 1 'sandcastle list' # no reply: a bot (as is demo-bot[bot] from the page)
id=$("$c" demo-agent 1 'please list' | grep -o '"id":[0-9]*' | head -1 | cut -d: -f2)
"$c" demo-agent edit "$id" 'sandcastle create'  # no reply: not a command, and an edit never is
"$cli" status hello-1 | grep '^seq'             # unchanged by any of them
curl -s -o /dev/null -w '%{http_code}\n' -H 'X-GitHub-Event: issue_comment' \
  -d '{"action":"created"}' "$SANDCASTLE_WEBHOOK_URL"                       # 401, no reply
curl -s -o /dev/null -w '%{http_code}\n' -H 'X-GitHub-Event: issue_comment' \
  -H 'X-Hub-Signature-256: sha256=0000000000000000000000000000000000000000000000000000000000000000' \
  -d '{"action":"created"}' "$SANDCASTLE_WEBHOOK_URL"                       # 401, no reply

# waits until serve took comment $1's delivery (202: its reply is recorded, owed or posted)
taken() { until grep -q "issue_comment created of comment $1: 202" "$glog"; do sleep 0.2; done; }

# writes refused, then allowed: the reply comes by serve's pass, within limits.expiry_interval (30s)
writes true
id=$("$c" demo-agent 1 'sandcastle list' | grep -o '"id":[0-9]*' | head -1 | cut -d: -f2)
taken "$id"                                     # taken, and no reply yet
writes false                                    # exactly one reply within 30s

# the same with a restart of serve between: posted at serve's start or its next pass
writes true
id=$("$c" demo-agent 1 'sandcastle list' | grep -o '"id":[0-9]*' | head -1 | cut -d: -f2)
taken "$id"                                     # recorded before serve goes down
kill "$(cut -d' ' -f1 "$SANDCASTLE_DATA_DIR/serve.id")"   # serve alone
EPIC_ID=$SANDCASTLE_EPIC_ID env SANDCASTLE_TTL=2m SANDCASTLE_EXPIRY_INTERVAL=30s SANDCASTLE_STAGINGS=3 ./scripts/stack-up.sh >/dev/null   # serve again
writes false                                    # exactly one reply within 30s
```

A comment delivered while `serve` itself is down is lost (no redelivery
before milestone 39). 25: the other walks of this document (MCP, REST, the
CLI, approvals, expiry, destroy) are unchanged by commands by comment; each
starts on its own stand, as it says.

## Pull requests on the stand

The walk of `#<PR>` refs on [the stand's pull requests](#pull-requests-of-demohello),
over the CLI, REST, MCP and by comment, numbered by the criteria of
milestone 33; the blocks marked 34 (a number past `u64`, the merged `#6`)
are milestone 34's. It runs on a stand started as `t3.json` starts it
(`limits.ttl` 2m, `limits.stagings` 3); on a fresh one the first create
waits for the approval of the stack and web's module, which `ready`
gives at once. Each staging that stands alone is destroyed before the next
is created; a create, its push and its update run together, the `ready`
seq noted before the push; blocks 12 to 15 run without a pause, within
`pr-closed`'s TTL (create it again if it expired). A refusal names a
never-used name and expects `not_found` after it. The CLI prints
`requested: '#3'`: YAML quotes a value that starts with `#`.

```sh
eval "$(EPIC_ID=… env SANDCASTLE_TTL=2m SANDCASTLE_EXPIRY_INTERVAL=30s SANDCASTLE_STAGINGS=3 ./scripts/stack-up.sh)"
unset SANDCASTLE_TOKEN
cli="$SANDCASTLE_CLI" acli="$SANDCASTLE_APPROVER_CLI" gh="$SANDCASTLE_GITHUB_URL"
printf %s "$SANDCASTLE_GITHUB_TOKEN" | "$cli" login --github-token
"$SANDCASTLE_APPROVER_LOGIN"
id() { "$cli" status "$1" | sed -n 's/^  id: //p'; }
ready() { "$cli" wait "$1" || { "$acli" approve "$(id "$1")" && "$cli" wait "$1"; }; }   # ready <name>, approving a first wait
pr_head() { curl -sS "$gh/repos/demo/hello/pulls/$1" | jq -r .head.sha; }   # pr_head <n>: the SHA of PR n's head, as the fake GitHub gives it
push() { curl -sS -X POST "$gh/_stand/repos/demo/hello/pulls/3/push"; echo; }   # a new commit on #3's head
pinned() { grep -A2 '^  hello:$'; }   # hello's composition in a block: requested and sha
page() { curl -sS "$("$cli" status "$1" | sed -n 's/^  hello: \(http.*\)/\1/p')"; }   # what the staging's hello answers
seq_of() { "$cli" status "$1" | sed -n 's/^seq: //p'; }
auth() { printf 'Authorization: Bearer %s' "$("$SANDCASTLE_EXCHANGE" "$SANDCASTLE_GITHUB_TOKEN")"; }
rest() { curl -sS "$SANDCASTLE_REST_URL$1" -H "$(auth)"; }
create() { curl -sS -w ' %{http_code}\n' -X POST "$SANDCASTLE_REST_URL/stagings" -H "$(auth)" -d "{\"name\": \"$1\", \"overrides\": {\"hello\": \"$2\"}}"; }   # over REST: the answer and its status
mcp() {   # mcp <tool> <arguments JSON>: the answer of the tool, as demo-agent
  curl -sS "$SANDCASTLE_MCP_URL" -H "$(auth)" -H 'Content-Type: application/json' \
    -H 'Accept: application/json, text/event-stream' -H 'Mcp-Protocol-Version: 2026-07-28' \
    -H 'Mcp-Method: tools/call' -H "Mcp-Name: $1" \
    -d '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"'"$1"'","arguments":'"$2"',"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientInfo":{"name":"walk","version":"0"},"io.modelcontextprotocol/clientCapabilities":{}}}}'
}
post() { "$SANDCASTLE_COMMENT" demo-agent "$1" "$2" | jq -r .id; }   # post <issue> <body>: the comment's id
replies() { curl -sS "$gh/repos/demo/hello/issues/$1/comments?per_page=100" -H "Authorization: Bearer $SANDCASTLE_GITHUB_TOKEN" | jq -c --arg m "<!-- sandcastle-reply: $2 -->" '[.[] | select(.user.login == "sandcastle-stand[bot]" and (.body | endswith($m)))]'; }
body() { replies "$1" "$2" | jq -r '.[0].body'; }
field() { body "$1" "$2" | sed -n "s/^$3: //p" | head -1; }
until_replied() { until [ "$(replies "$1" "$2" | jq length)" = 1 ]; do sleep 1; done; }
until_shows() { local n=0; until [ "$(field "$1" "$2" status)" = "$3" ]; do [ $((n += 2)) -le 150 ] || { echo "the reply to $2 shows $(field "$1" "$2" status), not $3" >&2; return 1; }; sleep 2; done; }

# 1, 2. over the CLI: hello=#3 deploys #3's head
"$cli" create pr hello=#3 && ready pr             # status: ready
"$cli" status pr | pinned                         # hello: / requested: '#3' / sha: <$(pr_head 3)>
pr_head 3                                         # that SHA
page pr                                           # hello from pull request 3 / sha: <it>: not main's greeting

# 9, 10. a push to #3's head; hello=#3 again is the next seq, at the new head
s=$(seq_of pr)                                    # S, ready
push                                              # {"number":3,…,"sha":"<new>","greeting":"hello from pull request 3, push 1"}
"$cli" create pr hello=#3                         # seq: S+1
"$cli" wait pr                                    # status: ready
"$cli" status pr | pinned                         # requested: '#3' / sha: <new>, $(pr_head 3) now
page pr                                           # hello from pull request 3, push 1 / sha: <new>

# 5. list on the CLI, REST and MCP: pr's entry carries its composition
"$cli" list                                       # stagings: [{name: pr, …, composition: {hello: {requested: '#3', sha: <new>}, web: …}}]
rest /stagings | jq -c '.stagings[] | {name, hello: .composition.hello}'   # {"name":"pr","hello":{"requested":"#3","sha":"<new>"}}
mcp list_stagings '{}' | grep -o 'requested[^}]*'   # requested…#3…sha…<new> (and web's)
"$cli" destroy pr && "$cli" wait pr               # status: destroyed

# 3. over REST
create pr-rest '#3'                               # {"name":"pr-rest","seq":1,…} 200
rest '/stagings/pr-rest/wait?seq=1&timeout_seconds=600' | jq -c '{status, hello: .composition.hello}'
#   {"status":"ready","hello":{"requested":"#3","sha":"<$(pr_head 3)>"}}
rest /stagings/pr-rest | jq -c .composition.hello  # {"requested":"#3","sha":"<the same>"}
"$cli" destroy pr-rest && "$cli" wait pr-rest     # status: destroyed

# 4. over MCP
mcp create_staging '{"name": "pr-mcp", "overrides": {"hello": "#3"}}' | grep -o 'seq[^,]*'   # seq…1
mcp wait_staging '{"name": "pr-mcp", "seq": 1, "timeout_seconds": 600}' | grep -o '\(status\|requested\)[^,}]*'   # status…ready, requested…#3, …
mcp get_staging '{"name": "pr-mcp"}' | grep -o 'requested[^}]*'   # requested…#3…sha…<$(pr_head 3)>
"$cli" destroy pr-mcp && "$cli" wait pr-mcp       # status: destroyed

# 6, 7, 8. by comment on demo/hello#1: admitted, the reply ready with #3's head
c6=$(post 1 'sandcastle create pr-comment hello=#3'); until_shows 1 "$c6" ready
body 1 "$c6" | pinned                             # requested: '#3' / sha: <$(pr_head 3)>
s7=$(post 1 'sandcastle status pr-comment'); until_replied 1 "$s7"
body 1 "$s7" | pinned                             # the same
curl -sS "$(body 1 "$c6" | sed -n 's/^  hello: \(http.*\)/\1/p')"   # hello from pull request 3, push 1 / sha: <it>

# 5. sandcastle list by comment
l5=$(post 1 'sandcastle list'); until_replied 1 "$l5"
body 1 "$l5"                                      # pr-comment's entry: composition: {hello: {requested: '#3', sha: <it>}, …}

# 11. one more push; the same command on the staging's issue is the next seq, at the newest head
s=$(field 1 "$c6" seq)                            # S
push                                              # "greeting":"hello from pull request 3, push 2"
c11=$(post 1 'sandcastle create pr-comment hello=#3'); until_shows 1 "$c11" ready
field 1 "$c11" seq                                # S+1
body 1 "$c11" | pinned                            # requested: '#3' / sha: <the newest, $(pr_head 3) now>
"$cli" destroy pr-comment && "$cli" wait pr-comment   # status: destroyed

# 12. the closed #4: its last head
"$cli" create pr-closed hello=#4 && "$cli" wait pr-closed   # status: ready
"$cli" status pr-closed | pinned                  # requested: '#4' / sha: <$(pr_head 4)>
page pr-closed                                    # hello from closed pull request 4 / sha: <it>

# 13. the fork's #5 on a never-used name: refused on each surface, nothing created
"$cli" create fork hello=#5                       # fork_pr: #5 of demo/hello is a pull request from a fork: fork PRs are not deployed (exit 1)
create fork '#5'                                  # {"code":"fork_pr","message":"#5 of demo/hello is … fork PRs are not deployed"} 422
mcp create_staging '{"name": "fork", "overrides": {"hello": "#5"}}' | grep -o 'fork_pr[^"]*'   # fork_pr: … fork PRs are not deployed
c13=$(post 2 'sandcastle create fork hello=#5'); until_replied 2 "$c13"
body 2 "$c13"                                     # > sandcastle create fork hello=#5 / … fork PRs are not deployed (`fork_pr`)
"$cli" status fork                                # not_found: no staging fork (exit 1)
"$cli" list | grep -c 'name: fork'                # 0

# 14. an update of the ready pr-closed with #5: refused, its seq and composition unchanged
before=$(rest /stagings/pr-closed | jq -c '{seq, composition}')
"$cli" create pr-closed hello=#5                  # fork_pr: … (exit 1)
create pr-closed '#5'                             # {"code":"fork_pr",…} 422
mcp create_staging '{"name": "pr-closed", "overrides": {"hello": "#5"}}' | grep -o 'fork_pr[^"]*'
c14=$(post 2 'sandcastle create pr-closed hello=#5'); until_replied 2 "$c14"; body 2 "$c14"   # … (`fork_pr`)
[ "$(rest /stagings/pr-closed | jq -c '{seq, composition}')" = "$before" ] && echo unchanged

# 15. a number of no PR (#99) and an issue's (#1), on never-used names
for n in 99 1; do
  "$cli" create none-$n hello=#$n                 # unresolved_ref: #<n> is no pull request of demo/hello (exit 1)
  create none-$n "#$n"                            # {"code":"unresolved_ref","message":"#<n> is no pull request of demo/hello"} 422
  mcp create_staging '{"name": "none-'$n'", "overrides": {"hello": "#'$n'"}}' | grep -o 'unresolved_ref[^"]*'
  c=$(post 2 "sandcastle create none-$n hello=#$n"); until_replied 2 "$c"; body 2 "$c"   # … (`unresolved_ref`)
  "$cli" status none-$n                           # not_found (exit 1)
done

# 34. a number past u64: refused as a number of no PR, never resolved as a branch,
# on a never-used name and as an update of pr-closed; the stagings unchanged
big=99999999999999999999
before=$("$cli" list; "$cli" status pr-closed); rbefore=$(rest /stagings)
for name in huge pr-closed; do
  "$cli" create $name hello=#$big                 # unresolved_ref: #99999999999999999999 is no pull request of demo/hello (exit 1)
  create $name "#$big"                            # {"code":"unresolved_ref","message":"#99999999999999999999 is no pull request of demo/hello"} 422
  mcp create_staging '{"name": "'$name'", "overrides": {"hello": "#'$big'"}}' | grep -o 'unresolved_ref[^"]*'   # unresolved_ref: #99999999999999999999 is no pull request of demo/hello
  c=$(post 2 "sandcastle create $name hello=#$big"); until_replied 2 "$c"; body 2 "$c"   # … #99999999999999999999 is no pull request of demo/hello (`unresolved_ref`)
done
[ "$("$cli" list; "$cli" status pr-closed)" = "$before" ] && [ "$(rest /stagings)" = "$rbefore" ] && echo unchanged
"$cli" status huge                                # not_found (exit 1)
"$cli" destroy pr-closed && "$cli" wait pr-closed # status: destroyed

# 34. the merged #6: its last head, over the CLI and by comment
curl -sS "$gh/repos/demo/hello/pulls/6" | jq -c '{state, merged, sha: .head.sha}'   # {"state":"closed","merged":true,"sha":"<$(pr_head 6)>"}
"$cli" create pr-merged hello=#6 && "$cli" wait pr-merged   # status: ready
"$cli" status pr-merged | pinned                  # requested: '#6' / sha: <$(pr_head 6)>
"$cli" list | grep -A1 "requested: '#6'"          # requested: '#6' / sha: <the same>
page pr-merged                                    # hello from merged pull request 6 / sha: <it>: not main's, not #4's
"$cli" destroy pr-merged && "$cli" wait pr-merged # status: destroyed
c6=$(post 1 'sandcastle create merged-comment hello=#6'); until_shows 1 "$c6" ready
body 1 "$c6" | pinned                             # requested: '#6' / sha: <$(pr_head 6)>
s6=$(post 1 'sandcastle status merged-comment'); until_replied 1 "$s6"
body 1 "$s6" | pinned                             # the same
curl -sS "$(body 1 "$c6" | sed -n 's/^  hello: \(http.*\)/\1/p')"   # hello from merged pull request 6 / sha: <it>
"$cli" destroy merged-comment && "$cli" wait merged-comment   # status: destroyed

# 16. a branch and a commit SHA, as before
"$cli" create refs hello=feature && "$cli" wait refs   # status: ready
"$cli" status refs | pinned                       # requested: feature / sha: <feature's>
sha=$(curl -sS "$gh/repos/demo/hello/commits/main" | jq -r .sha)
"$cli" create refs hello="$sha" && "$cli" wait refs   # status: ready
"$cli" status refs | pinned                       # requested: <sha> / sha: <sha>
"$cli" destroy refs && "$cli" wait refs           # status: destroyed

# 17. binding: created on demo/hello#1, refused from demo/hello#2
c17=$(post 1 'sandcastle create bind'); until_shows 1 "$c17" ready
field 1 "$c17" basis                              # demo/hello#1
b17=$(post 2 'sandcastle create bind'); until_replied 2 "$b17"
body 2 "$b17"                                     # … bound to demo/hello#1 … (`bound_elsewhere`)
"$cli" destroy bind && "$cli" wait bind           # status: destroyed
```

18 to 21: the walks of the CLI, REST, MCP and commands by comment above
pass unchanged, each on its own stand as it says.

## Commands by comment on pull requests

The walk of [commands by comment on a pull request](../docs/github.md#composition-from-a-pull-request),
the PR as basis, numbered by the criteria of milestone 35. A command on
`#3` (open, head `pr-greeting`) composes `hello-3`: `hello` at `#3`'s head
branch, `web` at `demo/web`'s branch of the same name (`pr-greeting`, whose
page shows `web from pr-greeting`), `site` at its default branch, the stack
at its own. It runs on a stand started as `t3.json` starts it (`limits.ttl`
2m, `limits.expiry_interval` 30s, `limits.stagings` 3); on a **fresh**
stand the first create waits for the approval of the stack and web's
module, approved as in [the PR-ref walk](#pull-requests-on-the-stand), and
the same reply goes on to `ready`; trust records stay, so no later create
waits. `live3` (re)creates `hello-3` from `#3` when its TTL may have ended
since the block before; each block destroys what it alone created.

```sh
eval "$(EPIC_ID=… env SANDCASTLE_TTL=2m SANDCASTLE_EXPIRY_INTERVAL=30s SANDCASTLE_STAGINGS=3 ./scripts/stack-up.sh)"
unset SANDCASTLE_TOKEN
cli="$SANDCASTLE_CLI" acli="$SANDCASTLE_APPROVER_CLI" gh="$SANDCASTLE_GITHUB_URL" c="$SANDCASTLE_COMMENT"
printf %s "$SANDCASTLE_GITHUB_TOKEN" | "$cli" login --github-token
"$SANDCASTLE_APPROVER_LOGIN"
id() { "$cli" status "$1" | sed -n 's/^  id: //p'; }
post() { "$c" demo-agent "$1" "$2" | jq -r .id; }   # post <issue or PR> <body>: demo-agent's comment, its id
comments() { curl -sS "$gh/repos/demo/hello/issues/$1/comments?per_page=100" -H "Authorization: Bearer $SANDCASTLE_GITHUB_TOKEN"; }
replies() { comments "$1" | jq -c --arg m "<!-- sandcastle-reply: $2 -->" '[.[] | select(.user.login == "sandcastle-stand[bot]" and (.body | endswith($m)))]'; }
rid() { replies "$1" "$2" | jq -r 'if length == 1 then .[0].id else error("\(length) replies") end'; }
body() { replies "$1" "$2" | jq -r '.[0].body'; }
field() { body "$1" "$2" | sed -n "s/^$3: //p" | head -1; }
until_replied() { until [ "$(replies "$1" "$2" | jq length)" = 1 ]; do sleep 1; done; }
until_shows() { local n=0; until [ "$(field "$1" "$2" status)" = "$3" ]; do [ $((n += 2)) -le 150 ] || { echo "the reply to $2 shows $(field "$1" "$2" status), not $3" >&2; return 1; }; sleep 2; done; }
svc() { body "$1" "$2" | grep -A2 "^  $3:\$"; }      # svc <PR> <comment id> <service>: its requested and sha in the reply's block
url() { body "$1" "$2" | sed -n "s/^  $3: \(http.*\)/\1/p"; }   # url <PR> <comment id> <service>: its URL in the block
head_sha() { curl -sS "$gh/repos/demo/hello/pulls/$1" | jq -r .head.sha; }
branch_sha() { curl -sS "$gh/repos/$1/branches/$2" | jq -r .commit.sha; }
live3() { local i; i=$(post 3 'sandcastle create'); until_shows 3 "$i" ready; }   # hello-3 live, bound to #3 (an update, or a new create once it expired)
auth() { printf 'Authorization: Bearer %s' "$("$SANDCASTLE_EXCHANGE" "$SANDCASTLE_GITHUB_TOKEN")"; }
rest() { curl -sS "$SANDCASTLE_REST_URL$1" -H "$(auth)"; }
mcp() {   # mcp <tool> <arguments JSON>: the answer of the tool, as demo-agent
  curl -sS "$SANDCASTLE_MCP_URL" -H "$(auth)" -H 'Content-Type: application/json' \
    -H 'Accept: application/json, text/event-stream' -H 'Mcp-Protocol-Version: 2026-07-28' \
    -H 'Mcp-Method: tools/call' -H "Mcp-Name: $1" \
    -d '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"'"$1"'","arguments":'"$2"',"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientInfo":{"name":"walk","version":"0"},"io.modelcontextprotocol/clientCapabilities":{}}}}'
}

# 1. sandcastle create on #3: one reply in #3, edited in place, hello-3 (the PR's default name), basis demo/hello#3
c1=$(post 3 'sandcastle create')
until_replied 3 "$c1"; r1=$(rid 3 "$c1")
body 3 "$c1"        # > sandcastle create / ```yaml name: hello-3, seq: 1, status: converging, basis: demo/hello#3, … ```
#   a fresh stand: the stack and web's module wait for approval; approved, the same reply goes on
until [ "$(field 3 "$c1" status)" = awaiting_approval ] || [ "$(field 3 "$c1" status)" = ready ]; do sleep 2; done
[ "$(field 3 "$c1" status)" = ready ] || "$acli" approve "$(id hello-3)"
until_shows 3 "$c1" ready
rid 3 "$c1"         # $r1: the same comment
field 3 "$c1" basis # demo/hello#3
comments 1 | jq --arg m "<!-- sandcastle-reply: $c1 -->" '[.[] | select(.body | endswith($m))] | length'   # 0: nothing in the issue

# 2. its composition: hello at #3's head branch, web at its branch of the same name, site at its default branch
svc 3 "$c1" hello   # requested: pr-greeting / sha: <$(head_sha 3)>
svc 3 "$c1" web     # requested: pr-greeting / sha: <$(branch_sha demo/web pr-greeting)>
svc 3 "$c1" site    # requested: main / sha: <$(branch_sha demo/site main)>
curl -sS "$(url 3 "$c1" hello)"                   # hello from pull request 3 (or its last push's greeting) / sha: <#3's head>
curl -sS "$(url 3 "$c1" web)"                     # web from pr-greeting / sha: <web's pr-greeting>: not main's text

# 3. the basis on get and wait, over MCP, REST and the CLI
"$cli" status hello-3 | grep '^basis'             # basis: demo/hello#3
"$cli" wait hello-3 | grep '^basis'               # basis: demo/hello#3
rest /stagings/hello-3 | jq .basis                # "demo/hello#3"
rest "/stagings/hello-3/wait?seq=$(field 3 "$c1" seq)" | jq .basis   # "demo/hello#3"
mcp get_staging '{"name": "hello-3"}' | grep -o 'basis[^,]*'        # basis…demo/hello#3
mcp wait_staging '{"name": "hello-3", "seq": '"$(field 3 "$c1" seq)"'}' | grep -o 'basis[^,]*'   # basis…demo/hello#3

# 4. an override in the comment beats the basis; the other services as in 2
c4=$(post 3 'sandcastle create web=main'); until_shows 3 "$c4" ready
svc 3 "$c4" web     # requested: main / sha: <main's>
svc 3 "$c4" hello   # requested: pr-greeting / sha: <$(head_sha 3)>
field 3 "$c4" basis # demo/hello#3
c4h=$(post 3 'sandcastle create hello=feature'); until_shows 3 "$c4h" ready
svc 3 "$c4h" hello  # requested: feature …; web: requested: pr-greeting, as in 2

# 5. a push to #3's head, then create again: hello at the new commit, its page the pushed greeting
live3
curl -sS -X POST "$gh/_stand/repos/demo/hello/pulls/3/push"; echo   # {"number":3,"ref":"pr-greeting","sha":"<new>","greeting":"hello from pull request 3, push <k>"}
c5=$(post 3 'sandcastle create'); until_shows 3 "$c5" ready
svc 3 "$c5" hello   # requested: pr-greeting / sha: <new>, $(head_sha 3) now
curl -sS "$(url 3 "$c5" hello)"                   # hello from pull request 3, push <k> / sha: <new>

# 6. list on #3: the live stagings, as list answers on the other surfaces
live3
l6=$(post 3 'sandcastle list'); until_replied 3 "$l6"
body 3 "$l6"        # stagings: [{name: hello-3, …}, …], as:
"$cli" list         # the same stagings

# 7. status on #3, no name: hello-3's block
live3
s7=$(post 3 'sandcastle status'); until_replied 3 "$s7"
field 3 "$s7" name; field 3 "$s7" basis           # hello-3 / demo/hello#3

# 8. bound_elsewhere: hello-3 from issue #1 and from the closed #4; a staging of issue #1 from #3
live3; before=$("$cli" status hello-3)
for n in 1 4; do
  for cmd in 'sandcastle create hello-3' 'sandcastle destroy hello-3'; do
    i=$(post $n "$cmd"); until_replied $n "$i"
    body $n "$i"    # > … / staging hello-3 is bound to demo/hello#3 until it is destroyed: only a comment there may create or destroy it (`bound_elsewhere`)
  done
done
[ "$("$cli" status hello-3)" = "$before" ] && echo unchanged
i1=$(post 1 'sandcastle create'); until_shows 1 "$i1" ready   # hello-1, bound to demo/hello#1: overrides and default branches only
body 1 "$i1" | grep -A1 '^  hello:$'              # requested: main
before=$("$cli" status hello-1)
i8=$(post 3 'sandcastle create hello-1'); until_replied 3 "$i8"
body 3 "$i8"        # … staging hello-1 is bound to demo/hello#1 … (`bound_elsewhere`)
[ "$("$cli" status hello-1)" = "$before" ] && echo unchanged
d8=$(post 1 'sandcastle destroy'); until_shows 1 "$d8" destroyed

# 9. destroy on #3: its destroyed block, and hello-3 is gone from list
live3
d9=$(post 3 'sandcastle destroy'); until_shows 3 "$d9" destroyed
field 3 "$d9" basis # demo/hello#3
"$cli" list | grep -c 'name: hello-3'             # 0

# 10. the closed #4 and the merged #6: composed from their branches
for n in 4 6; do
  i=$(post $n 'sandcastle create'); until_shows $n "$i" ready
  field $n "$i" name; field $n "$i" basis         # hello-<n> / demo/hello#<n>
  svc $n "$i" hello # requested: pr-closed (#4) or pr-merged (#6) / sha: <$(head_sha <n>)>
  svc $n "$i" web; svc $n "$i" site               # requested: main, each
  curl -sS "$(url $n "$i" hello)"                 # hello from closed pull request 4 / hello from merged pull request 6
  d=$(post $n 'sandcastle destroy'); until_shows $n "$d" destroyed
done

# 11. the fork's #5: every command answered fork_pr, nothing admitted
"$cli" create plain && "$cli" wait plain          # status: ready, basis: null
seq=$("$cli" status plain | sed -n 's/^seq: //p'); n=$("$cli" list | grep -c '^- name:')
for cmd in 'sandcastle create plain' 'sandcastle destroy plain' 'sandcastle status' 'sandcastle list'; do
  i=$(post 5 "$cmd"); until_replied 5 "$i"
  body 5 "$i"       # > … / demo/hello#5 is a pull request from a fork: commands by comment on fork PRs are not run (`fork_pr`)
done
"$cli" status plain | sed -n 's/^\(seq\|status\): //p'   # $seq / ready
"$cli" list | grep -c '^- name:'                  # $n: no new staging
"$cli" destroy plain && "$cli" wait plain         # status: destroyed

# 12. on a PR: no reply for an account without write access, one out of allow, an edit, a bot
live3; seq=$("$cli" status hello-3 | sed -n 's/^seq: //p')
"$c" demo-reader 3 'sandcastle create'          # no reply: no write access
"$c" demo-outsider 3 'sandcastle create'        # no reply: not in allow
"$c" 'sandcastle-stand[bot]' 3 'sandcastle list' # no reply: a bot (as is demo-bot[bot] from the page)
e=$(post 3 'please list'); "$c" demo-agent edit "$e" 'sandcastle create'   # no reply: an edit never is a command
"$cli" status hello-3 | sed -n 's/^seq: //p'     # $seq: nothing admitted

# 13. the PR's page: its comments, Sandcastle's replies among them, and the form; SANDCASTLE_COMMENT on a PR's number
curl -sS "$SANDCASTLE_PR_PAGE" | grep -c 'sandcastle-reply'   # the replies above, each once
curl -sS "$SANDCASTLE_PR_PAGE" | grep -o '<p id="pull">[^<]*'   # <p id="pull">head pr-greeting, open
#   in a browser: $SANDCASTLE_PR_PAGE, pick demo-agent, write `sandcastle status`, Comment: the page comes back with the reply
"$c" demo-agent 4 'sandcastle list' | jq -r .html_url   # $gh/demo/hello/pull/4#issuecomment-<id>
"$c" demo-agent 3 'sandcastle destroy' >/dev/null   # hello-3 destroyed: the stand as it was
```

14: the walks of commands by comment on issues ([above](#each-criterion-on-the-stand),
basis the issue, default name `<repo>-<N>`, overrides and default branches
only) and of `#<PR>` refs ([above](#pull-requests-on-the-stand)) pass
unchanged, each on its own stand as it says.
