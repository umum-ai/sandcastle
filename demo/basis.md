# A basis on the stand

A basis given over the CLI, REST and MCP, walked on the stand ([the stand](README.md)).

## A basis over the CLI, REST and MCP

The walk of [a basis on the other surfaces](../docs/github.md#a-basis-on-the-other-surfaces):
creates, an update and destroys with a basis over the CLI, REST and MCP,
the comment each writes on the basis's page, the refusals, and `list` with
`basis`, on [the stand's pull requests and issues](README.md#pull-requests-of-demohello)
(`#3` open from `pr-greeting`, which `demo/web` has too and `demo/site` has
not; `#5` a fork's; issues 1 and 2). Its blocks are numbered by the criteria
of milestone 43. It runs on a stand started as the walks start it
(the product's `limits.ttl` and `limits.expiry_interval`, `limits.stagings` 3); on a fresh one the first create
waits for the approval of the stack and web's module. A comment is posted
at admission and edited by `serve`'s pass, every few seconds: reload the
page (`SANDCASTLE_PR_PAGE` for `#3`, `SANDCASTLE_ISSUE_PAGE` for issue 1),
or wait with `until_shows`. A comment's marker is
`<!-- sandcastle-reply: request-<request id> -->`, so each command below
gives its request id.

demo-agent's CLI logs in with the printed `SANDCASTLE_LOGIN` (its
`login --github-token` with demo-agent's GitHub token, into
`SANDCASTLE_CLI_TOKENS`), the approver's with `SANDCASTLE_APPROVER_LOGIN`.
`stack-up` says so as it starts (34):

```text
stack-up: demo-approver's CLI ("$SANDCASTLE_APPROVER_CLI") is logged in; "$SANDCASTLE_APPROVER_LOGIN" logs it in again
stack-up: demo-agent's CLI ("$SANDCASTLE_CLI") is not logged in: run "$SANDCASTLE_LOGIN" once (or export SANDCASTLE_TOKEN) to act as demo-agent
```

```sh
eval "$(EPIC_ID=… env SANDCASTLE_STAGINGS=3 ./scripts/stack-up.sh)"
unset SANDCASTLE_TOKEN
cli="$SANDCASTLE_CLI" acli="$SANDCASTLE_APPROVER_CLI" gh="$SANDCASTLE_GITHUB_URL"
"$SANDCASTLE_LOGIN"                               # logged in to http://127.0.0.1:<port>, then agent-login: logged in as demo-agent
"$SANDCASTLE_APPROVER_LOGIN"                      # … approver-login: logged in as demo-approver
id() { "$cli" status "$1" | sed -n 's/^  id: //p'; }
ready() { "$cli" wait "$1" || { "$acli" approve "$(id "$1")" && "$cli" wait "$1"; }; }   # ready <name>, approving a first wait
auth() { printf 'Authorization: Bearer %s' "$("$SANDCASTLE_EXCHANGE" "$SANDCASTLE_GITHUB_TOKEN")"; }
rest() { curl -sS -w ' %{http_code}\n' "$SANDCASTLE_REST_URL$1" -H "$(auth)" "${@:2}"; }   # rest <path> [curl args]: the answer and its status
mcp() {   # mcp <tool> <arguments JSON>: the answer of the tool, as demo-agent
  curl -sS "$SANDCASTLE_MCP_URL" -H "$(auth)" -H 'Content-Type: application/json' \
    -H 'Accept: application/json, text/event-stream' -H 'Mcp-Protocol-Version: 2026-07-28' \
    -H 'Mcp-Method: tools/call' -H "Mcp-Name: $1" \
    -d '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"'"$1"'","arguments":'"$2"',"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientInfo":{"name":"walk","version":"0"},"io.modelcontextprotocol/clientCapabilities":{}}}}'
}
bot() { curl -sS "$gh/repos/demo/hello/issues/$1/comments?per_page=100" -H "Authorization: Bearer $SANDCASTLE_GITHUB_TOKEN" | jq -c '[.[] | select(.user.login == "sandcastle-stand[bot]")]'; }   # bot <n>: the bot's comments on n
ours() { bot "$1" | jq -c --arg m "<!-- sandcastle-reply: request-$2 -->" '[.[] | select(.body | endswith($m))]'; }   # ours <n> <request id>
field() { ours "$1" "$2" | jq -r '.[0].body' | sed -n "s/^$3: //p" | head -1; }
until_shows() { local n=0; until [ "$(field "$1" "$2" status)" = "$3" ]; do [ $((n += 2)) -le 150 ] || { echo "request $2 shows $(field "$1" "$2" status), not $3" >&2; return 1; }; "$SANDCASTLE_RECONCILE" >/dev/null; sleep 2; done; }   # a pass by hand edits the reply

# 1-5. over the CLI: a create with a PR basis and no name
"$cli" create --basis demo/hello#3 --request-id walk-c1   # name: hello-3 / seq: 1 / request_id: walk-c1
"$cli" status hello-3                             # basis: demo/hello#3; composition: hello and web requested pr-greeting, site main
until_shows 3 walk-c1 awaiting_approval           # one comment on #3: > create hello-3 by demo-agent over the CLI, seq: 1
ours 3 walk-c1 | jq '.[0].id'                     # C, its id
ready hello-3                                     # the approver approves; status: ready
until_shows 3 walk-c1 ready; ours 3 walk-c1 | jq '.[0].id'   # the same C: no second comment for that create

# 6-8. an update with the basis and an override: its own comment
"$cli" create --basis demo/hello#3 web=main --request-id walk-u1   # name: hello-3 / seq: 2
"$cli" wait hello-3                               # ready; composition: web main, hello pr-greeting, site main
until_shows 3 walk-u1 ready                       # a new comment, seq: 2
field 3 walk-c1 seq; field 3 walk-c1 status       # 1, ready: the create's comment is as it was

# 9, 10, 30. list; an update without a basis writes no comment
"$cli" create plain && "$cli" wait plain          # ready (trusted already)
"$cli" list                                       # hello-3 with basis: demo/hello#3, plain with basis: null
n=$(bot 3 | jq length)
"$cli" create hello-3 web=feature && "$cli" wait hello-3   # ready, still basis: demo/hello#3
"$SANDCASTLE_RECONCILE" >/dev/null; bot 3 | jq length                       # $n: no new comment

# 11. a destroy with the basis: its own comment, ending on destroyed
"$cli" destroy hello-3 --basis demo/hello#3 --request-id walk-d1 && "$cli" wait hello-3   # destroyed
until_shows 3 walk-d1 destroyed

# 12-17, 31, 32. over REST
create='{"basis": "demo/hello#3"}'
rest /stagings -X POST -H 'Idempotency-Key: walk-r1' -d "$create"   # {"name":"hello-3","seq":S,"request_id":"walk-r1"} 200
rest /stagings/hello-3                            # basis: demo/hello#3, the composition of 1-5
"$cli" wait hello-3 && until_shows 3 walk-r1 ready
rest /stagings                                    # each live staging with its basis: hello-3's, plain's null
n=$(bot 3 | jq length)
rest /stagings -X POST -H 'Idempotency-Key: walk-r1' -d "$create"   # the same answer, seq S
bot 3 | jq length                                 # $n: no second comment
rest /stagings -X POST -H 'Idempotency-Key: walk-r1' -d '{"name": "hello-3", "basis": "demo/hello#1"}'
#   {"code":"request_id_reused",…} 422
rest '/stagings/hello-3?basis=demo%2Fhello%233' -X DELETE -H 'Idempotency-Key: walk-r2'   # seq S+1, converging
"$cli" wait hello-3 && until_shows 3 walk-r2 destroyed

# 18-22. over MCP
mcp create_staging '{"basis": "demo/hello#3", "request_id": "walk-m1"}'   # name: hello-3
mcp get_staging '{"name": "hello-3"}'             # basis: demo/hello#3, the composition of 1-5
"$cli" wait hello-3 && until_shows 3 walk-m1 ready
mcp list_stagings '{}'                            # each live staging with its basis
mcp destroy_staging '{"name": "hello-3", "basis": "demo/hello#3", "request_id": "walk-m2"}'   # converging
"$cli" wait hello-3 && until_shows 3 walk-m2 destroyed   # its own comment
mcp create_staging '{"basis": "demo/hello#3", "request_id": "walk-m3"}' && "$cli" wait hello-3   # live again for 26

# 23-25. an issue basis: the name from it, every service from its default branch
"$cli" create --basis demo/hello#1 --request-id walk-i1 && "$cli" wait hello-1   # name: hello-1; ready
"$cli" status hello-1                             # basis: demo/hello#1; hello, web and site requested main
until_shows 1 walk-i1 ready                       # the comment on issue 1's page

# 26-29. refusals: <code>: <message>, exit 1; nothing changes and no comment appears
m=$(bot 1 | jq length) n=$(bot 3 | jq length)
"$cli" create hello-3 --basis demo/hello#1        # bound_elsewhere: staging hello-3 is bound to demo/hello#3 until it is destroyed
"$cli" destroy hello-3 --basis demo/hello#1       # bound_elsewhere: the same
"$cli" create --basis demo/hello#5                # fork_pr: demo/hello#5 is a pull request from a fork: …
for b in demo/hello hello#3 demo/hello#x; do "$cli" create --basis "$b"; done   # invalid_basis: "<b>" is no basis: …, three times
"$cli" create --basis demo/hello#999              # unknown_basis: demo/hello#999 is no issue or pull request …
"$cli" status hello-3; "$cli" list                # hello-3 as before; no hello-5, no hello-999
bot 1 | jq length; bot 3 | jq length              # $m, $n

# 33. list by comment: each live staging's basis, or null
"$SANDCASTLE_COMMENT" demo-agent 2 "sandcastle list"
#   the reply on issue 2: hello-1 with basis: demo/hello#1, hello-3 with demo/hello#3, plain with null
```

Over REST and MCP the refusals are the same codes, under REST's status
(`invalid_basis` 400, `bound_elsewhere` 409, `fork_pr` and `unknown_basis`
422: [REST's table](../docs/rest.md#errors)).
