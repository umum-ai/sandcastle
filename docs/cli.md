# The CLI

`sandcastle login` uses the instance's OAuth endpoints. Staging, config and
root commands use [REST](rest.md) under `/v1` with the same authorization,
answers and refusals as direct calls. Two client commands work without an
instance. [`create-app`](#create-app) registers a GitHub App and
[`validate`](#validate) checks local files offline.

A `ref` of `create` is a branch, a commit SHA or `#N`, the head of a pull
request in the service's repository
([GitHub](github.md#pull-request-refs)): `sandcastle create demo hello=#3`
(the shell takes a word starting with `#` as a comment only at a word's
start, so `hello=#3` needs no quotes); a fork's PR is refused `fork_pr`, a
number of no PR `unresolved_ref`. `status` prints the ref as
`requested: '#3'`, YAML quoting a value that starts with `#`.
`sandcastle --version` prints the binary's version, as `GET /v1/health` names
the instance's.
A POST with no body (`approve`, `apply`, `unlock`, `approve-config`) carries
`Content-Length: 0`: a front that requires a length, as Google's before
Cloud Run, answers one with none `411` before the instance sees it.

| Command | REST call | Prints |
|---|---|---|
| `login [--github-token]` | `/authorize`, `POST /oauth/token` | `logged in to <instance URL>` |
| `create [name] [svc=ref …] [--basis owner/repo#N] [--request-id ID]` (the name optional only with `--basis`; then a first word with `=` is a ref: `sandcastle create --basis demo/hello#3 web=main`) | `POST /v1/stagings` (`basis` in the body) | the handle |
| `destroy <name> [--basis owner/repo#N] [--request-id ID]` | `DELETE /v1/stagings/{name}?basis=…` | the handle |
| `status <name>` | `GET /v1/stagings/{name}` | the result block of the latest seq |
| `wait <name> [--seq N] [--timeout D]` | `GET /v1/stagings/{name}/wait` | the result block |
| `logs <name> [--seq N]` | `GET /v1/stagings/{name}/logs` | `{name, seq, events}`, with the links to full output |
| `list` | `GET /v1/stagings` | the live stagings, each with its composition and `basis` (or null) |
| `approve <id>` | `POST /v1/approvals/{id}` | what was approved and restarted; of a PR's root approval id, `{id, basis, head, base, base_sha, roots, by}` ([roots](roots.md#approval)) (approvers only; refused `not_approver`, `void_approval` as REST refuses them) |
| `apply <id> [--request-id ID]` | `POST /v1/plan-sets/{id}/apply` | `{id, basis, roots, by}`: the plan set of a PR's roots applied ([root applies](root-applies.md#apply)) (approvers only; refused `not_approver`, `unknown_plan_set`, `void_plan_set`, `nothing_to_apply`, `plan_set_applied`, `root_held` as REST refuses them) |
| `roots <owner/repo#N>` | `GET /v1/roots/{owner}/{repo}/{number}` | the PR's roots: its approval id and whether it is approved, each selected root's state in `depends_on` order with the PR holding it and the PR it waits for ([root locks](root-locks.md)), its plan sets (the void ones as void), Sandcastle's merge record and GitHub's `merged` and base tip ([roots](roots.md#the-roots-status)) (approvers and accounts of `allow`; refused as REST refuses it) |
| `unlock-root <owner/repo> <root> [--request-id ID]` | `POST /v1/root-locks/{owner}/{repo}/{root}/unlock` | `{repo, root, pr, set, by, at, replanned, approval}`: the hold of a long-lived root released ([root locks](root-locks.md#unlock)) (approvers only; refused `not_approver`, `root_not_held`, `root_applying` as REST refuses them; the same `--request-id` again answers the same) |
| `drift-plan` | `POST /v1/drift-plans` | `{run, running, roots, skipped}`: every root planned on its default branch now ([root drift](root-drift.md#the-daily-drift-plan)) (approvers and accounts of `allow`) |
| `drift-plan <run> <root>` | `GET /v1/drift-plans/{run}/{root}` | `{run, root, repo, commit, at, state, output}`: a root's output in that run, as the drift issue links it (accounts of `allow`) |
| `unlock <name> <lock>` | `POST /v1/stagings/{name}/unlock/{lock}` | `{name, seq, lock: {id, holder}}`: the seq that goes on and the lock released (approvers only) |
| `config` | `GET /v1/config` | `{current, pending}`: the current config's `{id, commit}` (null while nothing is approved), the pending one's `{id, commit, link, problems}` (null when there is none; `problems`: `validate`'s and, when none, the reach problems `env_secrets.<VAR>: <why>`, `build_secrets.<id>: <why>` and `read_state: <why, naming the source>`, judged again by every pass) |
| `approve-config <id>` | `POST /v1/config/{id}` | the config made current, `{id, commit}` (approvers only) |

- The CLI sends `--request-id` as [`Idempotency-Key`](rest.md#requests-and-idempotency).
  When the same account retries the same command with that key, the
  instance returns the first answer without admitting another command.
- Without `--seq`, `wait` and `logs` read the staging's latest block once
  (`GET /v1/stagings/{name}`)
  and use its seq. `--timeout` is a duration (`90s`, `10m`), at most `15m`,
  the default; the instance waits it on its clock and answers the block,
  terminal or current, or `superseded` at once.
- `logs` prints the events as REST answers them: the steps (`iac` among
  them, where the IaC binary is resolved), the IaC binary's
  `iac_downloaded` or `iac_reused`, and each start's `execution_started`,
  followed by `dead_holder` or `lost_start` for one that died, and an
  expired staging's destroy its `expired` ([rest](rest.md#calls)).

## Output and exit codes

- The CLI prints the JSON response as YAML on standard output, keeping
  the instance's field order. In a `sandcastle-result/v1` block, `basis`
  names the issue or pull request the staging was created with (by comment
  or `--basis`, e.g. `demo/hello#3`), or is null. Each reported build has
  a `builds.<service>.digest`. There is no top-level `digest`.
- A refusal prints `<code>: <message>` (REST's code and message, any code of
  [REST's table](rest.md#errors), or the OAuth error and its description for `login` and
  a renewal) on standard error and exits 1; so does anything else that
  fails, said plainly: no instance, an instance URL refused, an instance
  not reached, a redirect, no token, an expired token that cannot be
  renewed. `wait` prints the block and exits 0 only on `ready` or
  `destroyed`, 1 on any other ending (the timeout, `failed`,
  `awaiting_approval`, `needs_attention`, `superseded`). A usage error exits
  2. A staging's name `.` or `..`, which the URL would drop from the route,
  is refused as REST refuses a
  segment starting with `.` (`invalid_path`), before a request is sent.

## `needs_attention` and `unlock`

- `status`, `wait` and `list` print `attention` as REST answers it, of
  either cause: `lock`, or `outside_state` with its `resources` (`name`,
  `id`, `import`, on gcp also `delete`) and `message`; `wait` ends at once on `needs_attention`.
  The `import` given reads the bundle's shared states (`read_state`) with
  the operator's credentials before it runs the IaC, and stops naming a
  source it cannot read ([bundles](bundles.md#the-shared-states)).
- `unlock <name> <lock>` takes the lock id as the result block's
  `attention.lock.id` shows it, and works for approvers, `allow`
  or not. A refusal prints its code and message on standard error and exits
  1, changing nothing: `not_approver`, `not_found`, `not_waiting_on_lock`,
  `wrong_lock` or `stale_lock` ([REST's table](rest.md#errors)). A `create` or
  `destroy` of a staging in `needs_attention` from an account that is no
  approver is refused `approver_required` the same way, naming the cause
  as recorded. An approver can resume the same seq with `unlock` only if
  the [lock](bundles.md#the-state-lock) still matches, including its
  generation. To recover resources outside the state, supply each
  resource address in the printed `import` command or remove the resource.
  An approver also in `allow` can then issue a new `create` or `destroy`.

## `config` and `approve-config`

- `config` works for any account logged in (in `allow`, or an approver) and
  `approve-config <id>` for approvers, `allow` or not; both work while no
  config is approved, when every staging command is refused (`no_config: no
  config is approved yet: …`, exit 1). The id is the pending config's as
  `config` prints it. A refused `approve-config` prints its code and message
  on standard error and exits 1, changing nothing: `not_approver`,
  `config_problems` (each problem named, a secret out of reach included:
approval judges reach anew), `stale_config` (pending once, no
  longer), `already_current` (the id of the config current now: `<id> is
  already the current config: nothing changed`) or `unknown_config` (never
  pending). An approved config applies
  from the instance's next call.

## The instance and its requests (`--url`, `SANDCASTLE_URL`, `Sandcastle-Surface`)

- The instance is `--url`, else `SANDCASTLE_URL`, else the CLI says so. It
  is `https`, or plain `http` to a loopback address only (`127.0.0.0/8`,
  `[::1]`; not the name `localhost`), with no query, fragment or user;
  anything else is refused before a request is sent. It may carry a path
  prefix: every endpoint is under it (`<URL>/v1/…`, `<URL>/oauth/token`,
  `<URL>/authorize`), and tokens are kept by the whole URL (normalized:
  without a trailing `/`). The CLI follows no redirect (a 3xx is said, with
  its `Location`, and fails) and uses no proxy: a token, code or refresh
  token goes to the instance only.
- Every request of the CLI (REST and `/oauth/token`) carries
  `Sandcastle-Surface: cli`, and a REST command so marked records the surface `cli` in its receipt; a REST call
  without it records `api`. The mark is attribution, not authority:
  anyone may send it.

## `login`

- `login --github-token` reads a GitHub token from standard input (never
  an argument), exchanges it at `POST /oauth/token` ([RFC 8693](auth.md#token-exchange)) and stores
  only the Sandcastle access token. `login` without it runs the browser
  flow as the built-in client `sandcastle-cli`: it listens on
  `127.0.0.1` on a port the system chooses, prints the authorization URL
  (`<URL>/authorize?…`, PKCE S256, a state of its own; it opens no browser)
  and waits; the redirect to `http://127.0.0.1:<port>/callback` with its
  state brings the code, which it redeems with the same redirect URI and
  verifier for an access and a refresh token. An OAuth error (an account
  neither in `allow` nor an approver, or a token GitHub refuses at the exchange, a decline at
  Sandcastle or at GitHub, a GitHub failure: GitHub refusing the code
  exchange or the account's read, or not answering either within 10 s on
  the instance's clock, gives
  `temporarily_unavailable: GitHub did not tell the account`) ends `login` with that error
  and stores nothing; the redirect's page in the browser shows the same
  error (`Sandcastle: the login failed: <code>: <description>`), sent
  before the command exits. No GitHub token, code or refresh token is printed.
- The built-in client `sandcastle-cli` that `login` runs as, and its
  redirect rule: [authentication](auth.md#the-built-in-client-sandcastle-cli).

## The token store (`SANDCASTLE_TOKEN_DIR`, `SANDCASTLE_TOKEN`)

- The token store: `SANDCASTLE_TOKEN_DIR`, else
  `$XDG_CONFIG_HOME/sandcastle/tokens`, else
  `$HOME/.config/sandcastle/tokens` (made `0700`). One file per instance
  URL, `<SHA-256 of the URL, hex>.json`, mode `0600`, replaced whole on
  each write: `{"url", "access_token", "expires_at", "refresh_token"}`
  (`expires_at` in seconds since the epoch on the CLI's clock; no
  `refresh_token` after a token exchange). A command uses
  `SANDCASTLE_TOKEN` when it is set and not empty, else the stored access
  token; with a refresh token stored, one that expires within 60 s is
  first renewed with it (`grant_type=refresh_token`, client
  `sandcastle-cli`) and the rotated pair is stored; without one, the token
  is used until it expires. Once it has expired without a refresh token,
  or when the instance refuses the refresh token, the command says to run `sandcastle login` again
  and fails. Without a token it says `no token for <URL>: run `sandcastle
  login --url <URL>` (or set SANDCASTLE_TOKEN)`. Where `SANDCASTLE_LOGIN` is
  set (the stand's CLI wrappers set it to their own login script), both
  messages name it instead: `run `<SANDCASTLE_LOGIN>``. To make the stored access token look expired, set its
  `expires_at` to 0:
  `sed -i 's/"expires_at":[0-9]*/"expires_at":0/' "$SANDCASTLE_TOKEN_DIR"/*.json`
  (sed keeps the file's mode).

## `create-app`

`sandcastle create-app --url <instance URL> --name <name> [--org <login>]
(--bootstrap <dir> | --data <dir>) [--github-api URL] [--github-web URL]`
creates the GitHub App of an instance by GitHub's manifest flow
([what it asks and where the values go](app.md#creating-the-app)). It calls
no instance, which need not exist yet, and takes no token.

- It prints the address of a page it serves on `127.0.0.1`, on a port the
  system chooses and at a path of its own, and opens no browser. The person
  opens it in a browser signed in to GitHub, goes on to GitHub, may change
  the App's name there, and confirms; GitHub sends the browser back to the
  command, which takes the App's values and writes them. It prints the App's
  slug and bot, each file written and the page that installs the App, and
  no code, key or secret.
- `--url` is the instance's `public_url`: `https`, or `http` to a loopback
  address, as are `--github-api` (`https://api.github.com`, the settings'
  `github.url`) and `--github-web` (`https://github.com`, `github.web`).
- `--org` makes an organisation the App's owner, else it is the account
  signed in. The App is private: it is installed on its owner's
  repositories alone.
- Refused before GitHub is asked for anything: a file already at the
  destination, a destination that takes no file, a URL or a login that is
  none.
- After that the App may exist and its values be lost, GitHub giving them
  once, so each failure names its cause, the page where the App is deleted
  and the way on, which is the command again: no browser back within an
  hour, GitHub's limit; a return with another `state`, whose code is not
  exchanged, or without a code; a code GitHub refuses (404, 422: used,
  expired or unknown); no answer of GitHub within 10 s; an answer without
  one of the values; a file that appeared meanwhile, which is kept. No file
  of that run stays.

The command on the stand: [demo/app.md](../demo/app.md#creating-an-app).

## On the stand

Each command on the stand:
[demo/rest-cli.md](../demo/rest-cli.md#the-cli-on-the-stand); `unlock`:
[a foreign lock on the stand](../demo/locks.md#a-foreign-lock-on-the-stand).

## `validate`

`sandcastle validate --config <file> --checkout <owner>/<repo>=<dir> …`
checks a config and the code a create would trust, with no instance, token,
network or Store. Pass the control repository's [project config](architecture.md#the-config)
to `--config`. The local instance settings belong to `serve --settings`.
`--checkout` is repeated: a local checkout of the stack's repository, and of
each repository of a service that has a `module`; no other is asked for
(one given for another repository is not read).

It checks, as a config's approval and a create's step `trust` would
([trust](trust.md#checking-offline-sandcastle-validate)), reading the files
the config's binary reads ([trust](trust.md#the-files-each-binary-reads)):
`--config` naming `iac: {binary: terraform, …}` checks the `.tf…` files
Terraform reads (a `.tf` beside its `.tofu` counterpart included, a `.tofu…`
file not at all), else OpenTofu's:

- the config: that it parses (when it does not, that is the only problem,
  as nothing else can be checked), each check `Config::from_yaml` makes
  (the stack's and every service's repository listed in `repos`, an asset
  build's target, each `env_secrets` variable (`TF_VAR_<name>`, the name a letter or
  `_` then letters, digits, `_` and `-`, or a provider credential of the closed
  list) and secret name, a variable also in `env`; each `build_secrets` id
  and source, and each service's `build.secrets` id one `build_secrets`
  maps; each `read_state` source's form, `gs://<bucket>/<prefix>` or an
  absolute path, and no source listed twice);
  whether the instance reaches a secret or a shared state is no check of
  `validate`, which is offline;
- the trust rules, with the code a create runs at `trust`, on the stack's
  entry directory with its closure and on each service's module directory
  with its closure; a remote module's source is checked (its form, host,
  listed repository and full-commit pin), its content is not fetched;
- the stack contract requires declarations of the variables `name`, `images`,
  `assets`, `refs` and the output `sandcastle` in the files the closure
  reads in the stack's entry directory (under OpenTofu `.tf`, `.tofu`,
  `.tf.json`, `.tofu.json`, a `.tofu` file shadowing its `.tf`; under
  Terraform `.tf` and `.tf.json`; HCL or JSON form; an override file
  declares nothing, as in both binaries).

The problems, in this order:

1. the config's, each after the config file's name as given
   (`<file>: repos does not list demo/infra (the stack's): …`), and a
   `--checkout` not of the form `<owner>/<repo>=<dir>`;
2. the trust check's, in a create's order: the services' names, then the
   stack's closure, then each service's module by service name; within a
   component, in the order the closure is read (its files by name, a
   reached module's after its caller's). A module call only Terraform reads
   (in a `.tf` beside a `.tofu` that lacks it) whose directory is missing is
   a problem under a Terraform config and none under an OpenTofu one. A missing checkout (`no checkout of
   demo/web, the service web's repository: give --checkout
   demo/web=<directory>`, once per repository) or one that is no directory
   takes the place of the component it would hold;
3. the stack contract's, each naming the entry directory and the missing
   declaration (`stack: the stack's directory declares no output
   "sandcastle", which the stack contract needs`).

A trust refusal has the text a create of the same content gets at `trust`
(a service's after `the service <name> (<repo>): `); one whose subject is
written in the config (a service's name, the stack's directory, a module
path) is shown after the config file's name. Within a component every
refused `module` call is reported, a file that does not parse is one
problem and the directory's other files are still read, and a problem of one
component does not stop the next; a create still fails at `trust` on the
first of them.

Output: on a clean input, standard output says what was checked and `no
problems`, exit 0:

```text
checked the config sandcastle.yaml
checked the stack demo/infra, directory stack: its closure and the stack contract
checked the service web's module demo/web, directory deploy: its closure
no problems
```

With problems, standard error has each after `- ` (its further lines, a
parser's diagnostic, indented by two spaces), then `<n> problems in <file>
and its checkouts`, exit 1. A usage error exits 2.

On the stand:
[demo/validate.md](../demo/validate.md#validate-on-the-stand).
