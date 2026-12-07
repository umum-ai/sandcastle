# Pull requests on the stand

`#<PR>` refs and commands by comment on pull requests, walked on the stand ([the stand](README.md)).

## Pull requests on the stand

The walk of `#<PR>` refs on [the stand's pull requests](README.md#pull-requests-of-demohello),
over the CLI, REST, MCP and by comment, numbered by the criteria of
milestone 33; the blocks marked 34 (a number past `u64`, the merged `#6`)
are milestone 34's. It runs on a stand started as `t3.json` starts it
(`limits.ttl` 30m, `limits.stagings` 3); on a fresh one the first create
waits for the approval of the stack and web's module, which `ready`
gives at once. Each staging that stands alone is destroyed before the next
is created; a create, its push and its update run together, the `ready`
seq noted before the push; blocks 12 to 15 run without a pause, within
`pr-closed`'s TTL (create it again if it expired). A refusal names a
never-used name and expects `not_found` after it. The CLI prints
`requested: '#3'`: YAML quotes a value that starts with `#`.

```sh
eval "$(EPIC_ID=… env SANDCASTLE_TTL=30m SANDCASTLE_EXPIRY_INTERVAL=30s SANDCASTLE_STAGINGS=3 ./scripts/stack-up.sh)"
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

The walk of [commands by comment on a pull request](../docs/github.md#composition-from-a-basis),
the PR as basis, numbered by the criteria of milestone 35. A command on
`#3` (open, head `pr-greeting`) composes `hello-3`: `hello` at `#3`'s head
branch, `web` at `demo/web`'s branch of the same name (`pr-greeting`, whose
page shows `web from pr-greeting`), `site` at its default branch, the stack
at its own. It runs on a stand started as `t3.json` starts it (`limits.ttl`
30m, `limits.expiry_interval` 30s, `limits.stagings` 3); on a **fresh**
stand the first create waits for the approval of the stack and web's
module, approved as in [the PR-ref walk](#pull-requests-on-the-stand), and
the same reply goes on to `ready`; trust records stay, so no later create
waits. `live3` (re)creates `hello-3` from `#3` when its TTL may have ended
since the block before; each block destroys what it alone created.

```sh
eval "$(EPIC_ID=… env SANDCASTLE_TTL=30m SANDCASTLE_EXPIRY_INTERVAL=30s SANDCASTLE_STAGINGS=3 ./scripts/stack-up.sh)"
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

# 10. the closed #4 and the merged #6: composed from their branches, as the
# reply's first body shows them at admission; a staging bound to a closed
# basis is downed by the next reconciler pass, a create still converging
# superseded by it (docs/github.md#when-the-basis-closes), so neither
# `ready` nor its services live are waited for. Read the reply at once:
# when `serve`'s pass (every 30s) came first, it shows `superseded` and no
# composition; post the create again (the staging is destroyed by then).
for n in 4 6; do
  i=$(post $n 'sandcastle create'); until_replied $n "$i"
  field $n "$i" name; field $n "$i" basis         # hello-<n> / demo/hello#<n>
  svc $n "$i" hello # requested: pr-closed (#4) or pr-merged (#6) / sha: <$(head_sha <n>)>
  svc $n "$i" web; svc $n "$i" site               # requested: main, each
  "$SANDCASTLE_RECONCILE" >/dev/null             # its down queued, unless serve's own pass came first
  "$cli" wait hello-$n | grep '^status'           # status: destroyed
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

14: the walks of commands by comment on issues ([above](comments.md#each-criterion-on-the-stand),
basis the issue, default name `<repo>-<N>`, overrides and default branches
only) and of `#<PR>` refs ([above](#pull-requests-on-the-stand)) pass
unchanged, each on its own stand as it says.

## Linked pull requests on the stand

The walk of [the open PRs linked to a basis](../docs/github.md#composition-from-a-basis),
numbered by the criteria of milestone 44, on [the stand's fixtures for
them](README.md#pull-requests-of-demohello): issue `#7` of `demo/hello`,
closed by `demo/web#1` and the newer `demo/web#2` (both open); issue `#8`,
named only by the closed `demo/web#3`, the merged `#4` and the fork's `#5`;
the PR `#9` (head `pr-basis`), which the open `#10` (head `pr-fixes`)
names with `Fixes #9`. It runs on a stand started as `t3.json` starts it,
with the helpers of [the walk above](#commands-by-comment-on-pull-requests)
(`post`, `until_shows`, `svc`, `field`, `id`); on a fresh stand approve
the first wait as there. Each block destroys what it created.

```sh
pull_sha() { curl -sS "$gh/repos/$1/pulls/$2" | jq -r .head.sha; }   # pull_sha <repo> <n>
ready() { "$cli" wait "$1" || { "$acli" approve "$(id "$1")" && "$cli" wait "$1"; }; }   # ready <name>, approving a first wait
ready_on() {   # ready_on <issue> <body>: its comment's id alone on stdout, once its reply shows ready (a first wait approved)
  local i; i=$(post "$1" "$2") || return 1
  until [ "$(field "$1" "$i" status)" = awaiting_approval ] || [ "$(field "$1" "$i" status)" = ready ]; do sleep 2; done
  [ "$(field "$1" "$i" status)" = ready ] || "$acli" approve "$(id "hello-$1")" >&2 || return 1
  until_shows "$1" "$i" ready >&2 || return 1
  echo "$i"
}

# 1. a create by comment on #7: web from the newer linked PR, #2, not #1
i=$(ready_on 7 'sandcastle create')
svc 7 "$i" web       # requested: '#2' / sha: <$(pull_sha demo/web 2)>, not $(pull_sha demo/web 1)
curl -sS "$(url 7 "$i" web)"                      # web from linked-newer
svc 7 "$i" hello     # requested: main: hello has no PR linked to #7

# 4. an override wins over the linked PR
i=$(ready_on 7 'sandcastle create web=main')
svc 7 "$i" web       # requested: main
d=$(post 7 'sandcastle destroy'); until_shows 7 "$d" destroyed

# 2. the same issue as a basis over the CLI: web from #2 too
"$cli" create --basis demo/hello#7 && ready hello-7
"$cli" status hello-7 | grep -A2 '^  web:$'      # requested: '#2' / sha: <$(pull_sha demo/web 2)>
"$cli" destroy hello-7 --basis demo/hello#7 && "$cli" wait hello-7   # status: destroyed

# 3. #8: its closed, merged and fork's PRs are not linked: web from its default branch
i=$(ready_on 8 'sandcastle create')
svc 8 "$i" web       # requested: main / sha: <$(branch_sha demo/web main)>
d=$(post 8 'sandcastle destroy'); until_shows 8 "$d" destroyed

# 5. the PR #9 as basis: hello from #10, which says `Fixes #9`, not from #9's branch pr-basis
i=$(ready_on 9 'sandcastle create')
svc 9 "$i" hello     # requested: '#10' / sha: <$(pull_sha demo/hello 10)>, not $(branch_sha demo/hello pr-basis)
curl -sS "$(url 9 "$i" hello)"                    # hello from pr-fixes
svc 9 "$i" web       # requested: main: demo/web has no PR linked to #9 nor a branch pr-basis
d=$(post 9 'sandcastle destroy'); until_shows 9 "$d" destroyed
```

## A closed basis on the stand

The walk of [the `down` of a closed basis](../docs/github.md#when-the-basis-closes),
numbered by the criteria 6 to 10 of milestone 44, with the helpers of
[the walk above](#linked-pull-requests-on-the-stand), on a stand started
as `t3.json` starts it (`limits.ttl` 30m, `limits.expiry_interval` 30s): a
close and the pass after it run back to back, well within the TTL, and when
`serve`'s own pass came between them it is that pass that queued the
`down` (the reconcile then names none, and `get` shows the same). On a
fresh stand approve the first wait as there. It merges the PR `#9`, which no call
reopens: run it last, or on a stand of its own.

```sh
eval "$(EPIC_ID=… env SANDCASTLE_TTL=30m SANDCASTLE_EXPIRY_INTERVAL=30s SANDCASTLE_STAGINGS=3 ./scripts/stack-up.sh)"
stand() { curl -sS -X POST "$gh/_stand/repos/demo/hello/$1"; echo; }   # stand issues/1/close …
"$cli" create --basis demo/hello#2 && ready hello-2
"$cli" create --basis demo/hello#1 && ready hello-1   # last: its TTL runs from here
"$cli" status hello-1 | grep -E '^(seq|expires_at):'   # seq: <S> / expires_at: <30 minutes on>

# 6, 7. issue #1 closed: one pass downs hello-1 and leaves hello-2, bound to the open #2
n1=$(comments 1 | jq length)
stand issues/1/close                              # {"number":1,"state":"closed"}
"$SANDCASTLE_RECONCILE"                           # hello-1: its basis demo/hello#1 is closed; queued its destroy as seq <S+1>
"$cli" wait hello-1 | grep -E '^(seq|status):'   # seq: <S+1> / status: destroyed, before its expires_at
"$cli" list | grep -E 'name: hello-[12]$'         # name: hello-2 only
[ "$(comments 1 | jq length)" = "$n1" ] && echo 'no comment'   # no comment for this down

# 8. the PR #9 merged: one pass downs hello-9
"$cli" create --basis demo/hello#9 && ready hello-9
stand pulls/9/merge                               # {"number":9,"state":"closed","merged":true}
"$SANDCASTLE_RECONCILE"                           # hello-9: its basis demo/hello#9 is closed; queued its destroy as seq <S9+1>
"$cli" wait hello-9 | grep '^status'              # status: destroyed

# 9. #1 reopened: a pass brings nothing back
stand issues/1/reopen                             # {"number":1,"state":"open"}
"$SANDCASTLE_RECONCILE"; "$cli" status hello-1 | grep -E '^(seq|status):'   # seq: <S+1> / status: destroyed
"$cli" list | grep -c 'name: hello-1$'            # 0

# 10. a create by comment on the reopened #1 is bound to it and stays live after a pass
i=$(ready_on 1 'sandcastle create'); field 1 "$i" basis   # demo/hello#1
"$SANDCASTLE_RECONCILE" >/dev/null; "$cli" status hello-1 | grep '^status'   # status: ready
"$cli" destroy hello-1; "$cli" destroy hello-2     # the stand as it was, but #9 (hello-2 may have expired)
```
