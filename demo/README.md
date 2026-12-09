# The stand and its demo project

How the stand works (`stack-up`, `stack-down`, what they print, the fake
GitHub, the registry, the approver), the demo project its fake GitHub serves,
and the walks of each case on MCP, REST and the CLI, of a foreign lock
on a staging's state, of containers outside a staging's state, and of
`validate`.

The walks, each in its own document:

- [stacks.md](stacks.md): [The stack: `demo/infra`](stacks.md#the-stack-demoinfra), [The service module: `demo/web`](stacks.md#the-service-module-demoweb), [The asset service: `demo/site`](stacks.md#the-asset-service-demosite), [A fresh slow build miss](stacks.md#a-fresh-slow-build-miss), [GitHub down: stop and restore the fake GitHub](stacks.md#github-down-stop-and-restore-the-fake-github)
- [config.md](config.md): [The config on the stand](config.md#the-config-on-the-stand), [The IaC binary on the stand](config.md#the-iac-binary-on-the-stand)
- [validate.md](validate.md): [`validate` on the stand](validate.md#validate-on-the-stand), [The stand's registry](validate.md#the-stands-registry), [Removal with the staging](validate.md#removal-with-the-staging), [The sweeper](validate.md#the-sweeper)
- [rest-cli.md](rest-cli.md): [REST on the stand](rest-cli.md#rest-on-the-stand), [The CLI on the stand](rest-cli.md#the-cli-on-the-stand)
- [locks.md](locks.md): [A foreign lock on the stand](locks.md#a-foreign-lock-on-the-stand), [Containers outside the state on the stand](locks.md#containers-outside-the-state-on-the-stand), [The link password on the stand](locks.md#the-link-password-on-the-stand)
- [comments.md](comments.md): [Commands by comment](comments.md#commands-by-comment)
- [pulls.md](pulls.md): [Pull requests on the stand](pulls.md#pull-requests-on-the-stand), [Commands by comment on pull requests](pulls.md#commands-by-comment-on-pull-requests)
- [basis.md](basis.md): [A basis over the CLI, REST and MCP](basis.md#a-basis-over-the-cli-rest-and-mcp)
- [app.md](app.md): [The GitHub App on the stand](app.md#the-github-app-on-the-stand)
- [gcp.md](gcp.md): [The Google Cloud stand](gcp.md#the-google-cloud-stand), its counterpart in a Google Cloud project (`gcp-up.sh`, `gcp-down.sh`; run by `stack-up` and `stack-down` when `SANDCASTLE_GCP_TEST_PROJECT` is set)

## The stand: `stack-up` and `stack-down`

The stand, the local instance, is started by `scripts/stack-up.sh` and stopped
by `scripts/stack-down.sh` (the `stack-up` / `stack-down` scripts of
`t3.json`): `serve` on the local adapter, a fake GitHub serving a demo
project, all of it keyed by `EPIC_ID`. The walks start it as the `stack-up`
entry of `t3.json` does: `limits.stagings` 3 (`SANDCASTLE_STAGINGS`; the Google
Cloud stand it starts beside its own takes 10, `SANDCASTLE_GCP_STAGINGS`) and
the product's defaults for the rest (decision 21): `limits.ttl` 72h and
`limits.expiry_interval` 5m, as `Limits::default()` in
`crates/sandcastle-core/src/config`. No walk waits in real time for a
product's timer (a TTL's expiry, the expiry interval, `serve`'s tick, a
retry, a token's lifetime): the acceptance tests hold those on a controlled
clock. The script's own defaults are 72h, 5m and 6.

```sh
eval "$(EPIC_ID=… env SANDCASTLE_STAGINGS=3 ./scripts/stack-up.sh)"
```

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
fake GitHub read it at every start; nothing prints it. It makes the stand's
env secret the same way, once per stand: a random line `demo-secret=<value>`
in the instance's env file, `$SANDCASTLE_DATA_DIR/data/env-secrets` (mode
600), which `settings.yaml` names as `cloud.local.env_file` and the config's
`env_secrets: {TF_VAR_demo_secret: demo-secret}` maps to the demo stack's
variable `demo_secret`; the stack shows the first 12 hex of its SHA-256 on
the site's page `proof.html` (and probes it), never the secret; nothing
prints it either, and `stack-down` removes it with the stand's data
directory. Every fresh start writes the stand's shared state, the one the
config's `read_state` lists: `$SANDCASTLE_DATA_DIR/shared-state/terraform.tfstate`,
outside `serve`'s data directory (`data/`), a state of format version 4
whose one output, `greeting`, is `hello from the shared state of <EPIC_ID>`,
the file (mode 444) and its directory (mode 555) read-only by mode, so that
no run could write it. `settings.yaml` lists it as
`cloud.local.read_state`, the config as `read_state`; the demo stack takes
the run-local copy of its outputs in its variable `read_state`, reads it
with `terraform_remote_state` (backend `local`) and shows its `greeting`
on the site's page `shared.html` (not probed: a probe keeps the text it
found). `stack-down` gives its
directory its write bit back and removes it, and no other shared state.
Beside the env secret, `pkg-token=<value>` is the build secret's source
(`build_secrets: {pkg_token: pkg-token}`): the password of the stand's
private package, which a container labelled with the instance
(`sandcastle-package-$EPIC_ID`, busybox's `httpd` from `mirror.gcr.io`)
serves at `/package.txt` with basic auth, user `pkg`, its content random
(`$SANDCASTLE_DATA_DIR/package.txt`). The config gives web its URL as the
build arg `PKG_URL`, at the publish host and the container's port (docker's
bridge gateway where the publish host is this machine's loopback, which no
build reaches); web's build fetches it with `RUN
--mount=type=secret,id=pkg_token`, and web's page (`urls.web`) shows
`package: <content>`, never the token. `stack-down` removes the container
with the instance's other labelled ones. The instance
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
empty ([the config on the stand](config.md#the-config-on-the-stand) walks both). Its
header says how to switch the config, where the wrong documents are and
which document URL cannot be reached
(`http://127.0.0.1:1/clients/demo.json`), and where to search for leaked
GitHub tokens, codes, refresh tokens or the secret.

It prints the MCP URL and REST's base (`SANDCASTLE_REST_URL`, the instance URL
with `/v1`) beside the token, and the CLI of the stand: `SANDCASTLE_BIN` (the
binary it built), `SANDCASTLE_CLI` (a script that runs it with
`SANDCASTLE_URL` the stand's and `SANDCASTLE_TOKEN_DIR` a throwaway token
directory of the stand, `SANDCASTLE_CLI_TOKENS`, each unless the caller
exports another; it sets no `SANDCASTLE_TOKEN`) and `SANDCASTLE_LOGIN`, which
logs that CLI in as demo-agent (its `login --github-token` with demo-agent's
GitHub token) and says so (`agent-login: logged in as demo-agent`):
`"$SANDCASTLE_LOGIN"` once, then `"$SANDCASTLE_CLI" list` acts as
demo-agent; `"$SANDCASTLE_APPROVER_LOGIN"` ends with `approver-login: logged
in as demo-approver`. Each CLI hands the binary its own login as
`SANDCASTLE_LOGIN`, whatever the caller exports, so a command without a
token names that script (`no token for …: run `<the script's path>``)
rather than plain `sandcastle login`. Every start (fresh, reused, or with
`SANDCASTLE_UNAPPROVED=1`) names each CLI and its login on stderr, the
approver's logged in only after a fresh approved start, demo-agent's left
for its walk to log in:

```text
stack-up: demo-approver's CLI ("$SANDCASTLE_APPROVER_CLI") is logged in; "$SANDCASTLE_APPROVER_LOGIN" logs it in again
stack-up: demo-agent's CLI ("$SANDCASTLE_CLI") is not logged in: run "$SANDCASTLE_LOGIN" once (or export SANDCASTLE_TOKEN) to act as demo-agent
```

A CLI whose token directory holds a login shows as logged in. `stack-up`'s header says how to set
and unset [the link password](locks.md#the-link-password-on-the-stand) and where to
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
`<github.web>/<owner>/<repo>/compare/<default>...<sha>`, as GitHub's compare
view: each file the commit changes against the default branch's head with
its line diff (`- ` removed, `+ ` added), or "There isn't anything to
compare" when the commit is that head (the stack on a fresh stand). It also
serves `<github.web>/<owner>/<repo>/tree/<sha>/<path>`, a page listing a
directory's files at a commit with their contents, and names as a
repository's default branch the one its file of default branches
(`$SANDCASTLE_DATA_DIR/default-branches`, read at every request) names, else
`main`.

The fake GitHub is also the App's installation, and `serve`, `sandcastle
reconcile` and `converge` act on it as the App
([its credentials](../docs/app.md#the-apps-credentials)): `stack-up` makes
the App's key once per stand with the stand's binary (`sandcastle app-key`),
the private key in the secret area (`$SANDCASTLE_DATA_DIR/data/github-app-key`,
its id `4242` in `github-app-id`) and the public key, which the fake GitHub
verifies the App's JWT with, beside the stand
(`$SANDCASTLE_DATA_DIR/github-app-public-key.pem`). Its installation tokens
live 8 minutes, not GitHub's hour; no walk waits for one to expire or be
renewed (the acceptance tests hold that on a controlled clock). Its `/_stand` pages show and switch what a walk of the App needs,
each a page with buttons, JSON with `-H 'Accept: application/json'` where
it lists:

| page | what it shows or switches |
|---|---|
| `/_stand/tokens` | each installation token issued (a number, never the token; its issue and expiry times; its scope, the installation's or the repositories and permissions it was minted for, and the permissions it holds; the repositories it read), the requests made with it (each with `covered`: whether its permissions cover the route as GitHub's documentation names it) and those refused, those refused for an unknown token, and those that came with none |
| `/_stand/hook-deliveries` | the App's delivery log, newest first: each attempt's id, guid, time, comment, status and whether it is a redelivery; `POST /_stand/hook-deliveries/<id>/redeliver` sends one again |
| `/_stand/comment-writes` | `{refused}`; `-d refused=true` makes the fake refuse (503) the bot's comment writes, `false` restores them |
| `/_stand/api-reads` | `{refused}`; `-d refused=true` makes the fake refuse (503) every API read (the repositories', `/user`, a login's code exchange) while its pages, the comment writes, the deliveries and the App's routes still work |

They are walked in [app.md](app.md).

Every start prints the approver's step on a staging that waits for
approval, the first staging of the example among them:
`SANDCASTLE_APPROVE`, `"$SANDCASTLE_APPROVER_CLI" approve <id>` with the
CLI's path written out (demo-approver's login, `<id>` the result block's
`approval.id`), and says it on stderr after the CLIs:

```text
stack-up: once the example's first staging waits for approval (awaiting_approval), demo-approver approves it, <id> its approval.id: <SANDCASTLE_APPROVER_CLI> approve <id>
```

Whether the stand is alive or `serve` is back up is judged without the printed
token (it expires, and its account may be out of `allow`): a refused token
never makes `stack-up` tear the stand down. `stack-down` removes the registry,
the package's server, any collector and the gate. When the stand exists and only `serve` died,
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
| `pr-deleted` | the last head of the merged pull request `#11`, whose head branch was deleted: `main` with the greeting `hello from merged pull request 11, its branch deleted`; no branch of that name is served, its commit only by its SHA |

The slow refs otherwise behave like `main`: the staging ends `ready`.

### Pull requests of `demo/hello`

The fake GitHub serves pull requests of `demo/hello` (`#3` to `#6`, `#9` to `#11`) on GitHub's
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
| `#11` | closed, `merged: true`, its head branch deleted (its page says so) | `pr-deleted` of `demo/hello`, by its SHA (GitHub's `refs/pull/11/head`) | ready at its last head, answering `hello from merged pull request 11, its branch deleted` |

Each of them takes comments as an issue does, by its number: its page
`$SANDCASTLE_GITHUB_URL/demo/hello/pull/<n>` (`SANDCASTLE_PR_PAGE` for `#3`)
shows its head branch, its state, its comments (Sandcastle's replies
included) and the form to post one; `SANDCASTLE_COMMENT` posts on its
number; the delivery of each comment marks the issue as a pull request
(`issue.pull_request`), as GitHub's does. A command there has the PR as
its basis ([below](pulls.md#commands-by-comment-on-pull-requests)).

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

More fixtures name issues in their bodies, as GitHub's closing keywords do,
and the fake's state of an issue or PR can be changed from a shell. PR
numbers are per repository.

| fixture | what it is |
|---|---|
| issue `demo/hello#7` | open; named by `demo/web#1` (head `linked-older`, body `Closes demo/hello#7`) and `demo/web#2` (head `linked-newer`, body `Adds a newer greeting.` then `closes demo/hello#7`), both open |
| issue `demo/hello#8` | open; named only by `demo/web#3` (closed, not merged; head `linked-closed`; `Fixes demo/hello#8`), `demo/web#4` (merged; head `linked-merged`; `Resolves demo/hello#8`) and `demo/web#5` (open, from the fork `demo-fork/web`; head `patch-8`; `Closes demo/hello#8`) |
| PR `demo/hello#9` | open; head `pr-basis`, no body: a PR as a basis |
| PR `demo/hello#10` | open; head `pr-fixes`, body `Fixes #9` |

The heads in `demo/web` and `demo/hello` greet `web from <branch>` and `hello
from <branch>`. The issues and PRs of `demo/hello` and the PRs of the
roots example ([below](#the-roots-example-demoplatform)) take comments.

```sh
curl -s -X POST "$SANDCASTLE_GITHUB_URL/_stand/repos/demo/hello/issues/7/close"    # {"number":7,"state":"closed"}
curl -s -X POST "$SANDCASTLE_GITHUB_URL/_stand/repos/demo/hello/issues/7/reopen"   # {"number":7,"state":"open"}
curl -s -X POST "$SANDCASTLE_GITHUB_URL/_stand/repos/demo/web/issues/2/close"      # a PR, closed not merged: also "merged":false
curl -s -X POST "$SANDCASTLE_GITHUB_URL/_stand/repos/demo/hello/pulls/9/merge"     # {"number":9,"state":"closed","merged":true}
curl -s "$SANDCASTLE_GITHUB_URL/repos/demo/web/pulls?state=open&per_page=2&page=1" # open PRs, newest first; a Link header names the next page
```

Reopening a merged PR, or merging a closed one, answers 422 `{message}`; an
unknown number, or an issue's to `merge`, 404. The state is kept in the fake
GitHub's memory like pushes: a restart returns every issue and PR to its
fixture's. The reads (`GET …/issues/<n>`, `…/pulls/<n>`, the open-PRs
list `GET …/pulls?state=open|closed|all`, `per_page` default 30, at most
100), the pages and the deliveries all show the current state.

### The roots example: `demo/platform`

`demo/platform` is an adopter's infrastructure repository with two long-lived
roots ([docs/roots.md](../docs/roots.md)): `network` (`roots/network`) and
`app` (`roots/app`), whose config entry `depends_on: [network]`. Unlike the
repositories of `repos/`, it is written per stand, as the control repository
is (`platform_repo` of `scripts/stack-lib/roots.sh`, under
`$SANDCASTLE_DATA_DIR/platform`), because each root declares its own
backend: the local one, its state file `network.tfstate` or `app.tfstate` in
`$SANDCASTLE_DATA_DIR/roots-state`, an absolute path outside the data
directory and any run's checkout, so every run of a root plans against the
same state. Each root is one built-in `terraform_data` and its output: a
real plan needs no provider and no cloud. `stack-down` removes the
directory with the stand.

| ref of `demo/platform` | what it is |
|---|---|
| `main` | both roots |
| `network-change` | `main` with `network` changed: the head of `#1` |
| `network-app-change` | `main` with `network` and `app` changed: the head of `#2` |

The stand's config lists `demo/platform` among `repos` and both roots as
`roots`. Once the config is approved, every start opens the two PRs as
`demo-agent` (unless the fake GitHub has them open already), as opened
deliveries to `serve`, waits for each one's roots reply and prints, per PR
(`NETWORK` for `#1`, `BOTH` for `#2`): `SANDCASTLE_ROOTS_<PR>_PAGE`, its
page; `SANDCASTLE_ROOTS_<PR>_APPROVE`, the approver's command approving the
id its reply shows now (read again at every start);
`SANDCASTLE_ROOTS_<PR>_APPLY` and `SANDCASTLE_ROOTS_<PR>_APPLY_COMMENT`, the
approver's CLI command and the comment that apply the plan set its reply
offers (the id of its `sandcastle apply <id>` line, read again at every
start; no plan set exists before the PR is approved and planned, so then both
carry the placeholder `<plan-set-id>` beside a note in `stack.env`: take the
id from the reply once its plan is shown, and put it in place of the
placeholder, as a comment on the PR or in the CLI's command);
`SANDCASTLE_ROOTS_<PR>_PUSH`, the request that pushes
a commit to it, which voids its id; `SANDCASTLE_ROOTS_<PR>_STATUS`, the
approver's CLI command reading its roots (`sandcastle roots
demo/platform#N`, [roots](../docs/roots.md#the-roots-status));
`SANDCASTLE_ROOTS_<PR>_MOVE_BASE` and `SANDCASTLE_ROOTS_<PR>_MOVE_BASE_TO_HEAD`,
the stand's script `base-move` (`base-move commit`, `base-move head <N>`)
that arms the fake GitHub's move of `demo/platform`'s `main` by someone
else, to a new commit or to the PR's current head, made when Sandcastle's
next `updateRefs` of `main` arrives, before it is judged: so the moved base
shows without racing `serve`. The start's step takes the id the reply asks
an approval of now, never a struck-through one; on a PR Sandcastle merged
it pushes nothing and prints only its page and status command. With `SANDCASTLE_UNAPPROVED=1` the
start opens no PR and prints none of these lines: serve selects nothing
until a config is approved, and the first start after the approval opens
them (a PR open already whose reply shows no id, opened while no config was
approved, gets a push from that start, so serve selects its roots). `#1`
selects `network` alone; `#2`
selects both, and its approval plans `network` while `app` waits for
`network`'s apply.

```sh
"$SANDCASTLE_APPROVER_LOGIN"
eval "$SANDCASTLE_ROOTS_BOTH_APPROVE"      # or the page's form: demo-approver, `sandcastle approve <id>`
"$SANDCASTLE_RECONCILE"                     # serve's pass runs at once too: the merge commit, the root run
open "$SANDCASTLE_ROOTS_BOTH_PAGE"          # the one reply: network's plan, its link, app waiting
# the reply offers the plan set: `sandcastle apply <id>` by comment ($SANDCASTLE_ROOTS_BOTH_APPLY_COMMENT) or the CLI
# ($SANDCASTLE_ROOTS_BOTH_APPLY), with the id from the reply (the next start prints them with it)
eval "$SANDCASTLE_ROOTS_NETWORK_PUSH"       # a new head: #1's id is void, its reply shows the new one
eval "$SANDCASTLE_ROOTS_BOTH_STATUS"        # the PR, its id, each root's state, the sets, the merge record
```

What an approver sees on `#2` ([roots](../docs/roots.md#what-an-approver-sees)):
`network` applied, the reply offers `app`'s plan set and strikes
`network`'s through (an apply of it is refused `void_plan_set`); `app`
applied, Sandcastle moves `main` to its merge commit: the PR's page on the
fake GitHub reads merged, the reply says the roots are applied and the PR
merged with the merge commit (its approval paragraph no longer says the
base branch is not moved), and the status command shows `merged: true`
beside GitHub's `merged` and `main`'s tip. With the base move armed before
`app`'s apply (`eval "$SANDCASTLE_ROOTS_BOTH_MOVE_BASE"`), the write is
refused and `main` stays where someone moved it: both roots read
`applied_unmerged`, the reply keeps what was applied on which merge commit,
and a new id is asked for, which the next start prints in its approve
command. Moved to the head instead (`…_MOVE_BASE_TO_HEAD`), the PR reads
merged on GitHub, and approving the new id plans the roots on `main`
itself and records the PR merged there with no write.

The PRs, their comments and pushes live in the fake GitHub's memory: a
restart of it forgets them. The next start opens them again, but `serve`
has their heads recorded already and replies no more: that start waits a
minute for the replies, says so, and prints the lines of the start before.
