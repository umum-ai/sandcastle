# Security model

Who may do what on an instance, what protects it, and the risks that are
accepted as they are. The mechanisms in detail:
[authentication](../auth.md), [trust](../trust.md),
[the identities on Google Cloud](../gcp.md#the-identities).

## The idea

Sandcastle runs two kinds of code. **Service code** (what your Dockerfiles
build) may come from any branch an allowed account asks for: it runs in builds
and in the staging, with the rights of neither the instance nor its deployer.
**Infrastructure code** (the stack, the modules, the long-lived roots) runs
with rights to create and delete, so it runs only after a human approved
exactly that content.

## Who may do what

An identity is always a GitHub account.

| Account | May |
|---|---|
| in the config's `allow` | create, update, destroy and read stagings; read the configs, a pull request's roots and drift plans, and start a drift plan |
| an approver (`SANDCASTLE_APPROVERS`, set at install) | approve infrastructure code, configs and roots; apply a plan set; unlock a staging's state or a root; clear `needs_attention`. Need not be in `allow`, and then cannot run stagings |
| neither | nothing: no token is issued to it, and its comments are ignored |

- Over MCP, REST and the CLI the caller shows a token of the instance's own,
  issued after GitHub said which account asks. A GitHub token is never accepted
  as one; given once to `login --github-token`, it is not stored.
- By comment the author is who asks, from a delivery signed with the webhook
  secret. The author also needs write access to the repository. Bots' comments,
  edited comments and pull requests from forks run nothing.
- Approvals, `apply` and `unlock` are no MCP tools: an agent cannot approve by
  a tool call. An agent that holds an approver's GitHub credentials still can,
  over REST: give agents accounts of their own, outside the approvers.
- Whoever can set the environment of `serve` chooses the approvers, so that is
  as strong as an approval.

## Approvals and trust

- The unit of trust is the stack, or a service's module, with every module it
  calls and its provider lock. Any changed byte needs a new approval, even on
  the default branch. One approval covers every staging using that content.
- A module may come only from the same repository, or from a repository of the
  config's `repos` pinned to a full commit SHA.
- The config works the same way: a change in the control repository is pending
  until `sandcastle approve-config <id>`.
- A roots pull request needs an approval of its head on its base, and a second
  command, `apply`, of the plans it shows. A push or a moved base voids the
  approval. Exactly the saved plans are applied.

An approval of a stack is an approval to run it with the deployer's rights and
the secrets the config gives it. Read each `diff_url` before you approve.

## The identities

On Google Cloud `bootstrap/gcp` makes five service accounts:

| Identity | Runs | Can | Cannot |
|---|---|---|---|
| service | `serve` and the reconciler | act as the GitHub App, start the runs, write every record | touch a staging's resources |
| deployer | the stagings' runs | deploy Cloud Run services, write the stagings' state, submit builds, read the listed `env_secrets` | approve, read the App's key, change the instance's own services and jobs, reach a root's state |
| builder | Cloud Build | push images, read the listed `build_secrets` | anything else |
| runtime | the stagings' services | nothing, until you grant it something | deploy |
| roots | the plans and applies of long-lived roots | read and write the states listed in `root_states`, and what you grant it | approve, read the App's key, reach the stagings' states |

What your stack needs beyond that you grant to the deployer yourself, and what
your roots manage to the roots identity: that is what approved code can do at
worst. The deployer may also read all the instance's records, saved plans of
roots among them.

**The local adapter has no such walls.** Applies and root runs are processes of
the host and user that run `serve`, with that user's files; builds, migrations
and stagings run in that host's Docker. Run it on a machine of its own, for people you trust with that
machine.

## Secrets

- A config holds names of secrets, never values, and reaches only those the
  instance's owner listed ([configuration](configuration.md)).
- An `env_secrets` value goes only into the environment of the IaC process, for
  that run. Sandcastle writes it into no record, bundle or answer. It is in the
  staging's state if the stack puts it there.
- A `build_secrets` value reaches the build as a BuildKit secret, never as an
  argument or in the image, unless the Dockerfile copies it there.
- The App's key, its client and webhook secrets and the key that signs tokens
  are in Secret Manager, or in the local adapter's data directory, in files of
  their owner alone. On Google Cloud they also pass through the bootstrap: **its
  state and its variables file hold them in clear**, so keep both as private as
  the secrets.
- Links to full output (`/logs/…`) open for anyone who has the link: they cannot
  be guessed, and show one output each. A [link
  password](../auth.md#the-link-password), off by default, closes them all: a
  link then asks for it and opens with nothing else. How to
  [set one](#the-link-password).
- On the repository, a roots pull request's reply shows the end of each plan
  and apply to everyone who reads the repository.

### The link password

One password for every link of the instance, the old ones too: the browser asks
for it, under any user name. Agents and scripts that open links need it as well.
Answers never show it.

| | On Google Cloud | On the local adapter |
|---|---|---|
| set it | `link_password = "<password>"` in `bootstrap/gcp/instance.auto.tfvars`, then `tofu -chdir=bootstrap/gcp apply` | write it to the file `link-password` of the data directory, which only its owner may read, then restart `serve` |
| change it | change the line, then apply | change the file, then restart `serve` |
| take it away | remove the line, then apply | remove the file, then restart `serve` |

An apply makes the running service anew with what you set: nothing else is to be
restarted. Keep the line in the file: an apply without it takes the password
away. An empty password is refused. As the App's secrets, it is in Secret
Manager, and **the bootstrap's state and its variables file hold it in clear**.

## Accepted risks

Known, and left as they are in this version. Weigh them before you install.

**Tokens**

- Access tokens are signed with one symmetric key (HS256) and live one hour.
  The key is not rotated.
- A single token cannot be revoked. Access ends when the account leaves `allow`
  and the approvers: `allow` is read on every call, so from the moment the new
  config is approved; the approvers at the next start of `serve`.
- A refresh token lives 30 days and works once. Presenting a used one again is
  refused, but does not revoke the tokens that came after it: if one was
  stolen and used first, its owner's login fails and the thief's goes on.
- A browser client may name itself by the URL of a metadata document, which
  `serve` fetches: `https` only, unless the settings allow `http`. It follows no
  redirect and reads 64 KiB at most, but does not refuse an address of a
  private network: anyone who can reach `/authorize` can make `serve` send such
  a GET. Keep nothing that a plain GET changes within its reach.

**Approvals**

- Trust is never revoked. Content approved once may run again at any time, also
  after a newer version was approved. To retire it, change what it can do: the
  deployer's grants, or the secrets.

**What others see**

- Treat the values of `env` and everything the IaC prints as visible to every
  account in `allow`: a failure's excerpt, the events and their links show the
  tool's output as it is, with no masking.
- Sandcastle itself never shows a value of `env_secrets`, but does not search
  the tool's output for it either. Declare such a variable `sensitive = true`
  in the stack, or OpenTofu may print it in a plan.
- On the local adapter a build secret printed literally is cut out of the
  build's output; on Google Cloud the output is Cloud Build's own.

- The link password is one for everybody who opens links, and nothing limits
  guesses at it: take a long random one. Without one, a link is open to whoever
  has it.

**Google Cloud**

- The state of `bootstrap/gcp` and its variables file hold the App's secrets, the
  key that signs tokens (the state alone) and the link password in clear: whoever
  reads them has them.
- A run's read-only GitHub token is in its Cloud Run execution's environment.
  Whoever may read the project's executions, the stagings' deployer and so any
  approved stack included, may read it for the hour it lives. It reads the
  contents of the config's repositories (a root run's: of the pull request's
  repository; a drift run's: one token for each repository with roots), and
  writes nothing.
- Sandcastle runs a migration job only after it checked that the job carries
  the staging's and the instance's labels, but Cloud Run cannot be told to
  start a job only if it is still the one that was checked. Whoever may change
  the project's Cloud Run jobs, the stagings' deployer and so any approved
  stack included, may put another job in its place in the moment of the start,
  and that one runs, once. Sandcastle reads the job again right after the
  start: if it changed, the migration fails once that run ended, and its
  output is not shown. Labels changed and put back before that read are not
  seen: the run counts, and its output is shown. Nor is a change told of when
  Sandcastle's own run was killed before it recorded that failure: the next
  one checks the job again and runs it anew.
- `serve` is reachable from the internet: it checks the callers itself, as
  above.

**The local adapter**

- A root run is a process of `serve`'s host and user. It is given no secret of
  Sandcastle, but nothing stops approved code from reading that user's files,
  the instance's secrets among them.

## If something leaked

An account has access while `allow` or the approvers name it, so a leaked token
is stopped by **shutting the account out of both**:

1. If it is an approver, take it out of the approvers first (name another if it
   is the only one): on Google Cloud the variable `approvers` and
   `tofu -chdir=bootstrap/gcp apply`, on the local adapter
   `SANDCASTLE_APPROVERS` and a restart of `serve`. Until then the token can
   still approve, also from outside `allow`.
2. Take it out of `allow`, and have another approver approve that config.

| What | Do |
|---|---|
| an access token | shut the account out, as above; an hour later the token is dead and the account may come back to both |
| a refresh token | the same, but keep the account out of both for the token's 30 days: it works again once the account is back in either, and a new signing key does not end it |
| the key that signs tokens | replace it and restart `serve`: every access token ends |
| the App's private key | make a new one in the App's settings on GitHub, put it in its place, delete the old one, restart `serve` |
| a link to full output | [set a link password](#the-link-password): the leaked link then asks for it too |
| the link password | [change it](#the-link-password): the old one opens nothing once the service runs anew |
| a secret of `env_secrets` | replace its value; the next run reads the new one |
