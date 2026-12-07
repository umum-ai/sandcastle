# Milestone 49's walk on the Google Cloud stand

The walk of milestone 49's criteria (its first epic: a destroy dead midway,
the token's refusals and the fake's revocation, two installations refused at
approval, recovery with no manual action, the remnant's commands, the image
reuse and the fake's replacement) on [the Google Cloud stand](gcp.md), from
one start, ending with its teardown. The numbers are the epic's criteria.
[Milestone 48's walk](gcp-walk.md) is the model, and its teardown's
inventory is reused here.

## From one start

One start serves the whole walk: the `stack-up` entry of `t3.json`, which
starts the Google Cloud stand with `SANDCASTLE_GCP_TTL=90m` and
`SANDCASTLE_GCP_STAGINGS=10` (its config's `limits.ttl` and
`limits.stagings`; the local stand keeps its own, `SANDCASTLE_TTL` and
`SANDCASTLE_STAGINGS`). Ten stagings: up to nine live at once, as the
recovery chains run side by side, and one spare. 90 minutes: every staging
is created within the walk's first 30 minutes and the walk ends with
`stack-down` within the hour, so none reaches its TTL and nothing expires
(no criterion of 49 needs an expiry). `gcp.env` prints both
(`SANDCASTLE_GCP_TTL`, `SANDCASTLE_GCP_STAGINGS`).

Three things of the stand serve it:

- each cancellation is one command, `scripts/gcp-cancel.sh cancel|delete
  <staging> <seq> <condition>…`, started in the background before the
  command whose execution it means: it polls every 5 seconds until its
  conditions hold (`lock`: Sandcastle's record `<staging>/sandcastle.lock`
  in the state bucket, whose `Who` is the execution; `build`: a Cloud Build
  build of the region `WORKING` since it started; `event:<jq>`: an event of
  `GET /v1/stagings/<staging>/logs?seq=<seq>`), then cancels or deletes the
  execution (`gcloud run jobs executions cancel|delete`) and prints which
  (`cancelled <execution>`, after `build <id>` for `build`); without `lock`
  the execution is the one running of the converge job whose args name the
  staging. It gives up after 20 minutes of polls having touched nothing
  (exit 1; `SANDCASTLE_GCP_CANCEL_TIMEOUT` seconds); the script's head says
  the rest;
- the stack's branch `slow` of `demo/infra-gcp`: `main` with one file more,
  `stack/slow.tf`, a `terraform_data` whose provisioners sleep 90 seconds
  when it is created and when it is destroyed, so that an apply that adds it
  and the destroy of a staging that has it each stay open long enough to be
  cancelled midway (1, 9, 13). The walk moves the stack's default branch
  there once `one` is ready; every apply after it on a staging without it
  takes 90 seconds more;
- the ticks: the Scheduler runs the reconcile job at every fifth minute of
  the clock (`*/5`), so the walk places what must be away from a tick at 2
  to 3 minutes past one (`away`, below), and counts each recovery chain in
  ticks, `T1` the first tick after step C.

## The timeline

Minutes from `stack-up`'s return; live stagings at the end of each row.

| When | What | Live |
|---|---|---|
| 0–6 | A. 18: the second `gcp-up` in the background; beside it `one` created, the main stack's first approval, `one` ready | 1 |
| 6–10 | B. the stack to `slow`; `gone` created and the slow stack approved on it; 12: `locked` on a foreign lock record | 3 |
| ≈10, 2–3 min past a tick | C. `ten` (10) and its cancellation; 3: the revocation armed and `tok` created back to back; `seven` (7), `eight` (8) and `three` (11), each after its cancellation; within the minute `seven`, `ten` (its build `WORKING`) and `three`'s start 1 cancelled, `eight`'s deleted, `tok`'s execution refused its token | 8 |
| T1 (≤ 15) | its pass restarts `tok`, `seven`, `eight`, `ten` and `three` (start 2, cancelled at once) | 8 |
| T1 – T2 | D. 9 and 13: `one`'s update cancelled during its apply; the control repository moved to `two-installations`; 1: `gone`'s destroy cancelled, 2's tag read; then 3, 4, 5, 7, 8, 10 read | 8 |
| T2 | its pass restarts `gone`'s destroy and `one` (its lock released, its pending bundle replayed) and `three` (start 3, cancelled); it reads the pending config | 8 |
| T2 – T3 | E. 6, 2–3 min past T2, no other command meanwhile, then `main` back; 1, 9, 13 read (`gone` destroyed); 14, 15 on `rem` | 8 |
| T3 | its pass fails `three` at `start` and launches the remover for `gone`'s image | 8 |
| T3 – T4 | F. 11 and 2 read; 16 on `rem` | 8 |
| T4 (≤ 30) | its pass starts no fourth start of `three` | 8 |
| T4 + 2–3 | G. 19, 2–3 min past T4 | 8 |
| ≈ 35–45 | H. 20, 21: `stack-down` | 0 |

At most nine are live (`rem` created before `gone` is destroyed), under
ten. Each chain: 3, 7, 8 and 10 one tick (T1), 9 and 13 one (T2), 1 one
and 2 a second (T2, T3), 11 four (T1 to T4). 18 comes before every chain
and before 6's pending config. 3's arming and its create are one line, at 2
to 3 minutes past a tick, after `gone`'s approval (the slow stack trusted)
and `locked`'s create, so that no pass and no other command can start an
execution between them. A chain whose cancel lands within a pass's minute
moves to the next tick; the table holds as long as T4 comes by minute 35.

17: the contract runs' verdicts are recorded in [gcp](../docs/gcp.md)
(and their logs under `docs/contract/`): QA reads them there, nothing is
walked.

## The shell

In bash, after `stack-up` (its block in `block.env`), with these helpers:

```sh
set -a; . ./block.env; set +a
export CLOUDSDK_CORE_DISABLE_PROMPTS=1
grep -E '^SANDCASTLE_GCP_(TTL|STAGINGS)=' block.env                     # 90m, 10
R=(--project "$SANDCASTLE_GCP_PROJECT" --region "$SANDCASTLE_GCP_REGION")
api() { curl -sS "$SANDCASTLE_GCP_REST_URL$1" -H "Authorization: Bearer $SANDCASTLE_GCP_TOKEN" -H 'content-type: application/json' "${@:2}"; }
aapi() { curl -sS "$SANDCASTLE_GCP_REST_URL$1" -H "Authorization: Bearer $SANDCASTLE_GCP_APPROVER_TOKEN" -H 'content-type: application/json' "${@:2}"; }   # as the approver
apost() { curl -sS -X POST --data-binary '' "$SANDCASTLE_GCP_REST_URL$1" -H "Authorization: Bearer $SANDCASTLE_GCP_APPROVER_TOKEN"; }   # a bodyless POST as the approver
wait1() { api "/stagings/$1/wait?seq=$2&timeout_seconds=900"; }
logs1() { api "/stagings/$1/logs?seq=$2" | jq -c ".events[] | ${3:-.} | del(.at)"; }   # logs1 <staging> <seq> [<jq>]
gh() { curl -sS -u "stand:$SANDCASTLE_GCP_GITHUB_CREDENTIAL" -H 'Accept: application/json' "$SANDCASTLE_GCP_GITHUB_URL$1" "${@:2}"; }   # the /_stand/ routes
agent() { curl -sS -H "Authorization: Bearer $SANDCASTLE_GCP_GITHUB_TOKEN" -H 'Accept: application/json' "$SANDCASTLE_GCP_GITHUB_URL$1" "${@:2}"; }   # the API as demo-agent
as_token() { curl -sS -o /dev/null -w '%{http_code}\n' -H "Authorization: token $1" "$SANDCASTLE_GCP_GITHUB_URL$2" "${@:3}"; }   # as_token <token> <path>: the status
default() { gh "/_stand/repos/demo/$1/default-branch" -d "branch=$2" | jq -c '{full_name, default_branch}'; }   # default <repo> <branch>
execs() { gcloud run jobs executions list --job "$SANDCASTLE_GCP_CONVERGE_JOB" "${R[@]}" --format=json | jq -r --arg n "\"--name\",\"$1\"" \
  '[.[] | select(tostring | contains($n))] | sort_by(.metadata.creationTimestamp)[] | [.metadata.name, (.status.completionTime // "running")] | @tsv'; }   # a staging's executions, oldest first
described() { gcloud run jobs executions describe "$1" "${R[@]}" --format=json; }
env_names() { described "$1" | jq -c '[.. | objects | select(has("name") and has("value")) | .name]'; }   # the names of an execution's environment
token_of() { described "$1" | jq -r '[.. | objects | select(.name? == "SANDCASTLE_GITHUB_TOKEN") | .value][0] // empty'; }
generation() { gcloud storage objects describe "gs://$SANDCASTLE_GCP_STATE_BUCKET/$1/sandcastle.lock" --format='value(generation)'; }
away() { until (($(date +%-M) % 5 == 2)); do sleep 10; done; }          # 2 to 3 minutes past a tick
passed() { local t; until t="$(gcloud run jobs executions list --job "$SANDCASTLE_GCP_RECONCILE_JOB" "${R[@]}" --format=json | jq -er --arg t "$1" \
  '[.[] | select(.metadata.creationTimestamp > $t)] | sort_by(.metadata.creationTimestamp)[0] | select(.status.completionTime) | .metadata.creationTimestamp')"
  do sleep 15; done; echo "$t"; }   # passed <RFC 3339>: once the first pass begun since has ended, its start
bin="$(. "$SANDCASTLE_STACK_ENV"; echo "$SANDCASTLE_BIN")"             # the stand's sandcastle binary, the host's
```

## A. 18 beside `one` (minutes 0–6)

The second `gcp-up` takes the entry's inputs, the same config and the same
image, and runs the reconcile job once: it comes before anything that a
pass would recover.

```sh
gcloud builds list --project "$SANDCASTLE_GCP_PROJECT" --region=global --format='value(id)' | sort >global.before
EPIC_ID="$SANDCASTLE_GCP_EPIC_ID" env SANDCASTLE_GCP_TEST_PROJECT=fixmate-r0 SANDCASTLE_GCP_TTL=90m SANDCASTLE_GCP_STAGINGS=10 SANDCASTLE_EXPIRY_INTERVAL=30s SANDCASTLE_STAGINGS=3 ./scripts/gcp-up.sh >gcp.env 2>gcp-up.log & up=$!
api /stagings -d '{"name":"one"}' | jq -c .seq                          # 1
id="$(wait1 one 1 | jq -r '.status, .approval.id' | tail -n 1)"; apost "/approvals/$id" | jq -c .restarted   # awaiting_approval, then [{"name":"one","seq":1}]
wait1 one 1 | jq -r .status                                             # ready
wait "$up"; echo $?                                                     # 0
set -a; . ./gcp.env; set +a                                             # its tokens, for the hour
echo "$SANDCASTLE_GCP_IMAGE_BUILD"                                      # reused
gcloud builds list --project "$SANDCASTLE_GCP_PROJECT" --region=global --format='value(id)' | sort | diff global.before - && echo same   # same: 18
```

## B. The slow stack, `gone`, 12 (minutes 6–10)

```sh
default infra-gcp slow                                                  # {"full_name":"demo/infra-gcp","default_branch":"slow"}
api /stagings -d '{"name":"gone","overrides":{"hello":"feature"}}' | jq -c .seq   # 1: an image no other staging has
id="$(wait1 gone 1 | jq -r '.status, .approval.id' | tail -n 1)"; apost "/approvals/$id" | jq -c .restarted   # awaiting_approval (stack/slow.tf), then [{"name":"gone","seq":1}]
printf '{"ID":"0123456789abcdef","Operation":"OperationTypeApply","Who":"me@laptop","Created":"%s"}' "$(date -u +%FT%TZ)" |
  gcloud storage cp - "gs://$SANDCASTLE_GCP_STATE_BUCKET/locked/sandcastle.lock"   # a record Sandcastle did not write
gen="$(generation locked)"
api /stagings -d '{"name":"locked"}' | jq -c .seq                       # 1
wait1 locked 1 | jq -c '{status, attention}'                            # needs_attention, its lock 0123456789abcdef held by me@laptop: 12
```

## C. 10, 3, 7, 8, 11 (2–3 minutes past a tick)

```sh
away; t0="$(date -u +%FT%TZ)"
scripts/gcp-cancel.sh cancel ten 1 build 'event:.event == "started" and .step == "build"' >ten.cancel 2>>cancels.log &
api /stagings -d '{"name":"ten","overrides":{"hello":"slow-build"}}' | jq -c .seq   # 1: a build of its own, 30 s slower
gh /_stand/tokens/revoke-next -d '' | jq -c .; api /stagings -d '{"name":"tok"}' | jq -c .seq   # {"revoke_next":true}, 1: 3, back to back
scripts/gcp-cancel.sh cancel seven 1 'event:.event == "execution_started"' >seven.cancel 2>>cancels.log &
api /stagings -d '{"name":"seven"}' | jq -c .seq                        # 1: 7
scripts/gcp-cancel.sh delete eight 1 'event:.event == "execution_started"' >eight.cancel 2>>cancels.log &
api /stagings -d '{"name":"eight"}' | jq -c .seq                        # 1: 8
scripts/gcp-cancel.sh cancel three 1 'event:.event == "execution_started" and .start == 1' >three-1.cancel 2>>cancels.log &
scripts/gcp-cancel.sh cancel three 1 'event:.event == "execution_started" and .start == 2' >three-2.cancel 2>>cancels.log &
scripts/gcp-cancel.sh cancel three 1 'event:.event == "execution_started" and .start == 3' >three-3.cancel 2>>cancels.log &
api /stagings -d '{"name":"three"}' | jq -c .seq                        # 1: 11
sleep 90; cat ten.cancel seven.cancel eight.cancel three-1.cancel       # build <B>, cancelled <x>; cancelled …; deleted …; cancelled …
gh /_stand/tokens | jq -c '.revoke_next, [.tokens[] | select(.revoked) | {id, scope, refused: [.refused[] | {request, status}]}]'   # false, [tok's: a read refused 401]
logs1 tok 1 'select(.event | test("execution_started|failed|finished"))'   # start 1 alone: the seq not failed
```

## D. T1 to T2

The commands first, so that their cancels land before T2; the reads after.

9 and 13: `one`'s update on the slow stack applies a bundle other than its
last good one (seq 1's, on `main`), cancelled during its apply. 1: `gone`,
ready on the slow stack with an image of its own, is destroyed, cancelled
once its bundle's destroy began under its lock.

```sh
t1="$(passed "$t0")"                                                    # T1's pass ended
[[ "$(generation locked)" == "$gen" ]] && echo same                     # same
scripts/gcp-cancel.sh cancel one 2 lock 'event:.event == "apply_bundle"' >one.cancel 2>>cancels.log & c=$!
api /stagings -d '{"name":"one"}' | jq -c .seq                          # 2
wait "$c"; cat one.cancel                                               # cancelled <x>
logs1 one 1 'select(.event == "apply_bundle")'; logs1 one 2 'select(.event == "apply_bundle")'   # two bundles: seq 2's <P> pending
default control two-installations                                       # 6's config, read by T2
wait1 gone 1 | jq -r .status                                            # ready
link="$(api /stagings/gone | jq -r .builds.hello.link)"; build="${link##*/}"; build="${build%%\?*}"
tag="$(gcloud builds describe "$build" "${R[@]}" --format='value(results.images[0].name)')"; echo "$tag"   # <images>/build:<attempt>
scripts/gcp-cancel.sh cancel gone 2 lock 'event:.event == "destroy_bundle"' >gone.cancel 2>>cancels.log & c=$!
api /stagings/gone -X DELETE | jq -c .seq                               # 2
wait "$c"; cat gone.cancel                                              # cancelled <x>
gcloud artifacts docker tags list "$SANDCASTLE_GCP_IMAGES_REPOSITORY/build" --format='value(tag)' | grep -c "${tag##*:}"   # 1: 2's tag, right after the cancel
```

3, 4, 5, 7, 8 and 10, restarted by T1's pass with no command since:

```sh
wait1 tok 1 | jq -r .status                                             # ready
logs1 tok 1 'select(.event | test("execution_started|dead_holder|finished"))'   # start 1, dead_holder start 1, start 2, finished ready: 3
t="$(token_of "$(execs tok | tail -n 1 | cut -f1)")"                    # start 2's token, minted at T1 (it lives 8 minutes)
as_token "$t" /repos/demo/hello                                         # 200: 3's new token
as_token "$t" /repos/demo/hello/issues/1/comments -d '{"body":"a write"}'   # 403: 4
as_token "$t" /repos/demo/web                                           # 404: 5, outside its repositories (demo/infra-gcp, demo/hello)
wait1 seven 1 | jq -r .status; execs seven                              # ready; two: the cancelled one, T1's: 7
wait1 eight 1 | jq -r .status; execs eight                              # ready; T1's alone, the first deleted: 8
logs1 eight 1 'select(.event == "dead_holder")'                         # its holder the deleted execution
b="$(sed -n 's/^build //p' ten.cancel)"
wait1 ten 1 | jq -c '{status, link: .builds.hello.link}'                # ready, the logUrl of <B>
gcloud builds list "${R[@]}" --filter="tags=\"$(gcloud builds describe "$b" "${R[@]}" --format='value(tags)')\"" --format='value(id,status)'   # <B> alone: 10
logs1 ten 1 'select(.event == "claim_taken")'                           # <B>'s attempt found, nothing submitted again
```

## E. T2 to T3

6, at 2–3 minutes past T2, with no other command meanwhile: the pending
config spans both installations, `approve-config` refuses it three ways,
nothing changes, nothing starts.

```sh
t2="$(passed "$t1")"; away                                              # T2's pass ended, then 2 minutes past it
api /config | jq -c '{current: .current.id, pending: .pending.id, problems: .pending.problems}'   # problems []
pending="$(api /config | jq -r .pending.id)"
before="$(gcloud run jobs executions list --job "$SANDCASTLE_GCP_CONVERGE_JOB" "${R[@]}" --format='value(metadata.name)' | sort)"
apost "/config/$pending" | jq -c .                                      # {"code":"config_problems","message":… two installations …}: REST
SANDCASTLE_URL="$SANDCASTLE_GCP_URL" SANDCASTLE_TOKEN="$SANDCASTLE_GCP_APPROVER_TOKEN" "$bin" approve-config "$pending"; echo $?   # config_problems: … (exit 1): the CLI
c="$(curl -sS -H "Authorization: Bearer $SANDCASTLE_GCP_APPROVER_GITHUB_TOKEN" -H 'content-type: application/json' \
  -d "{\"body\":\"sandcastle approve-config $pending\"}" "$SANDCASTLE_GCP_GITHUB_URL/repos/demo/hello/issues/2/comments" | jq .id)"
until agent /repos/demo/hello/issues/2/comments | jq -er --arg m "<!-- sandcastle-reply: $c -->" '.[] | select(.body | endswith($m)) | .body'; do sleep 5; done   # … (`config_problems`): by comment
api /config | jq -c '{current: .current.id, pending: .pending.id}'      # the current one stays
gcloud run jobs executions list --job "$SANDCASTLE_GCP_CONVERGE_JOB" "${R[@]}" --format='value(metadata.name)' | sort | diff <(echo "$before") - && echo none   # none started: 6
default control main
```

9, 13 and 1, restarted by T2's pass with no command since the cancels:

```sh
wait1 one 2 | jq -r .status                                             # ready
logs1 one 2 'select(.event | test("execution_started|dead_holder|lock_released|apply_bundle"))'
# start 1, apply_bundle <P> replay false, dead_holder start 1 <x>, start 2, lock_released holder <x>, apply_bundle <P> replay true: 13, 9
env_names "$(execs one | tail -n 1 | cut -f1)"                          # no SANDCASTLE_GITHUB_TOKEN: 13
gcloud storage ls "gs://$SANDCASTLE_GCP_STATE_BUCKET/one/"              # default.tfstate alone: released
[[ "$(generation locked)" == "$gen" ]] && echo untouched               # untouched: another staging's record, 9
wait1 gone 2 | jq -r .status                                            # destroyed: 1
logs1 gone 2 'select(.event | test("execution_started|dead_holder|lock_released|destroy_bundle|finished"))'   # start 1 cancelled, start 2 by T2's pass, destroyed
```

14 and 15: a service the stack would make, made by hand and labelled for
`rem`, is outside its state; its import command, run from a clean
directory with the instance settings and the host's credentials, takes it
into the state:

```sh
stray() { gcloud run deploy "$SANDCASTLE_GCP_PREFIX-rem-$1" --image us-docker.pkg.dev/cloudrun/container/hello "${R[@]}" --quiet \
  --labels "sandcastle=rem,sandcastle-instance=$SANDCASTLE_GCP_PREFIX,sandcastle-stand=$SANDCASTLE_GCP_EPIC_ID" --max-instances 1 \
  --service-account "$SANDCASTLE_GCP_PREFIX-runtime@$SANDCASTLE_GCP_PROJECT.iam.gserviceaccount.com" --no-allow-unauthenticated; }
stray hello
api /stagings -d '{"name":"rem"}' | jq -c .seq                          # 1
wait1 rem 1 | jq -c '{status, cause: .attention.cause, resources: .attention.resources}'   # needs_attention, outside_state, one resource with import and delete: 14
imp="$(api /stagings/rem | jq -r '.attention.resources[0].import')"; echo "$imp"   # sandcastle import --settings /secrets/settings/settings.yaml --name rem --bundle <digest> '<address>' projects/…/services/<prefix>-rem-hello
(d="$(mktemp -d)" && cd "$d" &&
  gcloud secrets versions access latest --secret "$SANDCASTLE_GCP_PREFIX-settings" --project "$SANDCASTLE_GCP_PROJECT" >settings.yaml &&
  export GOOGLE_OAUTH_ACCESS_TOKEN="$(gcloud auth print-access-token)" PATH="$(dirname "$bin"):$PATH" &&
  eval "$(sed -e "s|/secrets/settings/settings.yaml|$d/settings.yaml|" -e "s|'<address>'|module.hello.google_cloud_run_v2_service.hello|" <<<"$imp")")   # Import successful!
gcloud storage cat "gs://$SANDCASTLE_GCP_STATE_BUCKET/rem/default.tfstate" | jq -r '.resources[] | select(.type == "google_cloud_run_v2_service") | .instances[0].attributes.name'   # <prefix>-rem-hello
aapi /stagings -d '{"name":"rem"}' | jq -c .seq; wait1 rem 2 | jq -r .status   # 2, ready: 15
```

## F. T3 to T4

```sh
t3="$(passed "$t2")"                                                    # T3's pass ended
wait1 three 1 | jq -c '{status, error}'                                 # failed at step start, its three dead starts named
cat three-2.cancel three-3.cancel; execs three                          # cancelled …, cancelled …; three executions, each ended
gcloud artifacts docker tags list "$SANDCASTLE_GCP_IMAGES_REPOSITORY/build" --format='value(tag)' | grep -c "${tag##*:}"   # 0: 2, removed by the remover T3's pass launched
```

16: another remnant of `rem`, deleted by its removal command:

```sh
stray stray
aapi /stagings -d '{"name":"rem"}' | jq -c .seq; wait1 rem 3 | jq -c '{status, delete: [.attention.resources[].delete]}'   # needs_attention: gcloud run services delete <prefix>-rem-stray --region … --project …
eval "$(api /stagings/rem | jq -r '.attention.resources[0].delete')"   # Deleted service
aapi /stagings -d '{"name":"rem"}' | jq -c .seq; wait1 rem 4 | jq -r .status   # ready: 16
t4="$(passed "$t3")"; execs three | wc -l; api /stagings/three | jq -r .status   # T4: 3, failed: no fourth start, 11
```

## G. 19, 2–3 minutes past T4

The fake GitHub's service gets a new revision; what it recorded is the
same before and after (a list compared by its earlier part: a pass may mint
the App a token meanwhile), and 48's criterion 13's route answers as
demo-agent:

```sh
away
toks() { gh /_stand/tokens | jq -c '[.tokens[] | {id, installation, revoked, scope}]'; }
k0="$(toks)"; d0="$(gh /_stand/hook-deliveries | jq -c '[.[].id]')"; p0="$(agent '/repos/demo/hello/pulls?state=all&per_page=100' | jq -c '[.[] | {number, state}]')"
gcloud run services describe "$SANDCASTLE_GCP_PREFIX-github" "${R[@]}" --format='value(status.latestReadyRevisionName)'   # <r1>
gcloud run services update "$SANDCASTLE_GCP_PREFIX-github" "${R[@]}" --update-env-vars WALK=49 --quiet
gcloud run services describe "$SANDCASTLE_GCP_PREFIX-github" "${R[@]}" --format='value(status.latestReadyRevisionName)'   # <r2>, another
toks | jq -e --argjson a "$k0" '.[:($a | length)] == $a' && echo tokens          # true, tokens: rem's and tok's among them, the revoked one revoked
gh /_stand/hook-deliveries | jq -e --argjson a "$d0" '[.[].id] | contains($a)' && echo deliveries   # true, deliveries (newest first): 6's comment among them
agent '/repos/demo/hello/pulls?state=all&per_page=100' | jq -c '[.[] | {number, state}]' | diff <(echo "$p0") - && echo pulls   # pulls
agent /repos/demo/infra-gcp | jq -r .default_branch                     # slow: the walk's move, as demo-agent
```

## H. 20, 21: the teardown

```sh
EPIC_ID="$SANDCASTLE_GCP_EPIC_ID" env SANDCASTLE_GCP_TEST_PROJECT=fixmate-r0 ./scripts/stack-down.sh   # the stack-down entry: gcp-down.sh's lines
# SANDCASTLE_GCP_INVENTORY: every kind =0 (the stagings' services, rem's strays among them, and the fake GitHub's state bucket),
# SANDCASTLE_GCP_LEFT=0: 20; SANDCASTLE_GCP_SPEND under 10.00 (SANDCASTLE_GCP_SPEND_ESTIMATED its estimated part): 21
```

The inventory block of [gcp.md](gcp.md#a-staging-create-to-destroy) then
counts `0`.
