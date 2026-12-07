# The Google Cloud stand

The counterpart of [the stand](README.md) in a Google Cloud project: an
instance of Sandcastle on Cloud Run, made by [`bootstrap/gcp`](../docs/gcp.md),
with the fake GitHub on Cloud Run beside it. It runs in the project
`SANDCASTLE_GCP_TEST_PROJECT` (`fixmate-r0`, decision 4), keyed by
`EPIC_ID` so that two run side by side; the host's `gcloud` gives the
credentials (`GOOGLE_OAUTH_ACCESS_TOKEN` from `gcloud auth
print-access-token`) and `tofu` applies the module. Staging operations are
not built on Google Cloud yet ([gcp](../docs/gcp.md#what-is-built-what-is-not)):
a create ends `failed`, naming the `Executor`.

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
digest; waits for `/v1/health` over HTTPS; approves the seeded config as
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
keeps its directory when something stays.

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
and the prefix (`SANDCASTLE_GCP_REGION`, `SANDCASTLE_GCP_PREFIX`); and the
attempt commands `SANDCASTLE_GCP_ATTEMPT_*`.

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

After `gcp-down.sh`, nothing of the prefix is left: the inventory lists
Cloud Run services and jobs in the stand's region, the scheduler's jobs,
the buckets and the soft-deleted ones (Cloud Storage's JSON API: `gcloud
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
