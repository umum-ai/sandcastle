# Locks, containers outside the state and the link password on the stand

A foreign lock, containers outside the state and the link password, walked on the stand ([the stand](README.md)).

## A foreign lock on the stand

An apply or a destroy holds the staging's state lock, a record the local
adapter keeps beside the state file, and a lock that no dead execution of the
staging left ends the seq `needs_attention`. See `unlock` in
[REST](../docs/rest.md#calls) and [the CLI](../docs/cli.md#needs_attention-and-unlock). On the
stand the state directory is `$SANDCASTLE_DATA_DIR/data/state`. For the
staging `<name>` it holds `<name>.tfstate`, the state; `<name>.lock`, the
record, one JSON object `{"id": "<16 hex>", "holder": "<holder>"}` that exists
only while someone holds the lock (Sandcastle's executions write a random id
and their execution id `<pid>@<start time>` as holder; a foreign writer may use any text); and `<name>.guard`,
an empty file whose exclusive `flock` serialises every take, release and read
of the record, and stays after a destroy. Every hand edit of the record goes
under that `flock` (`flock(1)`), as the walk does; a record that is not that
JSON object fails the apply or destroy as an error naming the file.

A release checks the generation derived from the file's device, inode,
size, modification time and change time. A rewritten lock survives even
if the writer reused the same id. OpenTofu also takes its own `fcntl`
lock on the state file. Contention there gives a tool failure (`failed`),
separate from Sandcastle's `needs_attention` handling.

The walk leaves a foreign lock by hand, so that each update or destroy
meets it. It runs on a stand whose stack content is trusted (a fresh stand's
first create waits for the approver: `ready` approves it), as it comes from
`stack-up` starts it ([the stand](README.md#the-stand-stack-up-and-stack-down); `limits.stagings` 3), and the answers shown are
those of a fresh stand, where `demo` was never created: the seqs go on. No
step waits for a TTL: that a staging that needs attention is not expired is
held by the acceptance tests on a controlled clock, and step 8 runs a pass by
hand.

```sh
unset SANDCASTLE_TOKEN
cli="$SANDCASTLE_CLI" acli="$SANDCASTLE_APPROVER_CLI"
printf %s "$SANDCASTLE_GITHUB_TOKEN" | "$cli" login --github-token
"$SANDCASTLE_APPROVER_LOGIN"
state="$SANDCASTLE_DATA_DIR/data/state" lock=0123456789abcdef
id() { "$cli" status "$1" | sed -n 's/^  id: //p'; }
ready() { "$cli" wait "$1" || { "$acli" approve "$(id "$1")" && "$cli" wait "$1"; }; }
page() { curl -sS "$("$cli" status "$1" | sed -n "s/^  $2: //p")"; }   # a staging's url, its page
# the foreign lock: written only while there is none, under the guard's flock
foreign() { flock "$state/$1.guard" sh -c 'test -e "$1" || printf "{\"id\": \"%s\", \"holder\": \"%s\"}\n" "$2" "$3" > "$1"' sh "$state/$1.lock" "$lock" me@laptop; }
auth() { printf 'Authorization: Bearer %s' "$("$SANDCASTLE_EXCHANGE" "$SANDCASTLE_GITHUB_TOKEN")"; }
mcp() {   # mcp <tool> <arguments JSON>: the answer of the tool, as demo-agent
  curl -sS "$SANDCASTLE_MCP_URL" -H "$(auth)" -H 'Content-Type: application/json' \
    -H 'Accept: application/json, text/event-stream' -H 'Mcp-Protocol-Version: 2026-07-28' \
    -H 'Mcp-Method: tools/call' -H "Mcp-Name: $1" \
    -d '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"'"$1"'","arguments":'"$2"',"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientInfo":{"name":"walk","version":"0"},"io.modelcontextprotocol/clientCapabilities":{}}}}'
}

# 1. a ready staging, its service answering
"$cli" create demo && ready demo           # seq 1: ready
page demo web                              # web from main (and its sha)

# 2. the foreign lock, by hand
foreign demo
cat "$state/demo.lock"                     # {"id": "0123456789abcdef", "holder": "me@laptop"}
ls "$state"                                # demo.guard demo.lock demo.tfstate (and other stagings')

# 3. an update that changes a service meets it: nothing is applied
"$cli" create demo web=feature             # seq 2
"$cli" wait demo                           # at once: status: needs_attention (exit 1); attention:
#   cause: lock, lock: {id: 0123456789abcdef, holder: me@laptop}
"$cli" status demo                         # the same block, attention included
"$cli" list                                # demo, seq 2, needs_attention, the same attention
curl -sS "$SANDCASTLE_REST_URL/stagings/demo" -H "$(auth)"
#   {"status":"needs_attention",…,"attention":{"cause":"lock","lock":{"id":"0123456789abcdef","holder":"me@laptop"}},…}
curl -sS "$SANDCASTLE_REST_URL/stagings/demo/wait?seq=2&timeout_seconds=600" -H "$(auth)"   # at once, the same
curl -sS "$SANDCASTLE_REST_URL/stagings" -H "$(auth)"     # {"stagings":[{"name":"demo","seq":2,"status":"needs_attention",…,"attention":{…},…}]}
mcp get_staging '{"name": "demo"}'         # the same block
mcp wait_staging '{"name": "demo", "seq": 2}'              # at once, the same
mcp list_stagings '{}'                     # the same entry; MCP has no unlock
page demo web                              # still web from main: nothing was applied

# 4. only an approver clears it
"$cli" create demo                         # approver_required: staging demo seq 2 needs attention, and demo-agent is no approver: an approver must act; its seq stopped on the lock 0123456789abcdef of me@laptop on its IaC state, as recorded then: an approver runs `unlock demo 0123456789abcdef` once that holder is done, or sends an update or a destroy, which reads the lock again (exit 1)
"$cli" destroy demo                        # approver_required: … (exit 1)
mcp create_staging '{"name": "demo"}'      # approver_required: … (a tool error)
curl -sS -X POST "$SANDCASTLE_REST_URL/stagings/demo/unlock/$lock" -H "$(auth)"   # {"code":"not_approver",…} (403)
"$cli" unlock demo "$lock"                 # not_approver: … (exit 1)
"$acli" unlock demo ffffffffffffffff       # wrong_lock: staging demo seq 2 waits on the lock 0123456789abcdef (held by me@laptop), not ffffffffffffffff (exit 1)
"$acli" unlock nosuch "$lock"              # not_found: … (exit 1)
"$cli" status demo                         # unchanged: seq 2, needs_attention

# 5. the approver's unlock: the same seq runs again, and goes on
"$acli" unlock demo "$lock"                # name: demo / seq: 2 / lock: {id: 0123456789abcdef, holder: me@laptop}
"$cli" wait demo                           # status: ready (exit 0)
page demo web                              # web from feature
ls "$state"                                # demo.guard demo.tfstate: the record is deleted
"$cli" logs demo --seq 2                   # …, needs_attention, unlocked (by demo-approver), lock_released, …
"$acli" unlock demo "$lock"                # not_waiting_on_lock: staging demo seq 2 is ready: it waits on no lock (exit 1)
curl -sS -X POST "$SANDCASTLE_REST_URL/stagings/demo/unlock/$lock" \
  -H "Authorization: Bearer $SANDCASTLE_APPROVER_TOKEN"   # {"code":"not_waiting_on_lock",…} (409)

# 6. the lock removed by hand instead: the staging stays as it is until an approver acts
foreign demo
"$cli" create demo && "$cli" wait demo     # seq 3: needs_attention (exit 1)
flock "$state/demo.guard" rm "$state/demo.lock"
"$acli" unlock demo "$lock"                # stale_lock: the lock 0123456789abcdef is no longer on the state of demo: … (exit 1)
"$SANDCASTLE_RECONCILE"; "$SANDCASTLE_RECONCILE"
"$cli" status demo                         # still seq 3, needs_attention: no pass resumes or restarts it
"$cli" create demo                         # approver_required: … its seq stopped on the lock 0123456789abcdef of me@laptop …, as recorded then … (exit 1): the lock is gone, the refusal names it as recorded, and an approver must still act
"$acli" create demo && "$cli" wait demo    # seq 4: ready, the lock read again and none there
"$cli" wait demo --seq 3                   # status: superseded, superseded_by: 4 (exit 1)
page demo web                              # web from main

# 7. a destroy meets a foreign lock too
foreign demo
"$cli" destroy demo && "$cli" wait demo    # seq 5: needs_attention (exit 1), attention as above
page demo web                              # web from main: nothing was destroyed
"$acli" unlock demo "$lock"
"$cli" wait demo                           # status: destroyed (exit 0)
"$cli" create demo && ready demo           # seq 6: ready
foreign demo
"$cli" destroy demo && "$cli" wait demo    # seq 7: needs_attention (exit 1)
flock "$state/demo.guard" rm "$state/demo.lock"
"$acli" destroy demo && "$cli" wait demo   # seq 8: destroyed (exit 0): the approver's destroy reads the lock again
ls "$state"                                # demo.guard stays after a destroy

# 8. a staging that needs attention keeps its slot of limits.stagings through a pass
"$cli" create demo && ready demo           # seq 9: ready
foreign demo
"$cli" create demo web=feature && "$cli" wait demo   # seq 10: needs_attention (exit 1)
"$SANDCASTLE_RECONCILE" >/dev/null           # a reconciler pass
"$cli" status demo                         # still seq 10, needs_attention
"$cli" create aa && ready aa
"$cli" create bb && ready bb
"$cli" create cc                           # staging_limit: 3 stagings are live, the staging limit (limits.stagings) is 3: … (exit 1)
"$acli" unlock demo "$lock" && "$cli" wait demo   # ready
for n in demo aa bb; do "$cli" destroy "$n"; done
```

A `tofu` run by hand that holds tofu's own lock on `<name>.tfstate` (an OS
lock, `fcntl`, which tofu takes while it runs) is not Sandcastle's record: an
apply meeting it fails as a tool error, the seq's status is `failed`, not
`needs_attention`, and `unlock` does not touch it.

## Containers outside the state on the stand

Before an apply, a container labelled with the staging and the instance
(`sandcastle=<name>`, `sandcastle-instance=<EPIC_ID>`) that no managed
`docker_container` resource of the staging's state is, matched by its id,
ends the seq `needs_attention` with `attention.cause` `outside_state`,
nothing applied. See the [CLI recovery commands](../docs/cli.md#needs_attention-and-unlock).
Each entry of `attention.resources` has the container's `name`, its full
`id` and `import`, a command for a POSIX shell on the instance's host: with
`<address>` replaced by the stack's resource address of that container,
`sandcastle import` materialises the seq's bundle in a new directory of
`./sandcastle-import` and imports the container into the staging's state
file with the staging's own IaC binary, environment and inputs.

The walk takes the notice container out of the state by hand (`state rm`,
as a crash mid-apply would leave it: created, not in the state), imports it
as printed, then starts a labelled container by hand and removes it by hand.
It runs with the helpers of [the foreign lock's walk](#a-foreign-lock-on-the-stand)
(`cli`, `acli`, `state`, `ready`, `page`, `auth`, `mcp`) on a stand as
`stack-up` leaves it (`limits.stagings` 3) with no other
staging live, and needs `jq`. It names seqs 1 to 10 of `demo`, so `demo`
must never have been created on the stand (a fresh `stack-up`): a destroyed
staging's seqs go on from its last. The stand's config names no IaC binary, so the
staging's binary is the shipped `tofu`, the first on `serve`'s `PATH`.

```sh
rest() { curl -sS "$SANDCASTLE_REST_URL$1" -H "$(auth)"; }
import() { rest /stagings/demo | jq -r ".attention.resources[$1].import"; }   # the n-th import command
labelled() { docker ps -a --no-trunc --filter "label=sandcastle=$1" \
  --filter "label=sandcastle-instance=$SANDCASTLE_EPIC_ID" --format '{{.ID}} {{.Names}}'; }
stray() { docker run -d --name "$1" --label "sandcastle=$2" --label "sandcastle-instance=$3" busybox:1.37 sleep 3600; }

# 1. a ready staging; its notice container then taken out of its state by hand
"$cli" create demo && ready demo           # seq 1: ready
page demo web                              # web from main
tofu state rm -state="$state/demo.tfstate" module.notice.docker_container.notice
labelled demo                              # <id> sandcastle_<EPIC_ID>_demo_notice among them: the id as docker inspect gives it

# 2. an update that changes a service meets it: nothing is applied
"$cli" create demo web=feature             # seq 2
"$cli" wait demo                           # at once: status: needs_attention (exit 1); attention:
#   cause: outside_state
#   resources: [{name: sandcastle_<EPIC_ID>_demo_notice, id: <its full id>, import: …}]
#   message: … replaced by the stack's resource address of that container …
"$cli" status demo; "$cli" list            # the same attention
rest /stagings/demo                        # {"status":"needs_attention",…,"attention":{"cause":"outside_state","resources":[…],"message":"…"},…}
rest '/stagings/demo/wait?seq=2&timeout_seconds=600'   # at once, the same
rest /stagings                             # the same attention in demo's entry
mcp get_staging '{"name": "demo"}'         # the same block
mcp wait_staging '{"name": "demo", "seq": 2}'          # at once, the same
mcp list_stagings '{}'                     # the same entry
"$cli" logs demo --seq 2                   # …, needs_attention with the same resources, finished
page demo web                              # still web from main: nothing was applied
import 0                                   # sandcastle import --settings <settings> --name demo --bundle <digest> '<address>' <id>

# 3. a reconciler pass leaves it, and it keeps its slot of limits.stagings
"$SANDCASTLE_RECONCILE" >/dev/null           # a reconciler pass
"$cli" status demo                         # still seq 2, needs_attention
"$cli" create aa && ready aa
"$cli" create bb && ready bb
"$cli" create cc                           # staging_limit: … (exit 1)
for n in aa bb; do "$cli" destroy "$n" && "$cli" wait "$n"; done

# 4. only an approver clears it; it waits on no lock
"$cli" create demo web=feature             # approver_required: staging demo seq 2 needs attention, and demo-agent is no approver: an approver must act; containers labelled with it are outside its IaC state (sandcastle_<EPIC_ID>_demo_notice <id>): … (exit 1)
"$cli" destroy demo                        # approver_required: … (exit 1)
mcp create_staging '{"name": "demo"}'      # approver_required: … (a tool error)
"$acli" unlock demo 0123456789abcdef       # not_waiting_on_lock: staging demo seq 2 is needs_attention: it waits on no lock (exit 1)
"$cli" status demo                         # unchanged: seq 2, needs_attention

# 5. the import as printed, only <address> replaced; the approver's update converges
PATH="$(dirname "$SANDCASTLE_BIN"):$PATH" sh -c "$(import 0 | sed 's/<address>/module.notice.docker_container.notice/')"   # … Import successful!
"$acli" create demo web=feature && "$cli" wait demo   # seq 3: ready (exit 0)
"$cli" wait demo --seq 2                   # status: superseded, superseded_by: 3 (exit 1)
page demo web                              # web from feature
labelled demo                              # each one's id is in the state: none outside
tofu state list -state="$state/demo.tfstate"   # module.notice.docker_container.notice among them

# 6. a container started by hand with the staging's labels, then removed by hand
stray by-hand demo "$SANDCASTLE_EPIC_ID"
"$acli" create demo && "$cli" wait demo    # seq 4: needs_attention (exit 1), naming by-hand and its id
"$acli" create demo && "$cli" wait demo    # seq 5: needs_attention again, naming by-hand
"$cli" wait demo --seq 4                   # status: superseded, superseded_by: 5 (exit 1)
docker rm -f by-hand
"$acli" create demo && "$cli" wait demo    # seq 6: ready (exit 0)

# 7. another staging's and another instance's labelled containers cause nothing
stray of-zz zz "$SANDCASTLE_EPIC_ID"
stray of-another demo another-instance
"$cli" create demo web=feature && "$cli" wait demo   # seq 7: ready, as before
"$cli" create ee && ready ee               # a create, as before
docker rm -f of-zz of-another

# 8. an approver's destroy with a container outside the state
stray by-hand demo "$SANDCASTLE_EPIC_ID"
"$acli" create demo && "$cli" wait demo    # seq 8: needs_attention (exit 1), naming by-hand
"$acli" destroy demo && "$cli" wait demo   # seq 9: failed (exit 1): demo is not destroyed; remaining containers labelled sandcastle=demo: by-hand
labelled demo                              # by-hand alone: what the state held is destroyed
docker rm -f by-hand
"$cli" destroy demo && "$cli" wait demo    # seq 10: destroyed (exit 0)
"$cli" destroy ee
```

With the imported container in the state, the update of step 5 may replace
it (the Docker provider imports no `upload`): it converges either way, and
no labelled container of the staging is left outside the state.

## The link password on the stand

[The link password](../docs/auth.md#the-link-password) is set and unset by
writing or removing the owner-only file and restarting `serve` through
`stack-up`:

```sh
(umask 077 && printf %s 'a-test-password' >"$SANDCASTLE_DATA_DIR/data/link-password")
kill "$(cut -d' ' -f1 "$SANDCASTLE_DATA_DIR/serve.id")"   # serve alone
EPIC_ID=$SANDCASTLE_EPIC_ID ./scripts/stack-up.sh          # starts serve again
curl -sS -u "any:$(cat "$SANDCASTLE_DATA_DIR/data/link-password")" "<a link>"  # its output
rm "$SANDCASTLE_DATA_DIR/data/link-password"                # then the same restart
```
