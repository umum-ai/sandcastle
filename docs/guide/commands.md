# Commands and the result format

Every command, from a shell and from a GitHub comment, and the answer they
give. The same operations are MCP tools for agents
([use-sandcastle](../../skills/use-sandcastle/SKILL.md)) and
[REST calls](../rest.md#calls). Who may run what: [security](security.md).

The two ways in are told apart below because their arguments differ: a comment
takes words only, no `--option`, and takes its issue or pull request as the
place the command is about.

## From a shell

Every command takes `--url <url>`, the instance's address; set `SANDCASTLE_URL`
once instead. Log in first; the token is kept in a file only you can read.

```sh
export SANDCASTLE_URL=<url>
sandcastle login                        # opens nothing: prints a URL for your browser
gh auth token | sandcastle login --github-token   # without a browser
```

### Stagings

```sh
sandcastle create <name>                          # every service at its default branch
sandcastle create <name> <service>=<ref>          # one service at a branch or a full commit SHA
sandcastle create <name> <service>=#76            # or at a pull request's head
sandcastle create --basis <owner/repo>#12         # named and composed from an issue or PR
sandcastle wait <name> --timeout 10m
sandcastle status <name>
sandcastle logs <name>
sandcastle list
sandcastle destroy <name>
```

- A name is 2 to 29 characters: a letter, then letters, digits and `-`, all
  lowercase. Creating a name that is live updates it, and its time to live
  starts again.
- `create` and `destroy` answer at once with a handle: `name`, `seq`, the number
  of this command among the staging's, and `request_id`. The work goes on
  behind it; `wait` follows it, for 15 minutes at most at a time.
- `wait` and `logs` read the latest `seq`, or the one of `--seq`.
- With `--basis`, Sandcastle writes one comment on that issue or pull request
  and keeps it up to date, and each service you did not name takes the pull
  request linked to the basis
  ([composition](../github.md#composition-from-a-basis)).
- `--request-id` makes a command safe to send twice: the same id with the same
  command answers the first answer. `create`, `destroy`, `apply` and
  `unlock-root` take it.

### Approvals, for approvers

```sh
sandcastle config                       # the config in effect, and the one waiting
sandcastle approve-config <id>
sandcastle approve <id>                 # infrastructure code, or a pull request's roots
sandcastle unlock <name> <id>           # the id of the lock in `attention`
```

`config` is for everyone logged in. The id of `approve` is in the result's
`approval`, or in the reply on a roots pull request.

### Long-lived roots

```sh
sandcastle roots <owner/repo>#12        # where the pull request's roots stand
sandcastle apply <id>                   # approvers: a plan set the reply shows
sandcastle unlock-root <owner/repo> <root>   # approvers: release a root, or plan a failed one again
sandcastle drift-plan                   # plan every root on its default branch now
sandcastle drift-plan <id> <root>       # what that plan of a root printed
```

### Without an instance

```sh
sandcastle --version
sandcastle create-app --url <url> --name <name> --bootstrap <dir>
sandcastle validate --config <file> --checkout <owner/repo>=<dir>
```

`create-app` creates the instance's GitHub App ([install](install.md));
`--data <dir>` in place of `--bootstrap` writes for the local adapter, and
`--org <login>` gives the App to an organisation. `validate` checks a config
and the code it points to offline; repeat `--checkout` for the stack's
repository and each service that has a `module` ([stack](stack.md)).

The instance itself runs `sandcastle serve --settings <file>` and
`sandcastle reconcile --settings <file>`, and starts its other subcommands
(`converge`, `remove`, `root-run`, `root-apply`, `drift-run`) by itself.
`import` you run only as a staging in `needs_attention` gives it to you
([operations](operations.md)).

### Output and exit codes

Answers are YAML on standard output; refusals and errors go to standard error,
a refusal as `<code>: <message>`
([the codes](../rest.md#errors)).

| Exit code | Meaning |
|---|---|
| 0 | done; for `wait`: the staging is `ready` or `destroyed`; for `validate`: no problems |
| 1 | refused or failed; for `wait`: any other end, its timeout included |
| 2 | the command line is wrong |

More on the client, its tokens and its variables: [the CLI](../cli.md).

## From a comment

Write the command as the first line of a new comment on an issue or a pull
request of a repository the App is installed on. Sandcastle answers with one
comment, and for a `create` or `destroy` edits it until the work ends.

```comment
sandcastle create
sandcastle create <name> <service>=<ref>
sandcastle create <service>=#76
sandcastle status
sandcastle status <name>
sandcastle list
sandcastle destroy
sandcastle destroy <name>
```

Without a name the staging is the issue's or pull request's own,
`<repository>-<number>`: `api-76` on `acme/api#76`. It is bound to that issue
or pull request and destroyed when it closes.

Approvers also have:

```comment
sandcastle approve <id>
sandcastle approve-config <id>
sandcastle apply <id>
sandcastle unlock <name> <id>
sandcastle unlock-root <owner/repo> <root>
```

`approve` and `apply` of a pull request's roots are taken on that pull request
only, `unlock-root` on any pull request of the root's repository.

What differs from the shell:

- there is no `login`, `wait`, `logs`, `config`, `roots`, `drift-plan`,
  `validate` or `create-app`, and no option: the comment's author is who asks,
  and the comment is the basis and the request id;
- `create`, `destroy` and `status` need no name;
- the author needs write access to the repository, and a place in `allow` or
  among the approvers. A comment of anyone else, of a bot, or an edited one is
  ignored with no answer; only an `unlock-root` of someone who may write is
  answered `not_approver`;
- a pull request from a fork runs no command: it is answered `fork_pr`.

The rules in full: [commands by comment](../github.md#which-comments-are-commands).

## The result block

`status`, `wait`, the comment's reply, REST and MCP all show a staging in this
form:

```yaml
version: sandcastle-result/v1
name: api-76
seq: 3
status: ready
superseded_by: null
basis: acme/api#76          # the issue or pull request it is bound to, or null
composition:                # per service, what was asked for and the commit deployed
  api: {requested: '#76', sha: 3f9c…}
  web: {requested: main, sha: 81aa…}
urls: {api: 'https://…', web: 'https://…'}
phases: {resolve: 2, build: 140, iac: 1, apply: 95, migrate: 12, probe: 20}   # seconds
builds:                     # per service, the image or files it runs and the build's output
  api: {digest: 'sha256:…', built: true, from: {name: api-76, seq: 3}, link: 'https://…'}
  web: {digest: 'sha256:…', reference: '…', built: false, from: {name: api-76, seq: 1}, link: 'https://…'}
error: null                 # with `failed`
approval: null              # with `awaiting_approval`
attention: null             # with `needs_attention`
expires_at: 2026-12-07T10:00:00Z
```

`built: false` is a build of an earlier `seq` of the same staging used again;
`reference` is there for asset files only. `list` gives each live staging's
`name`, `seq`, `status`, `approval`, `attention`, `expires_at`, `composition`
and `basis`.

| `status` | Meaning | Next |
|---|---|---|
| `converging` | at work | `wait` again |
| `ready` | deployed, migrated, every probe passed | use `urls` |
| `failed` | a step failed, `error` says which | fix it, `create` the same name again |
| `awaiting_approval` | its infrastructure code is not approved; nothing was built or applied | an approver reads each `diff_url` of `approval.components`, then `sandcastle approve <id>`; the same `seq` goes on |
| `needs_attention` | Sandcastle cannot tell what is true and touched nothing | an approver follows `attention`: [operations](operations.md) |
| `destroyed` | gone | |
| `superseded` | only from `wait`: a newer command took the name | `wait` on `superseded_by` |

`attention.cause` is `lock`, with the `lock`'s `id` and `holder`, or
`outside_state`, with `resources` Sandcastle finds labelled for the staging but
not in its state, each with the `import` command that takes it in.

### A failure

```yaml
error:
  step: migrate
  message: migration job api-migrate-job exited with code 1
  excerpt: "…"              # the end of the tool's output, at most 40 lines and 4 KiB
  links: ['https://…']      # the full output
```

| `step` | What failed |
|---|---|
| `trust` | the stack's or a module's code breaks a rule or cannot be fetched |
| `build` | a service's image or asset build |
| `iac` | getting the OpenTofu or Terraform version the config names, or reading a `read_state` source |
| `apply` | the stack's apply; also an `env_secrets` secret that cannot be read |
| `migrate` | a migration job |
| `probe` | a probe never got the answer it expects; the excerpt shows the last one |
| `destroy` | the teardown; the message names what remains |
| `start` | the run could not be started, or died three times |

`sandcastle logs <name>` shows every step of the run with its time and links.
A ref that does not exist fails nothing: the command is refused at once
(`unresolved_ref`) and no `seq` is made.
