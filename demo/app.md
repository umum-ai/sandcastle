# The GitHub App on the stand

The App authenticating as itself, failed deliveries and their redelivery,
the newest command winning, replies published by `serve` and `sandcastle
reconcile`, compare links, a pull request without its branch, `login` on
GitHub's failure and the MCP skills, walked on the stand ([the
stand](README.md)); and [an App created](#creating-an-app) on its fake GitHub.

## The GitHub App on the stand

The walk of milestone 45, numbered by its criteria: [the App's
credentials](../docs/app.md#the-apps-credentials), [failed deliveries and
their redelivery](../docs/app.md#failed-deliveries-and-their-redelivery),
[replies and how they are
published](../docs/app.md#replies-and-how-they-are-published), [the newest
command wins](../docs/github.md#the-newest-command-wins), [compare
links](../docs/trust.md), [`#<PR>` refs](../docs/github.md#pull-request-refs)
and [the skills of the MCP
server](../docs/architecture.md#the-skills-of-the-mcp-server). It runs on a
**freshly started** stand, started as the walks start it (the product's
`limits.ttl` and `limits.expiry_interval`, `limits.stagings` 3), in bash from the repository's root, blocks in order: block 14 comes
first, on the fresh stand's one approval wait (the stack and web's module),
and leaves both trusted. Each staging is destroyed before the next block
needs its slot. The `/_stand` pages it reads and switches are those of
[the stand](README.md#the-stand-stack-up-and-stack-down); each has its page in a
browser too.

```sh
EPIC_ID=… ./scripts/stack-down.sh   # a fresh stand
eval "$(EPIC_ID=… env SANDCASTLE_STAGINGS=3 ./scripts/stack-up.sh)"
unset SANDCASTLE_TOKEN
root=$PWD cli="$SANDCASTLE_CLI" acli="$SANDCASTLE_APPROVER_CLI" gh="$SANDCASTLE_GITHUB_URL"
printf %s "$SANDCASTLE_GITHUB_TOKEN" | "$cli" login --github-token
"$SANDCASTLE_APPROVER_LOGIN"
posted() { "$SANDCASTLE_COMMENT" demo-agent "$1" "$2"; }   # posted <issue> <body>: demo-agent's comment on demo/hello#<issue> through the API, its JSON as created
post() { posted "$1" "$2" | jq -r .id; }   # post <issue> <body>: the same, its id
comments() { curl -sS "$gh/repos/demo/hello/issues/$1/comments?per_page=100" -H "Authorization: Bearer $SANDCASTLE_GITHUB_TOKEN"; }
created() { comments "$1" | jq -r --argjson c "$2" '.[] | select(.id == $c) | .created_at'; }   # created <issue> <comment id>: its created_at
same_second() {   # same_second <issue> <lower id> <higher id> <T>: both comments stored at <T>, in that id order; fails otherwise
  local lo hi; lo=$(created "$1" "$2"); hi=$(created "$1" "$3")
  [ -n "$4" ] && [ "$lo" = "$4" ] && [ "$hi" = "$4" ] && [ "$2" -lt "$3" ] && echo same ||
    { echo "not one second: $2 at '$lo', $3 at '$hi', expected '$4' and $2 < $3" >&2; return 1; }
}
post_at() {   # post_at <issue> <created_at> <body>: demo-agent's comment from the page's form, created at that second; its id
  curl -sS -o /dev/null --data-urlencode login=demo-agent --data-urlencode "body=$3" \
    --data-urlencode "created_at=$2" "$gh/demo/hello/issues/$1"
  comments "$1" | jq -r '[.[] | select(.user.login == "demo-agent")][-1].id'
}
replies() { comments "$1" | jq -c --arg m "<!-- sandcastle-reply: $2 -->" '[.[] | select(.user.login == "sandcastle-stand[bot]" and (.body | endswith($m)))]'; }
rid() { replies "$1" "$2" | jq -r 'if length == 1 then .[0].id else error("\(length) replies") end'; }   # the id of its one reply
body() { replies "$1" "$2" | jq -r '.[0].body'; }
field() { body "$1" "$2" | sed -n "s/^$3: //p" | head -1; }
until_replied() { until [ "$(replies "$1" "$2" | jq length)" = 1 ]; do sleep 1; done; }
until_shows() { local n=0; until [ "$(field "$1" "$2" status)" = "$3" ]; do [ $((n += 2)) -le 150 ] || { echo "the reply to $2 shows $(field "$1" "$2" status), not $3" >&2; return 1; }; "$SANDCASTLE_RECONCILE" >/dev/null; sleep 2; done; }   # a pass by hand edits the reply
pinned() { grep -A2 '^  hello:$'; }   # hello's composition in a block: requested and sha
id() { "$cli" status "$1" | sed -n 's/^  id: //p'; }   # the approval id a staging waits on
gone() { "$cli" destroy "$1" >/dev/null && "$cli" wait "$1" | grep '^status'; }   # gone <name>: status: destroyed
hooks() { curl -sS -H 'Accept: application/json' "$gh/_stand/hook-deliveries"; }
tries() { hooks | jq -c --argjson c "$1" '[.[] | select(.comment_id == $c) | {id, guid, status, status_code, redelivery}] | reverse'; }   # tries <comment id>: its delivery's attempts, oldest first
until_tried() { until [ "$(tries "$1" | jq length)" -gt "${2:-0}" ]; do sleep 1; done; }   # until_tried <comment id> [n]: more than n attempts logged
until_taken() { until [ "$(tries "$1" | jq -r '.[0].status_code // empty')" = 202 ]; do sleep 1; done; }   # serve took it: its record is written
toks() { curl -sS -H 'Accept: application/json' "$gh/_stand/tokens"; }
reads() { curl -sS -d "refused=$1" "$gh/_stand/api-reads"; echo; }        # reads true|false: GitHub's API reads refused, or served
writes() { curl -sS -d "refused=$1" "$gh/_stand/comment-writes"; echo; }  # writes true|false: Sandcastle's comment writes refused, or allowed
serve_stop() { kill "$(cut -d' ' -f1 "$SANDCASTLE_DATA_DIR/serve.id")"; while curl -s -o /dev/null "$SANDCASTLE_HEALTH_URL"; do sleep 0.2; done; }
serve_start() { (cd "$root" && EPIC_ID=$SANDCASTLE_EPIC_ID env SANDCASTLE_STAGINGS=3 ./scripts/stack-up.sh >/dev/null); }
auth() { printf 'Authorization: Bearer %s' "$("$SANDCASTLE_EXCHANGE" "$SANDCASTLE_GITHUB_TOKEN")"; }
rest() { curl -sS "$SANDCASTLE_REST_URL$1" -H "$(auth)"; }
rpc() {   # rpc <method> <params JSON> [<Mcp-Name>]: the JSON-RPC answer of /mcp, as demo-agent (a stateless MCP 2026-07-28 client)
  local meta='{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientInfo":{"name":"walk","version":"0"},"io.modelcontextprotocol/clientCapabilities":{}}'
  curl -sS "$SANDCASTLE_MCP_URL" -H "$(auth)" -H 'Content-Type: application/json' \
    -H 'Accept: application/json, text/event-stream' -H 'Mcp-Protocol-Version: 2026-07-28' \
    -H "Mcp-Method: $1" ${3:+-H "Mcp-Name: $3"} \
    -d "$(jq -cn --arg m "$1" --argjson p "$2" --argjson meta "$meta" '{jsonrpc: "2.0", id: 1, method: $m, params: ($p + {_meta: $meta})}')" |
    grep -o '{.*}' | tail -1   # the JSON, whether answered as JSON or as an event stream
}
```

### Installation tokens, and a create awaiting approval (1, 14)

A create by comment on the fresh stand waits for the approval of the stack
and web's module. Its reply was written with an installation token:
`/_stand/tokens` names each token by a number (never the token itself), its
issue and expiry times, and the requests made with it. The renewal of a
token (once less than five minutes of it are left, a reply after its expiry
written with a successor issued before it) and an approval waited for past
five minutes are not walked: the acceptance tests hold them on a controlled
clock.

```sh
# 14. a create by comment waits for the approval
c1=$(post 1 'sandcastle create'); until_shows 1 "$c1" awaiting_approval   # hello-1: the stack and web's module wait
# 1. its reply was written with an installation token
toks | jq -c '.tokens[] | {id, issued_at, expires_at, writes: [.writes[].request]}'
#   one token's writes: "POST /repos/demo/hello/issues/1/comments" (the reply) and
#   "PATCH /repos/demo/hello/issues/comments/<its id>" (its edit to awaiting_approval)
# 14. still waiting
"$cli" status hello-1 | grep '^status'            # status: awaiting_approval
field 1 "$c1" status                              # awaiting_approval: the reply says the same
toks | jq '[.tokens[].refused[]] + .unknown | length'   # 0: nothing refused for an expired or unknown token
# the approval: the same seq goes on, its reply edited to the end
"$acli" approve "$(id hello-1)" && "$cli" wait hello-1 | grep '^status'   # status: ready
until_shows 1 "$c1" ready
d1=$(post 1 'sandcastle destroy'); until_shows 1 "$d1" destroyed
```

### Compare links (9)

A component waiting for approval links to GitHub's compare view of its
commit against its repository's default branch
([trust](../docs/trust.md)), on every surface and in the reply, and the
fake GitHub's compare page shows the change. Web's module at
`module-change` (the stack is trusted since block 14), then a remote module
pinned off its default branch (`remote-pin-change`, the stack pinning
`demo/modules` at `banner-change`'s commit):

```sh
c9=$(post 2 'sandcastle create cmp web=module-change'); until_shows 2 "$c9" awaiting_approval
body 2 "$c9" | grep -o 'diff_url: .*'             # diff_url: <gh>/demo/web/compare/main...<sha>: web's deploy alone
"$cli" status cmp | grep -o 'diff_url: .*'        # the same link
rest /stagings/cmp | jq -r '.approval.components[].directories[].diff_url'   # the same
rpc tools/call '{"name": "get_staging", "arguments": {"name": "cmp"}}' get_staging | grep -o 'http[^"\\ ]*/compare/[^"\\ ]*'   # the same
url=$(rest /stagings/cmp | jq -r '.approval.components[].directories[].diff_url')
curl -sS "$url" | grep -o '<h2>[^<]*</h2>'        # the files module-change changes against main, deploy/main.tf among them
curl -sS "$url" | grep -o '[-+] .*changed by module-change[^<]*'   # + … text = "The web module says: changed by module-change."
"$SANDCASTLE_STACK_CHANGE" remote-pin-change
"$cli" create rpc; "$cli" wait rpc | grep '^status'   # status: awaiting_approval (exit 1)
rest /stagings/rpc | jq -r '.approval.components[].remote_modules[]? | "\(.repo) \(.commit) \(.path) \(.diff_url)"'
#   demo/modules 509aef8862e5512c1e758c6924acbb33c3d20104 banner <gh>/demo/modules/compare/main...509aef8862e5512c1e758c6924acbb33c3d20104
curl -sS "$gh/demo/modules/compare/main...509aef8862e5512c1e758c6924acbb33c3d20104" | grep -o '[-+] .*banner-change[^<]*'   # + … hello from banner-change.
"$SANDCASTLE_STACK_CHANGE" main
gone cmp; gone rpc
```

### A failed delivery and its redelivery (2, 3)

A delivery `serve` did not take is a failed attempt in the App's delivery
log (`/_stand/hook-deliveries`); a reconciler pass asks GitHub to deliver
it again, a new attempt of the same `guid`, and the comment gets its one
reply ([the App](../docs/app.md#failed-deliveries-and-their-redelivery)).
First with `serve` stopped, then with the fake GitHub failing its API
reads (its pages, comment form, comment writes and deliveries still work),
where `serve` answers the delivery 502 `github_unavailable`:

```sh
# 2. serve stopped: the delivery fails; serve back, its pass redelivers it
serve_stop
c2=$(post 2 'sandcastle create red hello=feature'); until_tried "$c2"
tries "$c2"     # [{id, guid: G, status: "failed to connect to host", status_code: 0, redelivery: false}]
serve_start     # serve's first pass redelivers G
until_replied 2 "$c2"; tries "$c2"                # …, then {guid: G, status: "OK", status_code: 202, redelivery: true}
rid 2 "$c2" >/dev/null && body 2 "$c2" | grep -E '^(name|seq|status):'   # one reply: name: red / seq: 1 / status: converging
body 2 "$c2" | pinned                             # hello: / requested: feature / sha: <feature's>
gone red
# 3. API reads refused: 502 github_unavailable; restored, a pass by hand redelivers the same guid
reads true                                        # {"refused":true}
c3=$(post 2 'sandcastle create una hello=feature'); until_tried "$c3"
tries "$c3"     # [{guid: G, status: "Invalid HTTP Response: 502", status_code: 502, redelivery: false}]; each pass adds a failed redelivery of G
d=$(mktemp); curl -sS -o "$d" "$gh/_stand/deliveries/$c3"   # its exact bytes, sent again to read serve's answer
sig=$(openssl dgst -sha256 -hmac "$(cat "$SANDCASTLE_DATA_DIR/data/github-webhook-secret")" "$d" | sed 's/^.*= //')
curl -sS -w ' %{http_code}\n' -H 'X-GitHub-Event: issue_comment' -H 'Content-Type: application/json' \
  -H "X-Hub-Signature-256: sha256=$sig" --data-binary @"$d" "$SANDCASTLE_WEBHOOK_URL"   # {"code":"github_unavailable",…} 502: nothing recorded
reads false                                       # {"refused":false}
"$SANDCASTLE_RECONCILE" | grep -i redeliver       # the pass asks GitHub to redeliver G
until_replied 2 "$c3"; tries "$c3" | jq -c '.[-1]'   # {guid: G, status: "OK", status_code: 202, redelivery: true}
rid 2 "$c3" >/dev/null && body 2 "$c3" | grep -E '^(name|seq|status):'   # one reply: name: una / seq: 1 / status: converging
body 2 "$c3" | pinned                             # requested: feature
gone una
```

### The late old comment and two comments of one second (4, 5)

[The newest command wins](../docs/github.md#the-newest-command-wins): a
redelivered create older than the newest one admitted for its staging is
answered `superseded`, no seq allocated. Its delivery fails while the reads
are refused; the reads come back right after a pass redelivered it (and it
failed again), so the newer comment is admitted before the next pass
redelivers the old one:

```sh
# 4. an old create, redelivered after a newer one was admitted: superseded
reads true
o4=$(post 2 'sandcastle create late hello=feature'); until_tried "$o4"
until_tried "$o4" "$(tries "$o4" | jq length)"    # returns right after a pass redelivered it
reads false
n4=$(post 2 'sandcastle create late hello=main'); until_replied 2 "$n4"   # admitted: late, seq 1
until_replied 2 "$o4"; body 2 "$o4"               # > sandcastle create late hello=feature / this command, issued at …, is older than … seq 1 … (`superseded`)
tries "$o4" | jq -c '.[-1]'                       # the same guid, delivered: status "OK"
"$cli" status late | grep '^seq'; "$cli" status late | pinned   # seq: 1 / requested: main: no seq for the old one, the newer composition kept
gone late
# 5. two creates of one second, in both orders of delivery: a subshell that stops at the first check that fails, and fails
(
set -e
# the lower comment id delivered after the higher was admitted: superseded
reads true
j=$(posted 1 'sandcastle create same hello=feature'); l5=$(jq -r .id <<<"$j"); at=$(jq -r '.created_at // empty' <<<"$j")
echo "$at"                                        # <T>: from the comment as created, the reads being refused
until_tried "$l5"; until_tried "$l5" "$(tries "$l5" | jq length)"   # right after a pass
reads false
h5=$(post_at 1 "$at" 'sandcastle create same hello=main')
same_second 1 "$l5" "$h5" "$at"                   # same: both stored at <T>, h5 the higher id
until_replied 1 "$h5"; test "$(field 1 "$h5" seq)" = 1   # admitted, seq 1
until_replied 1 "$l5"; body 1 "$l5" | grep -F '(`superseded`)'   # … (`superseded`): the lower id of that second
"$cli" status same | grep -x 'seq: 1'; "$cli" status same | pinned | grep 'requested: main'
# the higher id delivered after the lower one was admitted: admitted as the newest
j=$(posted 1 'sandcastle create same hello=feature'); l5b=$(jq -r .id <<<"$j"); at=$(jq -r '.created_at // empty' <<<"$j")
until_replied 1 "$l5b"; test "$(field 1 "$l5b" seq)" = 2
h5b=$(post_at 1 "$at" 'sandcastle create same hello=main')
same_second 1 "$l5b" "$h5b" "$at"                 # same
until_replied 1 "$h5b"; test "$(field 1 "$h5b" seq)" = 3   # admitted, seq 3
"$cli" status same | pinned | grep 'requested: main'   # the newest
gone same
)
```

### Replies by `sandcastle reconcile` (6, 7, 8)

`sandcastle reconcile` (`$SANDCASTLE_RECONCILE`, one pass) publishes the
replies owed after its pass, as `serve` does, one publisher at a time
([the App](../docs/app.md#replies-and-how-they-are-published)); it prints
`reply to comment <id>: comment <reply id>` for a reply it posted and
`… edited comment <reply id>` for an edit:

```sh
# 6. admitted while the comment writes are refused, serve then stopped: reconcile posts its reply, the only one
writes true                                       # {"refused":true}
c6=$(post 1 'sandcastle list'); until_taken "$c6"  # admitted; its reply refused
serve_stop; writes false
"$SANDCASTLE_RECONCILE" | grep "reply to comment $c6"   # reply to comment <c6>: comment <r6>
replies 1 "$c6" | jq length                       # 1
serve_start; "$SANDCASTLE_RECONCILE" >/dev/null; replies 1 "$c6" | jq length   # 1: serve's start pass and a pass by hand post no second one
# 7. serve stopped while a staging created by comment converges: reconcile edits the reply to its result
c7=$(post 2 "sandcastle create slow7 hello=slow-build-$(date +%s)"); until_shows 2 "$c7" converging   # a fresh slow build, about 30s
serve_stop
until [ "$(field 2 "$c7" status)" = ready ]; do "$SANDCASTLE_RECONCILE" | grep 'reply to comment'; sleep 5; done   # … reply to comment <c7>: edited comment <r7>
rid 2 "$c7"                                       # its one reply, now showing ready
serve_start; gone slow7
# 8. serve and reconcile at once, over several passes: one reply per comment
writes true
ids=$(for b in 'sandcastle list' 'sandcastle status' 'sandcastle create both' 'sandcastle list'; do post 1 "$b"; done)
for i in $ids; do until_taken "$i"; done          # all four owed
writes false
for _ in 1 2 3 4 5; do "$SANDCASTLE_RECONCILE" >/dev/null; done   # five passes by hand, beside whatever serve does
for i in $ids; do rid 1 "$i"; done                # one reply id each: no "2 replies"
gone both
```

### A pull request without its branch (10)

`hello=#11`: the merged pull request of `demo/hello` whose head branch was
deleted deploys its last head
([`#<PR>` refs](../docs/github.md#pull-request-refs)):

```sh
curl -sS "$gh/repos/demo/hello/pulls/11" | jq -c '{state, merged, head: .head.ref, sha: .head.sha}'   # closed, merged, pr-deleted, S
curl -sS -o /dev/null -w '%{http_code}\n' "$gh/repos/demo/hello/branches/pr-deleted"   # 404: the branch is gone
curl -sS "$gh/demo/hello/pull/11" | grep -o '<p id="pull">[^<]*'   # head pr-deleted (deleted), closed
"$cli" create del hello=#11 && "$cli" wait del | grep '^status'    # status: ready
"$cli" status del | pinned                        # requested: '#11' / sha: S
curl -sS "$("$cli" status del | sed -n 's/^  hello: \(http.*\)/\1/p')"   # hello from merged pull request 11, its branch deleted
gone del
```

### `login` on GitHub's failure (11)

The browser `login` with the fake GitHub's API reads refused: the CLI's
page in the browser shows the error the command prints, walked in [the
CLI on the stand](rest-cli.md#the-cli-on-the-stand) (its "A GitHub failure").

### The skills over MCP (12, 13)

An MCP client finds the skills extension in `server/discover`, lists both
skills, gets each one's record and reads its `SKILL.md`; the server's
`instructions` condense them ([the skills of the MCP
server](../docs/architecture.md#the-skills-of-the-mcp-server)):

```sh
rpc server/discover '{}' | jq -c '.result.capabilities.extensions | keys'   # […, "io.modelcontextprotocol/skills"]
rpc server/discover '{}' | jq -r .result.instructions   # use-sandcastle. … / adopt-sandcastle. …: both, short
rpc skills/list '{}' | jq -r '.result.skills[].frontmatter.name'   # use-sandcastle / adopt-sandcastle
for s in use-sandcastle adopt-sandcastle; do
  rpc skills/get '{"uri": "skill://'$s'/SKILL.md"}' | jq -c '.result.skill | {uri, name: .frontmatter.name, files: [.resources[].uri]}'
  rpc resources/read '{"uri": "skill://'$s'/SKILL.md"}' "skill://$s/SKILL.md" | jq -j '.result.contents[0].text' > "/tmp/$s.md"
  diff -q "/tmp/$s.md" "skills/$s/SKILL.md" && grep '^##' "/tmp/$s.md"   # the repository's file, exactly; its sections
done
#   use-sandcastle: 1. Request a staging, 2. Wait, 3. Read the result block, 4. React to each status
#     (failure steps, approvals never yours, needs_attention), 5. Refusals, 6. Clean up
#   adopt-sandcastle: 1. What you do, 2. What only a human can do, 3. Ask the human, in this order
#     (PRD §15's order: the cloud account and billing, the GitHub App, the approvers, the bootstrap,
#     the first config, the first IaC), what it does apart from what only a human can do
```

## Creating an App

`SANDCASTLE_CREATE_APP` is the command that creates another GitHub App of this
instance on the stand's fake GitHub, ready to copy:
[`sandcastle create-app`](../docs/cli.md#create-app) with the stand's
addresses, its files going to `created-app` of the stand's directory. On the
Google Cloud stand it is `SANDCASTLE_GCP_CREATE_APP` ([there](gcp.md#the-fake-github-in-a-browser)).

```sh
eval "$SANDCASTLE_CREATE_APP"   # prints "Open this URL in a browser, …" and an address, and waits; `eval "$SANDCASTLE_CREATE_APP --org demo"`: an App of that organisation
# in a browser: the address, "Go on to …", a name (sandcastle-demo is proposed), "Create GitHub App"; the page then says
#   the creation goes on in the terminal, where the command prints
#   created the GitHub App sandcastle-demo, its bot sandcastle-demo[bot], the files, the settings' github lines, and where to install it
ls -l "$SANDCASTLE_DATA_DIR/created-app"          # github-app-id, github-app-key, github-app-client-secret, github-webhook-secret: -rw-------
head -1 "$SANDCASTLE_DATA_DIR/created-app/github-app-key"   # RSA PRIVATE KEY: as GitHub gives it
eval "$SANDCASTLE_CREATE_APP"                     # refused: github-app-id is there already: nothing was asked of GitHub
curl -sS "$SANDCASTLE_GITHUB_URL/settings/apps"   # the Apps created so, each with a button that deletes it
rm -r "$SANDCASTLE_DATA_DIR/created-app"          # then the command runs again; its App needs another name, or the first one deleted
```

The stand's own App stays as it is: its sign-in, deliveries and tokens are
untouched, and the new one is installed nowhere.
