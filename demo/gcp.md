# The Google Cloud stand

The counterpart of [the stand](README.md) in a Google Cloud project: an
instance of Sandcastle on Cloud Run, made by [`bootstrap/gcp`](../docs/gcp.md),
with the fake GitHub on Cloud Run beside it. It runs in the project
`SANDCASTLE_GCP_TEST_PROJECT` (`fixmate-r0`, decision 4), keyed by
`EPIC_ID` so that two run side by side; the host's `gcloud` gives the
credentials (`GOOGLE_OAUTH_ACCESS_TOKEN` from `gcloud auth
print-access-token`) and `tofu` applies the module. A one-service staging
goes from create to destroy there ([a staging](#a-staging-create-to-destroy));
what is not built on Google Cloud yet refuses by name
([gcp](../docs/gcp.md#what-is-built-what-is-not)).

## Up and down

```sh
EPIC_ID=… SANDCASTLE_GCP_TEST_PROJECT=fixmate-r0 ./scripts/gcp-up.sh >gcp.env
EPIC_ID=… SANDCASTLE_GCP_TEST_PROJECT=fixmate-r0 ./scripts/gcp-down.sh
```

`stack-up.sh` and `stack-down.sh` run them after the local stand when
`SANDCASTLE_GCP_TEST_PROJECT` is set (the `stack-up` and `stack-down`
entries of `t3.json` set it): `stack-up` then prints the local stand's
main lines and the whole of `gcp.env` (`scripts/stack-lib/gcp.sh`,
`gcp_block`), its log in the stand's directory.

Before either stand starts, `stack-up` measures the project's spend and
prints it on stderr against the limit, `SANDCASTLE_GCP_SPEND_LIMIT`
(dollars, 10 when unset: decision 18's $10, which a value may lower and
never raise; above 10 is refused, exit 2); a spend at or past the limit,
or one it cannot measure, starts nothing, neither the local stand nor this
one (exit 3); that one measure decides for both, `gcp-up.sh` taking it
from `stack-up` rather than measuring again, so that no refusal comes once
the local stand runs. Run alone, `gcp-up.sh` measures it first. The spend
is Google's billing data where the `gcloud` account can read it, plus an
estimate at Google's published prices of what that data does not cover
yet; otherwise all of it is that estimate; the output names the estimated
part (`scripts/stack-lib/gcp-spend.sh`). The billing data is the Cloud
Billing export to BigQuery: the table `SANDCASTLE_GCP_BILLING_TABLE`
(`<project>.<dataset>.<table>`) when set, else the first standard usage
cost export (`gcp_billing_export_v1_*`) in a dataset of the project, read
with `bq` (all its rows: `--max_rows`, and an answer with fewer rows than
it counts is a spend that cannot be measured): the project's cost with its
credits, and of Cloud Run's and Cloud Build's since milestone 46's first
stand (2026-12-07) the usage too, by its billing window (the clock hour the
export reports it in) and its unit (`usage.unit`), the rest as a whole. The
estimate covers all of Cloud Run and Cloud Build since that day: Cloud
Run's vCPU-seconds and GiB-seconds from Cloud Monitoring
(`run.googleapis.com/container/cpu/allocation_time` and
`.../memory/allocation_time` of every service and job, so each at its own
size, summed by the minute; their last minutes not yet visible) at the
request-based $0.000024 and $0.0000025, and each build of Cloud Build's
history (the global one and the region's, each named) by its minutes,
rounded up, at its machine's build-minute price ($0.006 the default,
$0.016 `E2_HIGHCPU_8`, $0.064 `E2_HIGHCPU_32`), a running build until now,
spread over the hours it ran in. Each charge counts once: the billed
dollars all count, and of the usage measured in a window only what its
billed usage in the same unit does not reach is added, at the estimate's
price (Cloud Run's vCPU as `seconds`, its memory as `byte-seconds`, Cloud
Build's `seconds` of each machine class, which the export's SKU names as
the history's `machineType` does: of two machine types in one hour with
one billed, the other is estimated at its own price). That the SKUs'
names carry the machine's size (`32`, `8`, `medium`) is unverified: QA
reads them in the export. Google exports usage late and in no order, so a window
it holds nothing or part of has the rest estimated, whatever later window
it holds already. That the export names these units is unverified: usage
it bills in another unit matches nothing, and is estimated besides.
Free tiers are not deducted and the estimate
is rounded up to the cent: it errs high. Storage, Artifact Registry,
Secret Manager, Scheduler and logging, cents at most, are not estimated
(the billing data counts them once it has them). A failed read of the
build history, or of Monitoring or an answer of it in part
(`executionErrors`, `unreachable`, a next page), is a
spend that cannot be measured. The stand's TTL (its config's
`limits.ttl`) is 45 minutes unless `SANDCASTLE_TTL` is set, so that one
start serves a whole walk, its expiry included; the `stack-up` entry of
`t3.json` sets none. Each size is `SANDCASTLE_GCP_<SIZE>`, unset for its
default: `SERVE_CPU` / `SERVE_MEMORY` (1 / 512Mi), `RECONCILE_CPU` /
`RECONCILE_MEMORY` (1 / 512Mi), `CONVERGE_CPU` / `CONVERGE_MEMORY` (1 /
1Gi), `GITHUB_CPU` / `GITHUB_MEMORY` (1 / 512Mi, the fake GitHub); to
raise one, e.g. `SANDCASTLE_GCP_CONVERGE_MEMORY=2Gi`, start with it set.
A malformed value (a CPU not like `1`, `0.5` or `1000m`, a memory not like
`512Mi` or `1Gi`, an empty one) is refused before anything starts, exit 2;
whether Cloud Run supports a well-formed size, and in that combination
(e.g. `0Mi`, or a memory too large for the CPU), Cloud Run checks when it
deploys it, and a size it refuses fails that step of `gcp-up.sh`, exit 1.

`gcp-up.sh`, in order: refuses while a resource of its prefix
(`sc-` and 8 hex of the key's SHA-256) belongs to another key; makes the
stand's secrets under its directory
(`~/.local/state/sandcastle/gcp/<project>/<key>`: the App's key pair, the
client and webhook secrets, the stand's credential, random tokens of the
demo accounts); applies the module's first step (the image null) from a
copy of it there, its state there too; stages the image's sources there
(`src/`, with the control repository at `src/.stand/control`, so two keys
starting at once each build their own) and builds the image on Cloud Build for `linux/amd64`
(skipped when the image of the same inputs is in the repository; pushed by
its digest from the host when it is kept there, below); deploys the fake
GitHub on Cloud Run (`<prefix>-github`, its own account and secrets,
outside the module's state); applies the second step with the image by
digest; waits for `/v1/health` over HTTPS; runs the reconcile job once
and waits for it (`gcloud run jobs execute … --wait`: `serve` runs no
reconciler on `gcp`, and that pass finds the seeded config rather than the
first tick); approves the seeded config as
the approver; grants the host's `gcloud` account Token Creator on the
converge identity (the stand's grant, outside the module) and waits until
it can act as it; and prints `gcp.env`. Everything it makes carries the
label `sandcastle-stand=<key>` (a service account: its description).

The control repository's one config (`main`, `gcp_control`) stages one
built service, `hello` of `demo/hello`, with Google Cloud's example stack,
`stack/` of `demo/infra-gcp`: a Cloud Run service
`<prefix>-<staging>-hello` running the built image by digest as the runtime
identity, public with the invoker check off, its URL in `urls.hello` and its
probe on the commit SHA. The config's `env` gives the stack the instance
(`TF_VAR_instance`, the prefix), the project, the region, the runtime
identity and the labels `{"sandcastle-stand" = "<key>"}`; the service
carries them beside `sandcastle=<staging>` and
`sandcastle-instance=<prefix>`.

The instance's image is kept on the host, an OCI layout under
`~/.local/state/sandcastle/gcp-images/<tag>` (`crane pull`, its tag the hash
of the image's inputs), outside every key's directory and project: a start
whose repository lacks it, after a teardown, pushes it from there with the
same digest (`crane push`) instead of building it. Up, down, up with the
same inputs submits one build (the image's mode bits and symlink targets
are in its tag). An image unused for two weeks goes, but the last one of
each key (`gcp-images/last/<project>/<key>` names its tag) stays.

`gcp-down.sh` removes, by kind and without the module's state, what that
label selects: the instance's Cloud Scheduler jobs (first, so no tick
starts a job; their description is `sandcastle-stand=<key>`), Cloud Run
jobs (so no execution makes a service after the services are listed) and services, the stagings' among them, the buckets with every object
version, the Artifact Registry repositories, the secrets, the project
bindings of its service accounts (their `deleted:` forms too), the accounts
(the stand's grant goes with the converge identity); then the stand's
directory. What the stagings made goes with them: their services by the
key's label, their IaC states and locks with the state bucket, their build
sources with the source bucket, their images with the images repository.
It works after a partial start, leaves the project's APIs enabled, the
image kept on the host and anything of another key alone; it exits 1 and
keeps its directory when something stays. Then it lists each kind again,
and that inventory decides: anything the key still owns, or a kind it could
not list again, fails it (exit 1) and keeps its directory. It
prints, `eval`-able, `SANDCASTLE_GCP_INVENTORY` (`<kind>=<count>` of what
the key still owns: `schedules`, the Scheduler job, `jobs`, the converge
and reconcile jobs, and `tags`, the instance's tag key, among them; each
one left is named on stderr),
`SANDCASTLE_GCP_LEFT` (their sum, 0 only when every kind was listed and
nothing of the stand remains; `unknown`, and that kind `<kind>=unknown`, when
a kind could not be listed) and
the spend after the teardown (`SANDCASTLE_GCP_SPEND*` as below); a spend it
cannot measure fails it.

## What it prints

`eval`-able `KEY=value` lines (`gcp_env`): `SANDCASTLE_GCP_URL` (serve's
Cloud Run URL) with `_MCP_URL`, `_REST_URL` and `_HEALTH_URL`;
`SANDCASTLE_GCP_GITHUB_URL` and `SANDCASTLE_GCP_GITHUB_CREDENTIAL` (the
password of HTTP Basic, any user name, on the fake GitHub's `/_stand/`
routes, its sign-in form and its issue and PR pages); the GitHub and
Sandcastle tokens of demo-agent (`_GITHUB_TOKEN`, `_TOKEN`) and of the
approver (`_APPROVER_GITHUB_TOKEN`, `_APPROVER_TOKEN`); the converge
identity, the Store's bucket, the App key's secret; the state bucket
(`SANDCASTLE_GCP_STATE_BUCKET`), the images repository
(`SANDCASTLE_GCP_IMAGES_REPOSITORY`, `<region>-docker.pkg.dev/<project>/<prefix>-images`)
and the converge job (`SANDCASTLE_GCP_CONVERGE_JOB`), beside the region
and the prefix (`SANDCASTLE_GCP_REGION`, `SANDCASTLE_GCP_PREFIX`); the
attempt commands `SANDCASTLE_GCP_ATTEMPT_*` (in `gcp.env` alone, not in
`stack-up`'s block); the spend: `SANDCASTLE_GCP_SPEND` (dollars, two
decimals), `_SPEND_ESTIMATED` (the part of it that is an estimate),
`_SPEND_SOURCE` (`billing`, `billing+estimate` or `estimate`) and
`_SPEND_LIMIT`; `SANDCASTLE_GCP_TTL`; `SANDCASTLE_GCP_RECONCILE_JOB` (the
Cloud Run job of `sandcastle reconcile`: its executions' logs are the
passes', `gcloud run jobs execute "$SANDCASTLE_GCP_RECONCILE_JOB" --project
"$SANDCASTLE_GCP_PROJECT" --region "$SANDCASTLE_GCP_REGION" --wait` runs one
by hand) and
`SANDCASTLE_GCP_SCHEDULER_JOB` (the Cloud Scheduler job that runs it every
5 minutes); `SANDCASTLE_GCP_IMAGE` (the sandcastle image by digest),
`_IMAGE_BUILD` (`built` by this start, or `reused`: found in the repository
or pushed from the host), `_IMAGE_BUILD_ID` and `_IMAGE_BUILD_DURATION`
(the Cloud Build build that made it, its duration in seconds such as
`431s`, Cloud Build's own start to finish: from the Build `gcloud builds
submit --region=global` returns when this start built it, else from the
global history by the image's tag, which outlives a teardown; either is
recorded as `build` in the image's layout kept on the host, which says it
when the history cannot be read or holds nothing of it, as for an image
another key built; `unknown` when no record of it is left); and the deployed sizes
`SANDCASTLE_GCP_<SIZE>` of each name above. Its stderr says the spend
first, then the image's build and the sizes.

The fake GitHub moves `demo/infra-gcp`'s default branch to `module-change`,
a commit whose only change is the stack's local module (`modules/run`), and
back to `main`:

```sh
curl -sS -u "stand:$SANDCASTLE_GCP_GITHUB_CREDENTIAL" -d branch=module-change \
  "$SANDCASTLE_GCP_GITHUB_URL/_stand/repos/demo/infra-gcp/default-branch"   # {"full_name":"demo/infra-gcp","default_branch":"module-change","sha":…}
```

## The walk

```sh
set -a; . ./gcp.env; set +a
curl -sS "$SANDCASTLE_GCP_HEALTH_URL"                                   # {"status":"ok"}
curl -sS "$SANDCASTLE_GCP_REST_URL/config" -H "Authorization: Bearer $SANDCASTLE_GCP_TOKEN" | jq -c .current   # {"id":…,"commit":…}
mcp() { curl -sS -o /dev/null -w '%{http_code}\n' "$SANDCASTLE_GCP_MCP_URL" -H 'content-type: application/json' \
  -H 'accept: application/json, text/event-stream' -H 'mcp-protocol-version: 2026-07-28' -H 'mcp-method: tools/list' "$@" \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientInfo":{"name":"walk","version":"0"},"io.modelcontextprotocol/clientCapabilities":{}}}}'; }
mcp                                                                     # 401
mcp -H "Authorization: Bearer $SANDCASTLE_GCP_TOKEN"                    # 200
# the converge identity's attempts: trust/ and config/ refused, the App key refused, elsewhere allowed
eval "$SANDCASTLE_GCP_ATTEMPT_TRUST"; echo $?                           # nonzero: does not have permission
eval "$SANDCASTLE_GCP_ATTEMPT_CONFIG"; echo $?                          # nonzero
eval "$SANDCASTLE_GCP_ATTEMPT_APP_KEY"; echo $?                         # nonzero: PERMISSION_DENIED
eval "$SANDCASTLE_GCP_ATTEMPT_STORE"; echo $?                           # 0
gcloud storage buckets get-iam-policy "gs://$SANDCASTLE_GCP_STORE_BUCKET" --format=json | jq '.bindings[] | select(.condition)'   # the deployer's objectAdmin, excluding trust/ and config/
gcloud secrets get-iam-policy "$SANDCASTLE_GCP_APP_KEY_SECRET" --project "$SANDCASTLE_GCP_PROJECT"   # the service identity alone
# the fake GitHub's controls and forms: 401 without the credential, 200 with it
# (the sign-in form as serve's sign-in asks for it: the App's client id, serve's callback)
signin="/login/oauth/authorize?client_id=Iv23.sandcastle-stand&redirect_uri=$(jq -rn --arg u "$SANDCASTLE_GCP_URL/oauth/callback" '$u|@uri')"
for p in /_stand/api-reads "$signin" /demo/hello/issues/1; do
  curl -sS -o /dev/null -w "$p %{http_code} " "$SANDCASTLE_GCP_GITHUB_URL$p"
  curl -sS -o /dev/null -w "%{http_code}\n" -u "stand:$SANDCASTLE_GCP_GITHUB_CREDENTIAL" "$SANDCASTLE_GCP_GITHUB_URL$p"
done                                                                    # 401 200, three times
```

The Sandcastle tokens live an hour; a new one is a token exchange of the
GitHub token, as on the local stand.

## A staging, create to destroy

The stand's config stages `hello` with the example stack: a create waits
for the stack's approval, an approval restarts it to `ready` (its image on
Cloud Build, its service on Cloud Run, its state and lock in the state
bucket), every execution reads GitHub with a token of its own, and a
destroy leaves nothing labelled. In bash, after the walk above:

```sh
api() { curl -sS "$SANDCASTLE_GCP_REST_URL$1" -H "Authorization: Bearer $SANDCASTLE_GCP_TOKEN" -H 'content-type: application/json' "${@:2}"; }
wait1() { api "/stagings/walk/wait?seq=$1&timeout_seconds=900"; }
api /stagings -d '{"name":"walk"}' | jq -c .                              # {"name":"walk","seq":1,…}
id="$(wait1 1 | jq -r .approval.id)"; echo "$id"                         # awaiting_approval: the stack's approval id
curl -sS -X POST --data-binary '' "$SANDCASTLE_GCP_REST_URL/approvals/$id" -H "Authorization: Bearer $SANDCASTLE_GCP_APPROVER_TOKEN" | jq -c .restarted   # [{"name":"walk","seq":1}]; the empty body's length, or Cloud Run answers 411
# while its events show the apply started: Sandcastle's record, beside the native lock's object
gcloud storage cat "gs://$SANDCASTLE_GCP_STATE_BUCKET/walk/sandcastle.lock"   # {"ID":…,"Who":"<execution>",…,"Operation":"sandcastle",…}
wait1 1 | jq -c '{status, urls, link: .builds.hello.link}'               # ready, the service's URL, Cloud Build's logUrl as it is
curl -sS "$(api /stagings/walk | jq -r .urls.hello)"                       # the service answers
gcloud storage ls "gs://$SANDCASTLE_GCP_STATE_BUCKET/walk/"               # default.tfstate alone: the lock released
api '/stagings/walk/logs?seq=1' | jq -c '.events[] | select(.links or .image)'   # the image event's link is the logUrl as above, unprefixed; the apply's opens its output
gcloud run jobs executions list --job "$SANDCASTLE_GCP_CONVERGE_JOB" --region "$SANDCASTLE_GCP_REGION" --project "$SANDCASTLE_GCP_PROJECT"   # one per start, each completed
link="$(api /stagings/walk | jq -r .builds.hello.link)"; build="${link##*/}"; build="${build%%\?*}"
gcloud builds describe "$build" --region "$SANDCASTLE_GCP_REGION" --project "$SANDCASTLE_GCP_PROJECT" --format='value(status,results.images[0].name,results.images[0].digest)'   # SUCCESS, <images>/build:<attempt>, the digest of builds.hello
curl -sS -u "stand:$SANDCASTLE_GCP_GITHUB_CREDENTIAL" -H 'accept: application/json' "$SANDCASTLE_GCP_GITHUB_URL/_stand/tokens" \
  | jq -c '.tokens[] | select(.scope) | {scope, repos_read}'               # one per execution: contents read on the config's repositories, read only those
api /stagings/walk -X DELETE | jq -c .                                    # seq 2
wait1 2 | jq -r .status                                                   # destroyed
gcloud storage ls "gs://$SANDCASTLE_GCP_STATE_BUCKET/walk/"               # nothing: state and lock gone
gcloud run services list --region "$SANDCASTLE_GCP_REGION" --project "$SANDCASTLE_GCP_PROJECT" --filter='metadata.labels.sandcastle=walk' --format='value(metadata.name)'   # nothing
```

The epic's criteria, by line: 1 the create, its approval and `ready` with
the URL that answers; 2 the executions and `gcloud builds describe` (the
service's image is `<images>/build@<digest>`: `gcloud run services
describe`); 3 the lock object during the apply, the state alone after;
4 the build link in the result and in `logs`; 5 the destroy, the empty
prefix and no labelled service; 6 `/_stand/tokens`; 7 the inventory below.
A destroy mints no token: `/_stand/tokens` shows none for its execution.
A process's identity (`process.<hex>`) and its record are in the Store
(`gcloud storage ls "gs://$SANDCASTLE_GCP_STORE_BUCKET/processes/"`), each
launch's record at `launches/<key>`, naming its execution.

After `gcp-down.sh`, nothing of the prefix is left: the inventory lists
Cloud Run services and jobs in the stand's region, the scheduler's jobs,
the project's tag keys, the buckets and the soft-deleted ones (Cloud Storage's JSON API: `gcloud
storage buckets list` takes no `--soft-deleted`), the Artifact Registry
repositories, the secrets, the service accounts and the project's IAM
members, and prints how many name the prefix. A kind whose API is not in
the project's enabled list is empty; any other failed listing ends it
nonzero with no count. Run it in bash (a pasted function in zsh would mask
a failure):

```sh
bash -s fixmate-r0 europe-west1 sc-… <<'SH'   # the prefix gcp-up printed (SANDCASTLE_GCP_PREFIX)
(
  set -euo pipefail
  p=$1 r=$2 x=$3 t="$(mktemp)"
  trap 'rm -f "$t"' EXIT
  apis="$(gcloud services list --enabled --project "$p" --format='value(config.name)' </dev/null)"
  on() { grep -qx "$1.googleapis.com" <<<"$apis"; }
  {
    if on run; then
      gcloud run services list --project "$p" --region "$r" --format='value(metadata.name)'
      gcloud run jobs list --project "$p" --region "$r" --format='value(metadata.name)'
    fi
    if on cloudscheduler; then gcloud scheduler jobs list --project "$p" --location "$r" --format='value(name)'; fi
    if on cloudresourcemanager; then gcloud resource-manager tags keys list --parent "projects/$p" --format='value(shortName)'; fi
    if on storage; then
      gcloud storage buckets list --project "$p" --format='value(name)'
      token="$(gcloud auth print-access-token)" page=""
      while :; do   # every page: a failed one fails the inventory
        json="$(curl -fsS -G -H "Authorization: Bearer $token" --data-urlencode "project=$p" \
          --data-urlencode softDeleted=true --data-urlencode 'fields=items(name),nextPageToken' \
          ${page:+--data-urlencode "pageToken=$page"} https://storage.googleapis.com/storage/v1/b)"
        jq -r '.items[]?.name' <<<"$json"
        page="$(jq -r '.nextPageToken // empty' <<<"$json")"
        [[ -n "$page" ]] || break
      done
    fi
    if on artifactregistry; then gcloud artifacts repositories list --project "$p" --location "$r" --format='value(name)'; fi
    if on secretmanager; then gcloud secrets list --project "$p" --format='value(name)'; fi
    if on iam; then gcloud iam service-accounts list --project "$p" --format='value(email)'; fi
    gcloud projects get-iam-policy "$p" --format=json | jq -r '.bindings[].members[]'
  } </dev/null >"$t"
  grep -c -- "$x" "$t" || true
)
SH
```

Its exit status is the block's: 0 after the count `0`, nonzero with no
count when a listing failed.
`stack_lib::gcp_walk` runs this block and the approval's POST above as
they are written here, on the shims of `gcloud` and `curl`: up, down, up,
down with one build and a count of `0` after each teardown, a disabled API
counted as empty, a failed listing ending it with no count.

## Milestone 48's walk, from one start

One start serves the whole walk, its expiry included: `stack-up` with
`SANDCASTLE_GCP_TEST_PROJECT=fixmate-r0` and `SANDCASTLE_TTL` unset (the
TTL is then 45 minutes, `SANDCASTLE_GCP_TTL`); it ends with `stack-down`
and an empty inventory. The numbers are the epic's criteria.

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

11 is `_IMAGE_BUILD` with its id and duration; 12 the eight sizes (each
`SANDCASTLE_GCP_<SIZE>` to raise, e.g. `SANDCASTLE_GCP_CONVERGE_MEMORY=2Gi`,
then `stack-up` again: it applies the module again with it, and the walk's
report names the size and the failure that showed it).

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
api() { curl -sS "$SANDCASTLE_GCP_REST_URL$1" -H "Authorization: Bearer $SANDCASTLE_GCP_TOKEN" -H 'content-type: application/json' "${@:2}"; }
wait1() { api "/stagings/$1/wait?seq=$2&timeout_seconds=900"; }
date -u +%FT%TZ; api /stagings -d '{"name":"one"}' | jq -c .               # answered
gcloud run jobs executions list --job "$SANDCASTLE_GCP_CONVERGE_JOB" "${R[@]}" --format='value(name,metadata.creationTimestamp)' --limit 1
```

5 and 6, the reused build and the ref switch. `one` waits for the stack's
approval (the first create on a fresh stand), then goes `ready`; an update
to another ref builds once more; back to the first ref, no build:

```sh
id="$(wait1 one 1 | jq -r .approval.id)"
curl -sS -X POST --data-binary '' "$SANDCASTLE_GCP_REST_URL/approvals/$id" -H "Authorization: Bearer $SANDCASTLE_GCP_APPROVER_TOKEN" | jq -c .restarted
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

9, the expiry, nobody calling: `two` is left alone past its TTL (45
minutes from its last command); the first tick after that destroys it. Its
destroy seq's events name the process that expired it, a name the
reconcile job's log holds and no log of `serve` does:

```sh
api /stagings/two | jq -c '{status, seq}'                                # destroyed, its last seq
by="$(api "/stagings/two/logs?seq=<that seq>" | jq -r '.events[] | select(.event == "expired") | .by')"; echo "$by"   # sandcastle reconcile process.<hex>
logs job job_name "$SANDCASTLE_GCP_RECONCILE_JOB" | grep -c "${by#sandcastle reconcile }"      # 1 or more
logs revision service_name "$SANDCASTLE_GCP_PREFIX-serve" | grep -c "${by#sandcastle reconcile }"   # 0
```

13, the fake GitHub keeps its memory through the walk (one instance, CPU
always allocated): `/_stand/tokens` still lists the first executions'
tokens, and the PRs and the App's delivery log are those of the start.

16, `stack-down`: `gcp-down.sh` prints the inventory, every kind `=0`
(`schedules` and `jobs`, the Scheduler job and the reconcile job, among
them), `SANDCASTLE_GCP_LEFT=0`, and the spend after the teardown with its
estimated part; the inventory block above then counts `0`.
