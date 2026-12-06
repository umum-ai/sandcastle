# The GitHub App

Commands by comment (PRD §6.5, §11.2 for comments, §7.5 for publishing
replies): a person with write access to a repository runs `sandcastle status
[name]` or `sandcastle list` from a comment on one of its issues, and
Sandcastle answers with one reply comment in that issue. `create` and
`destroy` by comment, and a reply edited in place, come later (milestone
31, second part). On the stand, GitHub is the fake GitHub
([demo/README.md](../demo/README.md#commands-by-comment)).

## The webhook and its signature

GitHub delivers webhooks to `serve` at `/github/webhook` under its
`public_url`. A delivery is taken only when its `X-Hub-Signature-256` is
`sha256=` followed by exactly 64 hex digits, the HMAC-SHA256 of the exact
bytes received under the instance's webhook secret (the secret area's
`github-webhook-secret`), compared in constant time. A missing or wrong
signature, or an instance without a secret, is refused 401 `{"code":
"unauthorized", "message": …}`, and nothing is recorded. The JSON is read
only after that: the same payload with its whitespace changed is other bytes,
and refused.

## Which comments are commands

A taken delivery is a command only when all of these hold, checked in this
order; any other is ignored (answered 204), nothing recorded and no reply:

1. its event (`X-GitHub-Event`) is `issue_comment` and its `action` is
   `created`: an edit is never a command, whatever it now reads;
2. the comment is on an issue, not a pull request (`issue.pull_request` is
   absent);
3. its `sender` is the comment's author;
4. the author is not of type `Bot` (Sandcastle's own replies included);
5. the first word of the body's first line is `sandcastle` (leading
   whitespace aside);
6. the author is in the current config's `allow`;
7. the author may write to the issue's repository: GitHub's collaborator
   permission (`GET /repos/{owner}/{repo}/collaborators/{user}/permission`,
   read with the bot's token) is `admin` or `write`.

A permission that cannot be read (GitHub fails, does not answer within 10 s
on the clock, or the instance has no bot token) answers the delivery 502
`{"code": "github_unavailable", …}`: nothing is recorded and no reply
follows. A delivery lost so is not delivered again before milestone 34.

## The commands

The issue is the command's basis, `owner/repo#N`. Only the body's first
line counts; its words after `sandcastle`:

- `status [name]`: the reply holds what `get` answers for the staging (the
  result block, links absolute, as REST answers it), or the refusal (`no
  staging hello-1 (not_found)`). Without a name the name is `<repo>-<number>`
  lowercased (`hello-1` for `demo/hello#1`); when that is not a valid name
  (`[a-z][a-z0-9-]*`, 2 to 29 characters) the reply asks for a name.
- `list`: the reply holds what `list` answers (`stagings:` and the live
  stagings).
- anything else is answered with what is wrong, and nothing is admitted: no
  command, `status` with more than one name or an invalid one, `list` with
  an argument, an unknown verb, and `create` and `destroy` (not supported by
  comment yet: the reply says to use MCP, REST or the CLI).

A reply quotes the command (`> sandcastle list`), then the answer as a YAML
block or the reason in a sentence, and ends with the line `<!--
sandcastle-reply: <comment id> -->`.

## Replies and how they are published

A command is answered 202 once its record is written. Each comment gets at
most one reply. The record, `replies/<comment id>` in the Store, is written
before the reply is first attempted, only if absent: the comment's id is
its request id, beside its surface `comment`, the actor, the basis, the
command line, `issued_at`, the reply's body (computed at that moment) and,
once posted, the reply comment's id. The same delivery received again finds
the record and is answered 204, nothing posted.

`serve` posts the reply at once with the bot's token (the secret area's
`github-bot-token`), as the bot account the settings name in `github.bot`
(`<app-slug>[bot]`; the stand's is `sandcastle-stand[bot]`): with the token
and without `github.bot`, `serve` does not start. A reply that could not be posted (GitHub refused it or
did not answer within 10 s, or `serve` stopped) stays owed, and `serve`'s
background work posts it with no new delivery: at `serve`'s start and after
each reconciler pass of its loop (every `limits.expiry_interval`). Before
posting an owed reply the pass lists the issue's comments: a comment by
that bot account (by login; another bot's never counts) ending with the
reply's marker line is recorded as the reply instead of
posting another (a post whose answer was lost). In one `serve`, the first
attempt and the pass never post the same reply at once: each holds the
reply's mark while it posts.

Only `serve` publishes: `sandcastle reconcile` and `converge` have no bot
token and leave owed replies alone. A record is never removed.
