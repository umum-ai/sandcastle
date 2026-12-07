# Milestone 48's walk on the Google Cloud stand

The walk of milestone 48's criteria on [the Google Cloud stand](gcp.md),
from one start.

## From one start

One start serves the whole walk, its expiry included: `stack-up` with
`SANDCASTLE_GCP_TEST_PROJECT=fixmate-r0` and `SANDCASTLE_TTL` and
`SANDCASTLE_GCP_TTL` unset (the TTL is then 20 minutes; `t3.json`'s entry
now sets 49's 90, [gcp-walk-49.md](gcp-walk-49.md)); it ends with `stack-down`
and an empty inventory. The numbers are the epic's criteria. The budget is
50 minutes from `stack-up`'s return to the end of `stack-down`, in this
order (minutes from that return):

| When | What |
|---|---|
| 0–2 | 11 and 12 read from the block; `late` created and the stack's first approval approved on it (9 begins), then `late` is left alone |
| 2–17 | nobody calls `serve`: 8 read with `gcloud` alone, until `serve` has had no instance for a while (about 15 minutes after the last request) |
| 17 | 10: the create of `one` |
| 17–30 | 5, 6 and 7 on `one` |
| 20–27 | the first tick past `late`'s TTL (20 minutes after its create) destroys it |
| 30–40 | 2, 1 and 3 (`two`, `one`'s destroy, the next tick's removal), then 4 |
| 40–42 | 9 read on `late`, 13 |
| 42–50 | `stack-down`: 16 |

`one` and `two` each get a command within 20 minutes of their last, so
only `late` expires.

15 and 14, the spend, before the start. A limit below the spend starts
nothing (exit 3: no stand directory, no local `serve`, nothing new in the
project); the start that follows prints the spend against $10:

```sh
SANDCASTLE_GCP_SPEND_LIMIT=0.01 EPIC_ID=… SANDCASTLE_GCP_TEST_PROJECT=fixmate-r0 ./scripts/stack-up.sh; echo $?
# stack-up: the spend of fixmate-r0 so far is $… of the limit $0.01 (… estimated …; source: …)
# stack-up: the spend is unknown or has reached the limit: nothing started
# 3
EPIC_ID=… SANDCASTLE_GCP_TEST_PROJECT=fixmate-r0 ./scripts/stack-up.sh >block.env; set -a; . ./block.env; set +a
grep -E '^SANDCASTLE_GCP_(SPEND|IMAGE_BUILD|TTL|.*_(CPU|MEMORY)|.*_JOB)' block.env   # 14, 11, 12, the TTL, the jobs
```

11 is `_IMAGE_BUILD` with its GitHub Actions run and the wait for it; 12 the eight sizes (each
`SANDCASTLE_GCP_<SIZE>` to raise, e.g. `SANDCASTLE_GCP_CONVERGE_MEMORY=2Gi`,
then `stack-up` again: it applies the module again with it, and the walk's
report names the size and the failure that showed it).

9 begins at once, on a staging of its own: right after `stack-up` returns,
`late` is created; on a fresh stand its seq waits for the stack's first
approval, which is approved on it, and nothing touches `late` again (its
seq goes on to `ready` by itself). It expires 20 minutes after its create,
at the first tick past that, while the rest of the walk goes on:

```sh
api() { curl -sS "$SANDCASTLE_GCP_REST_URL$1" -H "Authorization: Bearer $SANDCASTLE_GCP_TOKEN" -H 'content-type: application/json' "${@:2}"; }
wait1() { api "/stagings/$1/wait?seq=$2&timeout_seconds=900"; }
date -u +%FT%TZ; api /stagings -d '{"name":"late"}' | jq -c .seq        # the walk's start; 1
id="$(wait1 late 1 | jq -r '.status, .approval.id' | tail -n 1)"          # awaiting_approval, its id
curl -sS -X POST --data-binary '' "$SANDCASTLE_GCP_REST_URL/approvals/$id" -H "Authorization: Bearer $SANDCASTLE_GCP_APPROVER_TOKEN" | jq -c .restarted   # [{"name":"late","seq":1}]
```

8, the tick. The Scheduler job runs the reconcile job every 5 minutes as
the service identity; each execution's log starts with `pass of sandcastle
reconcile process.<hex>`, then one line per thing the pass did (`nothing to
do` among them), and the execution succeeds:

```sh
R=(--project "$SANDCASTLE_GCP_PROJECT" --region "$SANDCASTLE_GCP_REGION")
gcloud scheduler jobs describe "$SANDCASTLE_GCP_SCHEDULER_JOB" --project "$SANDCASTLE_GCP_PROJECT" --location "$SANDCASTLE_GCP_REGION" \
  --format='value(schedule,httpTarget.uri,httpTarget.oauthToken.serviceAccountEmail)'   # */5 * * * *, …/jobs/<prefix>-reconcile:run, the service identity
gcloud run jobs executions list --job "$SANDCASTLE_GCP_RECONCILE_JOB" "${R[@]}"          # one per tick (and gcp-up's), each succeeded
logs() { gcloud logging read "resource.type=\"cloud_run_$1\" AND resource.labels.$2=\"$3\" ${4:+AND $4}" \
  --project "$SANDCASTLE_GCP_PROJECT" --freshness=2h --order=asc --format='value(textPayload)'; }
logs job job_name "$SANDCASTLE_GCP_RECONCILE_JOB" | tail -n 20
```

10, `serve` from zero. Idle for 15 minutes, `serve` has no instance
(Cloud Monitoring's `run.googleapis.com/container/instance_count` of the
service is 0); a create sent then is answered, and its converge execution
starts within seconds, before the next tick (compare the execution's
creation with the create and with the reconcile executions'):

```sh
gcloud run services describe "$SANDCASTLE_GCP_PREFIX-serve" "${R[@]}" --format='value(spec.template.metadata.annotations)'   # minScale absent or 0, maxScale 1, cpu-throttling true
date -u +%FT%TZ; api /stagings -d '{"name":"one"}' | jq -c .               # answered
gcloud run jobs executions list --job "$SANDCASTLE_GCP_CONVERGE_JOB" "${R[@]}" --format='value(name,metadata.creationTimestamp)' --limit 1
```

5 and 6, the reused build and the ref switch. `one`'s seq 1 waits for no
approval (the stack was trusted when `late`'s was approved) and goes
`ready`; an update to another ref builds once more; back to the first ref,
no build:

```sh
wait1 one 1 | jq -c '{status, link: .builds.hello.link}'                  # ready, B1's logUrl
api /stagings -d '{"name":"one","overrides":{"hello":"feature"}}' | jq -c .seq   # 2
wait1 one 2 | jq -c '{status, link: .builds.hello.link}'                  # ready, B2's logUrl
gcloud builds list "${R[@]}" --format='value(id)' | sort >before
api /stagings -d '{"name":"one","overrides":{"hello":"main"}}' | jq -c .seq      # 3
wait1 one 3 | jq -c '{status, built: .builds.hello.built, link: .builds.hello.link}'   # ready, false, B1's logUrl: 5
gcloud builds list "${R[@]}" --format='value(id)' | sort | diff before - && echo same   # same: 6
```

7, the changed local module. The stack's default branch moves to a commit
whose only change is `modules/run`; the next seq waits for approval, and
approving restarts that seq to `ready`:

```sh
curl -sS -u "stand:$SANDCASTLE_GCP_GITHUB_CREDENTIAL" -d branch=module-change \
  "$SANDCASTLE_GCP_GITHUB_URL/_stand/repos/demo/infra-gcp/default-branch" | jq -c .default_branch
api /stagings -d '{"name":"one","overrides":{"hello":"main"}}' | jq -c .seq      # 4
id="$(wait1 one 4 | jq -r '.status, .approval.id' | tail -n 1)"           # awaiting_approval, its id
curl -sS -X POST --data-binary '' "$SANDCASTLE_GCP_REST_URL/approvals/$id" -H "Authorization: Bearer $SANDCASTLE_GCP_APPROVER_TOKEN" | jq -c .restarted   # [{"name":"one","seq":4}]
wait1 one 4 | jq -r .status                                              # ready
```

2, two stagings of the same source: `two` with `one`'s refs; whether the
two digests match is recorded (a build's digest often differs with its
context's timestamps); after `one`'s destroy and its removal, `two`'s tag
and version stay, it still answers, and an update of it reaches `ready` on
that image:

```sh
api /stagings -d '{"name":"two","overrides":{"hello":"main"}}' | jq -c .seq; wait1 two 1 | jq -c '{status, digest: .builds.hello.digest}'
wait1 one 4 | jq -c '{digest: .builds.hello.digest}'                     # the same digest or not: record it
api /stagings/one -X DELETE | jq -c .seq; wait1 one 5 | jq -r .status      # destroyed
```

1 and 3, the removal by the deployer. The next tick's pass judges the
destroyed incarnation and launches the remover, an execution of the
converge job with no GitHub token; its log says what it removed:

```sh
logs job job_name "$SANDCASTLE_GCP_RECONCILE_JOB" | grep 'remover'      # launched the remover as execution <X>
gcloud run jobs executions describe <X> "${R[@]}" --format='value(spec.template.spec.serviceAccountName,status.succeededCount)'   # the deployer, 1
logs job job_name "$SANDCASTLE_GCP_CONVERGE_JOB" "labels.\"run.googleapis.com/execution_name\"=\"<X>\""   # removed … image sha256:…, its tags
gcloud artifacts docker tags list "$SANDCASTLE_GCP_IMAGES_REPOSITORY/build" --format='value(tag,version)'   # none of one's tags; two's tag and version stay
gcloud artifacts docker images list "$SANDCASTLE_GCP_IMAGES_REPOSITORY/build" --include-tags --format='value(version,tags)'   # no version left untagged by the removal
gcloud logging read 'protoPayload.serviceName="artifactregistry.googleapis.com" AND protoPayload.methodName:"Delete"' \
  --project "$SANDCASTLE_GCP_PROJECT" --freshness=2h --format='value(protoPayload.methodName,protoPayload.authenticationInfo.principalEmail)'   # the deployer
curl -sS "$(api /stagings/two | jq -r .urls.hello)"                       # two still answers: 2
api /stagings -d '{"name":"two","overrides":{"hello":"main"}}' | jq -c .seq; wait1 two 2 | jq -r .status   # ready
```

Google logs a tag's delete (`DeleteTag`) as an Admin Activity, always
written, and a version's (`DeleteVersion`) as a Data Access, written only
where the project enables Artifact Registry's Data Access logs: the audit
query shows the deployer's `DeleteTag` in any case, its `DeleteVersion`
only with those logs on; the listing of versions above is the evidence of
the versions' removal.

4, the service identity on Artifact Registry and Cloud Build: no binding
names it, at the project or on either repository:

```sh
sa="$SANDCASTLE_GCP_PREFIX-service@$SANDCASTLE_GCP_PROJECT.iam.gserviceaccount.com"
gcloud projects get-iam-policy "$SANDCASTLE_GCP_PROJECT" --flatten='bindings[].members' --filter="bindings.members:$sa" --format='value(bindings.role)'   # no artifactregistry, no cloudbuild
for repo in images instance; do gcloud artifacts repositories get-iam-policy "$SANDCASTLE_GCP_PREFIX-$repo" --location "$SANDCASTLE_GCP_REGION" \
  --project "$SANDCASTLE_GCP_PROJECT" --format=json | jq -r --arg m "serviceAccount:$sa" '.bindings[]? | select(.members | index($m)) | .role'; done   # nothing
```

9, the expiry, nobody calling: `late`, left alone since its create at the
walk's start, was past its TTL (20 minutes) well before now; the first
tick after that destroyed it. Its destroy seq's events name the process
that expired it, a name the reconcile job's log holds and no log of
`serve` does:

```sh
api /stagings/late | jq -c '{status, seq}'                               # destroyed, its last seq
by="$(api "/stagings/late/logs?seq=<that seq>" | jq -r '.events[] | select(.event == "expired") | .by')"; echo "$by"   # sandcastle reconcile process.<hex>
logs job job_name "$SANDCASTLE_GCP_RECONCILE_JOB" | grep -c "${by#sandcastle reconcile }"      # 1 or more
logs revision service_name "$SANDCASTLE_GCP_PREFIX-serve" | grep -c "${by#sandcastle reconcile }"   # 0
```

13, the fake GitHub keeps its memory through the walk. One instance with
CPU always allocated does not keep it: Cloud Run replaces an instance at
will (48's first walk saw two replacements in ten minutes, `Starting new
instance` in the service's log, with no change to the service). So the
fake keeps what it records in a bucket of the stand,
`<prefix>-github-state-<number>` (`fake-github --state-bucket`): each
change is read from it and written back only over the generation read, and
made again when another instance wrote meanwhile (Cloud Run may run the
old and the new one side by side for a moment). Whatever instance answers, `/_stand/tokens` still lists the first
executions' tokens (`late`'s among them, issued at the walk's start), and
the PRs, the moved default branch and the App's delivery log are those of
the walk. The `/_stand/` routes take the stand's credential (HTTP Basic);
the API's routes, `/repos/…` among them, take a GitHub token, here
demo-agent's (`SANDCASTLE_GCP_GITHUB_TOKEN`), never the stand's
credential:

```sh
gh() { curl -sS -u "stand:$SANDCASTLE_GCP_GITHUB_CREDENTIAL" -H 'Accept: application/json' "$SANDCASTLE_GCP_GITHUB_URL$1"; }   # the /_stand/ routes
agent() { curl -sS -H "Authorization: Bearer $SANDCASTLE_GCP_GITHUB_TOKEN" -H 'Accept: application/json' "$SANDCASTLE_GCP_GITHUB_URL$1"; }   # the API, as demo-agent
gh /_stand/tokens | jq -c '[.tokens[] | {id, issued_at}] | .[:2]'      # token 1 issued at the walk's start
gh /_stand/hook-deliveries | jq length                                 # the walk's deliveries
agent /repos/demo/infra-gcp | jq -r .default_branch                    # module-change, 7's move
logs revision service_name "$SANDCASTLE_GCP_PREFIX-github" | grep -c '^listening on'   # its instances' starts, one or more
b="$(gcloud storage buckets list --project "$SANDCASTLE_GCP_PROJECT" --filter="name:$SANDCASTLE_GCP_PREFIX-github-state" --format='value(name)')"
gcloud storage ls "gs://$b"                                            # gs://…/state.json
```

16, `stack-down`: `gcp-down.sh` prints the inventory, every kind `=0`
(`schedules` and `jobs`, the Scheduler job and the reconcile job, and
`buckets`, the fake GitHub's state bucket, among them), `SANDCASTLE_GCP_LEFT=0`, and the spend after the teardown with its
estimated part; the inventory block of [gcp.md](gcp.md#a-staging-create-to-destroy) then counts `0`.
