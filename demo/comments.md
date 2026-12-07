# Commands by comment on the stand

Commands by comment on issues, walked on the stand ([the stand](README.md)).

## Commands by comment

[Commands by comment](../docs/github.md) on the stand's fake GitHub: the
demo repository `demo/hello` has two issues, `demo/hello#1` and
`demo/hello#2`, whose pages `stack-up` prints (`SANDCASTLE_ISSUE_PAGE`,
`SANDCASTLE_OTHER_ISSUE_PAGE`, `$SANDCASTLE_GITHUB_URL/demo/hello/issues/<n>`),
and the pull requests `#3` to `#6` ([above](README.md#pull-requests-of-demohello)),
whose pages are `$SANDCASTLE_GITHUB_URL/demo/hello/pull/<n>` (`#3`'s
printed as `SANDCASTLE_PR_PAGE`).
A page shows the issue's comments (author, id, body), a form to post one as
a chosen account (and, optionally, at a chosen `created_at`, RFC 3339 UTC:
a comment of an earlier second, [below](#a-late-comment-on-the-stand)), and
the switch of Sandcastle's comment writes.

The accounts, and what a command of each gets:

| Account | `allow` | Permission on `demo/hello` | A `sandcastle list` gets |
|---|---|---|---|
| `demo-agent` | yes | `write` | a reply |
| `demo-approver` | yes | `admin` | a reply |
| `demo-reader` | yes | `read` | nothing (no write access) |
| `demo-outsider` | no | `write` | nothing (not in `allow`) |
| `demo-bot[bot]` (type Bot) | no | `none` | nothing (a bot) |
| `sandcastle-stand[bot]` (type Bot) | no | `none` | nothing: Sandcastle's own bot, the author of its replies, which only Sandcastle posts as (with the App's installation tokens) |

Posting a comment: the page's form (pick the account, write the body,
*Comment*), or `SANDCASTLE_COMMENT`, the script `stack-up` prints, with an
account (`demo-agent`, `demo-outsider`, `demo-approver`, `demo-reader` or
`demo-bot[bot]`), the issue's or PR's number and the body; it prints the
comment's JSON, its `id` among it. `SANDCASTLE_POST_COMMENT` is its first
example written out. The demo bot also posts from the page's form, or with
its token over GitHub's API:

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
GitHub keeps the App's delivery log, each attempt with its outcome, on the
page `$SANDCASTLE_GITHUB_URL/_stand/hook-deliveries` (newest first: id,
guid, time, event, comment, status, redelivery; JSON with `-H 'Accept:
application/json'`): `status_code` 202 for a command, 204 for a comment
ignored (or delivered again), 401 for a bad signature, 502 when the
permission could not be read; `status` is `OK` for a 2xx, else `Invalid
HTTP Response: <code>`, or `failed to connect to host` while `serve` is
down. Its log (`$SANDCASTLE_DATA_DIR/logs/github.log`) has a line for
each attempt, `delivery <guid>: issue_comment created of comment <id>: 202
Accepted` (`failed: failed to connect to host` when nobody answered, `
(redelivery)` after a redelivery's). The delivery is sent after the comment
is stored: the comment's JSON comes back first, and its entry and line a
moment later.

```sh
hooks() { curl -sS -H 'Accept: application/json' "$SANDCASTLE_GITHUB_URL/_stand/hook-deliveries"; }
hooks | jq -c '.[] | {id, guid, comment_id, status, redelivery}'   # the log, newest first
curl -sS -d '' "$SANDCASTLE_GITHUB_URL/_stand/hook-deliveries/<id>/redeliver"   # {"id":…,"guid":…}: sent again exactly as first sent
```

A failed delivery (`serve` down or unreachable, or answering other than
2xx) is redelivered by the next reconciler pass, `serve`'s (at its start,
then every `limits.expiry_interval`) or `sandcastle reconcile`'s: a new
entry of the same guid, `redelivery: true`
([the App](../docs/app.md#failed-deliveries-and-their-redelivery)).

The switch of Sandcastle's comment writes: the page's button (*Refuse* or
*Allow*, under "Sandcastle's comment writes: allowed" or "refused"), or by curl. While refused, the fake GitHub answers the bot's comment
writes 503 and stores nothing; everyone else still posts, and permissions
are still read:

```sh
curl -sS -d refused=true "$SANDCASTLE_GITHUB_URL/_stand/comment-writes"   # {"refused":true}
curl -sS -d refused=false "$SANDCASTLE_GITHUB_URL/_stand/comment-writes"  # {"refused":false}
curl -sS "$SANDCASTLE_GITHUB_URL/_stand/comment-writes"                   # the state
```

The switch of GitHub's API reads works the same way (the page's second
button, under "GitHub's API reads"): while refused, the fake GitHub answers
503 to every API read (the repositories', a permission, `/user`, the code
exchange of a login), so a command's delivery is answered 502
`github_unavailable` and fails; its pages, the comment form, the comment
writes, the deliveries and the App's own routes (the delivery log among
them) still work:

```sh
curl -sS -d refused=true "$SANDCASTLE_GITHUB_URL/_stand/api-reads"    # {"refused":true}
curl -sS -d refused=false "$SANDCASTLE_GITHUB_URL/_stand/api-reads"   # {"refused":false}
```

The fake GitHub keeps each comment's last delivery, the exact bytes it
sent: `GET $SANDCASTLE_GITHUB_URL/_stand/deliveries/<comment id>` (404 when
none was sent), which block 21 below signs and sends again.

### Each criterion on the stand

The walk of commands by comment, `create` and `destroy` included, numbered
by the criteria of milestone 32. It runs on a **freshly started** stand,
started with the short TTL (`limits.ttl` 2m, `limits.expiry_interval`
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
EPIC_ID=… ./scripts/stack-down.sh   # a fresh stand, with the short TTL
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
"$c" 'demo-bot[bot]' 1 'sandcastle list'         # no reply: a bot (as is one from the page)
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

A comment delivered while `serve` itself is down fails (`failed to connect
to host` in the log); `serve`'s start runs a reconciler pass, which
redelivers it, and the comment gets its one reply. 25: the other walks of this document (MCP, REST, the
CLI, approvals, expiry, destroy) are unchanged by commands by comment; each
starts on its own stand, as it says.

### A late comment on the stand

[The newest command wins](../docs/github.md#the-newest-command-wins): a
comment's command is issued at its `created_at`, and one older than the
newest command admitted for its staging is answered `superseded`, nothing
admitted. The page's form posts a comment at a chosen `created_at` (GNU
`date`; on macOS `date -u -v-1M +%Y-%m-%dT%H:%M:%SZ`), with the helpers of
the walk above:

```sh
i=$(post 2 'sandcastle create late'); until_replied 2 "$i"
"$cli" status late | grep '^seq'                 # seq: 1
at=$(date -u -d '-1 min' +%Y-%m-%dT%H:%M:%SZ)
curl -sS -o /dev/null -w '%{http_code}\n' --data-urlencode login=demo-agent \
  --data-urlencode 'body=sandcastle destroy late' --data-urlencode "created_at=$at" \
  "$SANDCASTLE_GITHUB_URL/demo/hello/issues/2"     # 303
old=$(comments 2 | jq -r '[.[] | select(.user.login == "demo-agent")][-1].id')
until_replied 2 "$old"; body 2 "$old"           # this command, issued at $at, is older than the newest command
                                                #   admitted for staging late, …: seq 1 supersedes it, … (`superseded`)
"$cli" status late | grep -E '^(seq|status)'     # seq: 1, not destroyed
"$cli" destroy late && "$cli" wait late          # status: destroyed
```

## Approvals by comment on the stand

The walk of [`approve`, `approve-config` and `unlock` by
comment](../docs/github.md#approvals-and-unlock-by-comment), numbered by the
criteria of milestone 44, with the helpers of [the walk
above](#each-criterion-on-the-stand) (`post`, `body`, `field`,
`until_replied`, `until_shows`, `id`). It runs on a **freshly started**
stand, whose first create waits for the approval of the stack and web's
module. `demo-approver` (an approver, admin of `demo/hello`) and
`demo-agent` (in `allow`, no approver) comment on issue `#2`.

```sh
as() { "$SANDCASTLE_COMMENT" "$1" 2 "$2" | jq -r .id; }   # as <login> <body>: a comment on demo/hello#2, its id

# 11. approve by an allowed non-approver: one reply refusing it, the staging still waits
c=$(post 2 'sandcastle create'); until_shows 2 "$c" awaiting_approval
a11=$(as demo-agent "sandcastle approve $(id hello-2)"); until_replied 2 "$a11"
body 2 "$a11"        # > sandcastle approve <id> / demo-agent is not an approver of this instance (`not_approver`)
"$cli" status hello-2 | grep '^status'            # status: awaiting_approval

# 12, 13. the same by the approver: one reply with the approval; the staging and its create's reply reach ready
a12=$(as demo-approver "sandcastle approve $(id hello-2)"); until_replied 2 "$a12"
body 2 "$a12"        # ```yaml id: <id> / components: … / restarted: [{name: hello-2, seq: 1}] ```
"$cli" wait hello-2 | grep '^status'              # status: ready
until_shows 2 "$c" ready                          # the create's reply moves on to its end

# 14. approve-config by the approver: the pending config becomes current
"$SANDCASTLE_CONFIG_CHANGE" low-stagings && "$SANDCASTLE_RECONCILE"
pending=$("$cli" config | sed -n '/^pending:/,$s/^  id: //p')
a14=$(as demo-approver "sandcastle approve-config $pending"); until_replied 2 "$a14"
body 2 "$a14"        # ```yaml id: <pending> / commit: … ```
"$cli" config | sed -n '/^current:/,/^pending/s/^  id: //p'   # <pending>: current now

# 15. approve-config of the current id over the CLI: already current, nothing changed (exit 1)
"$acli" approve-config "$pending"                 # already_current: <pending> is already the current config: nothing changed
"$SANDCASTLE_CONFIG_CHANGE" && "$SANDCASTLE_RECONCILE" && "$acli" approve-config "$("$cli" config | sed -n '/^pending:/,$s/^  id: //p')"   # the stand's config again

# 16, 17. unlock by comment, on a foreign lock as block 18 above sets it up
state="$SANDCASTLE_DATA_DIR/data/state" lock=0123456789abcdef
foreign() { flock "$state/$1.guard" sh -c 'test -e "$1" || printf "{\"id\": \"%s\", \"holder\": \"%s\"}\n" "$2" "$3" > "$1"' sh "$state/$1.lock" "$lock" me@laptop; }
c=$(post 2 'sandcastle create hello-2'); until_shows 2 "$c" ready
foreign hello-2
u=$(post 2 'sandcastle create hello-2 hello=feature'); until_shows 2 "$u" needs_attention
a16=$(as demo-approver 'sandcastle unlock hello-2 fedcba9876543210'); until_replied 2 "$a16"
body 2 "$a16"        # … waits on the lock 0123456789abcdef (held by me@laptop), not fedcba9876543210 (`wrong_lock`), as "$acli" unlock answers
cat "$state/hello-2.lock"                         # the lock stays
a17=$(as demo-approver "sandcastle unlock hello-2 $lock"); until_replied 2 "$a17"
body 2 "$a17"        # ```yaml name: hello-2 / seq: <n> / lock: {id: 0123456789abcdef, holder: me@laptop} ```
until_shows 2 "$u" ready                          # the update goes on
d=$(post 2 'sandcastle destroy'); until_shows 2 "$d" destroyed
```
