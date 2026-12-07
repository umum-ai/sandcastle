# REST and the CLI on the stand

REST and the CLI, walked on the stand ([the stand](README.md)).

## REST on the stand

A call of each route of [REST](../docs/rest.md).

On the stand (`eval "$(EPIC_ID=… env SANDCASTLE_TTL=30m SANDCASTLE_EXPIRY_INTERVAL=30s SANDCASTLE_STAGINGS=3 ./scripts/stack-up.sh)"`; a fresh token:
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
#    {"path":"modules/notice","diff_url":"http://127.0.0.1:<port>/demo/infra/compare/main...<sha>"},
#    {"path":"stack","diff_url":"http://127.0.0.1:<port>/demo/infra/compare/main...<sha>"}]},
#   {"repo":"demo/web","path":"deploy","directories":[
#    {"path":"deploy","diff_url":"http://127.0.0.1:<port>/demo/web/compare/main...<sha>"}]}]},…}
curl -sS "$SANDCASTLE_REST_URL/stagings/demo/wait?seq=1&timeout_seconds=600" -H "$auth"
id=…   # the approval's id
curl -sS "<a diff_url>"                            # that directory's files at that commit
# demo-agent is no approver: {"code":"not_approver",…} (403); nothing changes
curl -sS -X POST "$SANDCASTLE_REST_URL/approvals/$id" -H "$auth"
# the approver: {"id":…,"components":[…both…],"restarted":[{"name":"demo","seq":1}]}
curl -sS -X POST "$SANDCASTLE_REST_URL/approvals/$id" \
  -H "Authorization: Bearer $SANDCASTLE_APPROVER_TOKEN"
# the same seq goes on, within the stand's TTL: the result block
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

On the stand (`eval "$(EPIC_ID=… env SANDCASTLE_TTL=30m SANDCASTLE_EXPIRY_INTERVAL=30s SANDCASTLE_STAGINGS=3 ./scripts/stack-up.sh)"`), each command
through the printed `SANDCASTLE_CLI`. The printed `SANDCASTLE_TOKEN`
overrides a stored token wherever it is exported, so the walk unsets it.
The answers shown are those of a fresh stand, whose stack no approval
has trusted yet: the first create waits for the approver, on one id that
lists two components (the stack, then web's module). Each approval below
follows its wait at once: a waiting staging expires by the stand's
TTL (30m).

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
SANDCASTLE_TOKEN_DIR="$(mktemp -d)" "$cli" list    # no token for …: run `<$SANDCASTLE_LOGIN>` (or set SANDCASTLE_TOKEN) (exit 1)
SANDCASTLE_TOKEN_DIR="$(mktemp -d)" "$SANDCASTLE_BIN" list   # outside the stand's wrapper: no token for …: run `sandcastle login --url …` (exit 1)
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

A GitHub failure: switch the fake GitHub's API reads off before the `curl`
of `$back`, and on again after: the fake still serves its pages, but
refuses (503) the code exchange Sandcastle makes. `login` ends with
`temporarily_unavailable: GitHub did not tell the account`, exit 1, and a
fresh `SANDCASTLE_TOKEN_DIR` stays empty; the CLI's page in the browser
(`curl -sS "$to_cli"`) shows the same line:

```sh
curl -sS -d refused=true "$SANDCASTLE_GITHUB_URL/_stand/api-reads"    # {"refused":true}, before the curl of $back
curl -sS "$to_cli"     # Sandcastle: the login failed: temporarily_unavailable: GitHub did not tell the account
curl -sS -d refused=false "$SANDCASTLE_GITHUB_URL/_stand/api-reads"   # {"refused":false}
```

The built-in client's redirect rule, by hand (any S256 challenge of 43
characters):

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
"$cli" list                                        # the stored token … has expired: run `<$SANDCASTLE_LOGIN>` again (exit 1)
```
