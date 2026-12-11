# The Google Cloud stand

The counterpart of [the stand](README.md) in a Google Cloud project: an
instance of Sandcastle on Cloud Run, made by [`bootstrap/gcp`](../docs/gcp.md),
with the fake GitHub on Cloud Run beside it. It runs in the project
`SANDCASTLE_GCP_TEST_PROJECT` (`fixmate-r0`, decision 4), keyed by
`EPIC_ID` so that two run side by side; the host's `gcloud` gives the
credentials (`GOOGLE_OAUTH_ACCESS_TOKEN` from `gcloud auth
print-access-token`, minted again right before each use that follows a
step which may outlast it: each `apply`, each `crane` call after the
image's build, each measure of the spend) and `tofu` applies the module. A two-service staging
goes from create to destroy there ([a staging](#a-staging-create-to-destroy)),
its asset bundle and its migration included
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
one (exit 75, as every stop for what only the owner gives: a program that
started the stand then asks the owner and builds nothing again); that one measure decides for both, `gcp-up.sh` taking it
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
spend that cannot be measured. The stand's number of live stagings (its
config's `limits.stagings`) is `SANDCASTLE_GCP_STAGINGS` when set, else
the local stand's (`SANDCASTLE_STAGINGS`); its TTL and expiry interval are
the local stand's, the product's defaults (72h, 5m) unless set: QA waits
for no expiry (decision 21); a malformed one is refused, exit 2. The
`stack-up` entry of `t3.json` sets 10 stagings and no timer. `gcp.env`
prints the number, so a second `gcp-up.sh` with the same inputs starts the
same config
(and finds its image). Each size is `SANDCASTLE_GCP_<SIZE>`, unset for its
default: `SERVE_CPU` / `SERVE_MEMORY` (1 / 512Mi), `RECONCILE_CPU` /
`RECONCILE_MEMORY` (1 / 512Mi), `CONVERGE_CPU` / `CONVERGE_MEMORY` (1 /
1Gi), `ROOTS_CPU` / `ROOTS_MEMORY` (1 / 512Mi, the roots job), `GITHUB_CPU` / `GITHUB_MEMORY` (1 / 512Mi, the fake GitHub); to
raise one, e.g. `SANDCASTLE_GCP_CONVERGE_MEMORY=2Gi`, start with it set.
A malformed value (a CPU not like `1`, `0.5` or `1000m`, a memory not like
`512Mi` or `1Gi`, an empty one) is refused before anything starts, exit 2;
whether Cloud Run supports a well-formed size, and in that combination
(e.g. `0Mi`, or a memory too large for the CPU), Cloud Run checks when it
deploys it, and a size it refuses fails that step of `gcp-up.sh`, exit 1.

`gcp-up.sh`, in order: refuses (exit 1, nothing made) while the image's
inputs (below) have uncommitted changes (`scripts/image-tag.sh`: the image is
built from the commit), naming them; refuses while a resource of its prefix
(`sc-` and 8 hex of the key's SHA-256) belongs to another key; makes the
stand's secrets under its directory
(`~/.local/state/sandcastle/gcp/<project>/<key>`: the App's key pair, the
client and webhook secrets, the stand's credential, random tokens of the
demo accounts, the value of the stand's env secret); resolves the instance's image (below: the instance's
repository holds it from an earlier start, or its digest on ghcr, asked of
GitHub Actions and waited for when ghcr lacks it), before anything changes
in the project; enables Secret Manager and Cloud Storage and creates the stand's env secret,
the Secret Manager secret `<prefix>-env-demo-secret` (labelled
`sandcastle-stand=<key>`, its value a version of the random one it made; one
of that name labelled otherwise stops the start, nothing written to it), and applies the module's first step (the
image null) from a copy of it there, its state there too, with that secret
as the module's `env_secrets`, so that the converge identity reads its value
and `serve` its metadata (it is an adopter's secret to the module, outside
its state, and its `env-` is in no name of the instance's own secrets,
`<prefix>-settings` and the rest of `secrets.tf`'s `own_files`); places
the stand's private package (random, made once in the stand's directory)
as the object `stand/package.txt` of the source bucket the module made,
which the builder reads; before the module's first step, writes the
stand's shared state, the one the config's `read_state` lists, in a bucket
of its own, `<prefix>-shared-state-<number>` (labelled
`sandcastle-stand=<key>` from its creation, as the fake GitHub's state's
bucket; an existing bucket of that name labelled otherwise stops the start,
nothing written to it), as the `gcs` backend's object `shared/default.tfstate`: a state
of format version 4 whose one output, `greeting`, is `hello from the
shared state of <key>`; the source `gs://<prefix>-shared-state-<number>/shared`
is the module's variable `read_state` (`cloud.gcp.read_state` of the
settings) and the config's `read_state`, and the example stack shows the
greeting on the site's page `shared.html`; before that step too, makes the
bucket of the long-lived roots' states, the module's `root_states`
([gcp-roots.md](gcp-roots.md#the-states-and-the-repository)); copies the image into the instance's
repository by its digest from ghcr (skipped when the repository
holds the image of the same inputs); deploys the fake
GitHub on Cloud Run (`<prefix>-github`, its own account and secrets, the
control repository's config among them (the secret `<prefix>-control`,
which the image's `/stand/control/demo/control/main/sandcastle.yaml` links
to, so that two keys starting at once each serve their own, and the code of
`demo/platform`'s roots, linked the same way),
and its state in a bucket of its own, `<prefix>-github-state-<number>`
(`fake-github --state-bucket`), which only its account reads and writes:
Cloud Run replaces its instance at will, and the replacement reads it back,
the commits its merges and pushes made and the branches they moved included;
outside the module's state); applies the second step with the image by
digest; waits for `/v1/health` over HTTPS; runs the reconcile job once
and waits for it (`gcloud run jobs execute … --wait`: `serve` runs no
reconciler on `gcp`, and that pass finds the seeded config rather than the
first tick); approves the seeded config as
the approver; grants the host's `gcloud` account Token Creator on the
converge identity and on the roots identity (the stand's grants, outside the
module) and waits until it can act as each; opens the roots example's two pull
requests and waits for their replies ([gcp-roots.md](gcp-roots.md#what-the-start-prints));
and prints `gcp.env`, `SANDCASTLE_GCP_APPROVE` among it:
the approver's step on a staging that waits for approval, the first
staging of the example among them, REST's equivalent of the local
stand's, `curl -sS -X POST --data-binary '' "<serve>/v1/approvals/<id>" -H
"Authorization: Bearer $SANDCASTLE_GCP_APPROVER_TOKEN"` (demo-approver's
token, `<id>` the result block's `approval.id`), which its last line on
stderr says too. Everything it makes carries the
label `sandcastle-stand=<key>` (a service account: its description).

The control repository's config (`main`, `gcp_control`) lists `demo/platform`
among `repos` and its two roots as `roots`, and stages two
services with Google Cloud's example stack, `stack/` of `demo/infra-gcp`
(its `env_secrets` maps the stack's variable `demo_secret`, by
`TF_VAR_demo_secret`, to that secret, and the site service also serves a
page `proof.html` with the first 12 hex of its SHA-256, never the secret):
the built service `hello` of `demo/hello` (its build given the build secret
`pkg_token`, `builder-access-token`, and the package's media URL,
`https://storage.googleapis.com/storage/v1/b/<source bucket>/o/stand%2Fpackage.txt?alt=media`,
as the build arg `PKG_URL`: it fetches the package with `RUN
--mount=type=secret,id=pkg_token` and the token as a bearer token, and its
page shows `package: <content>`, never the token), a Cloud Run service
`<prefix>-<staging>-hello` running the built image by digest, its URL in
`urls.hello` and its probe on the commit SHA; and the asset service `site`
of `demo/site` (as on the local stand: its `assets` stage, templated with
the staging's name), a Cloud Run service `<prefix>-<staging>-site` of a
static server (`mirror.gcr.io/library/busybox`'s `httpd`), its URL in
`urls.site` and its probe on `Assets of <staging>`. Both run as the
runtime identity, public with the invoker check off. The stack reads the
files of `assets.site`, the directory converge pulled the asset bundle
into, and passes each into the service in an env var of its own (its path
and contents, base64); the container writes them into its document root
at its start. So the bundle is bounded by Cloud Run's limits on a
container's env vars ([quotas](https://cloud.google.com/run/quotas): at
most 1000 variables, each at most 32 KB): at most 1000 files, each at most
about 24 KB (32 KB of base64, its path included); a bigger bundle fails
the apply. The page loading in a browser (`urls.site` of a `ready`
staging) is the stand's smoke of the asset service: the doubles in `ci`
serve no page. The config's `env` gives the stack the instance
(`TF_VAR_instance`, the prefix), the project, the region, the runtime
identity and the labels `{"sandcastle-stand" = "<key>"}`; each service
carries them beside `sandcastle=<staging>` and
`sandcastle-instance=<prefix>`. hello's migration is a Cloud Run job of
the stack, `<prefix>-<staging>-hello-migrate`, of hello's image running
`sh /migrate.sh`, labelled as the services, as the runtime identity, no
deletion protection, no retry; the output's `migrate` names it, and each
apply runs it once before the probes, its lines read from Cloud Logging
through the instance's log view ([migrations](../docs/gcp-migrations.md)).
Its branch `two-installations` holds the same config reading
`demo-second/hello` too, the repository of the fake App's second
installation (a variant of `demo/hello`, `demo/repos/demo-second/hello/.variant`):
a walk makes it the default branch (`POST
/_stand/repos/demo/control/default-branch`, `branch=two-installations`),
runs the reconcile job, sees it pending without problems and
`approve-config` refuse it `config_problems`, and moves `main` back.

The instance's image is the same for every stand, the
[released image](../docs/release.md#what-a-release-is) with the stand's parts
on top, by one recipe: GitHub Actions builds it
for `linux/amd64` (`.github/workflows/image.yml`, decision 20) into
`ghcr.io/umum-ai/sandcastle`, tagged by its inputs'
hash alone, `src-<16 hex>` (`scripts/image-tag.sh`, their modes and symlink
targets too). The inputs are the workspace's manifest and lock file, each
crate and `xtask` (the manifest, all of `src`) but for its directories
`tests` and `examples`, the skills, `demo/repos` (the example stack among
them), the recipe and its workflow. Tests and examples are none, as the
recipe builds the product's binary alone, which reads no file of them: a
commit that changes only those (the end-to-end and the contract tests are
examples) keeps the image's name, and uncommitted they stop no start. A commit
keeps it too that changes, in the manifest of a crate or of `xtask`, only what
is for them: the development dependencies (under a `target` too) and the tables
`[[example]]`, `[[test]]` and `[[bench]]`, unless it changes the lock file;
uncommitted, any change of a manifest stops a start. The name takes git, bash,
`sha256sum` and POSIX tools, no toolchain: GitHub's runner finds it right after
the checkout.
`gcp-up.sh` reads the image there anonymously (`crane`), so the package must be
public: a refused read stops the start and names the package's settings.
Only a stand asks for a build: no push of a work branch runs the workflow.
A start whose tag ghcr lacks pushes HEAD to `stand/<tag>` of `origin`
(never forced; a branch of that name holds the same inputs already), whose
push runs the workflow, which deletes the branch once the image is
pushed; it says the run's URL (`gh run list`, when `gh` is there) and waits
up to 20 minutes for the tag. So the stand depends on that build, and a
start that cannot have it ends before its first change to the project
(exit 1, `nothing was changed in <project>`): a refused push names the
credential it needs (one whose push of `stand/**` to `umum-ai/sandcastle`
triggers GitHub Actions: a user's token with write access, not a
workflow's `GITHUB_TOKEN`) and exits 75 instead, the credential being the
owner's to give; a branch `stand/<tag>` already there whose last
build of the workflow ended with no image on ghcr names a rerun of that build or a dispatch of
the workflow at that ref (`gh workflow run image.yml -R umum-ai/sandcastle
--ref stand/<tag>`), or the image's publication. A branch whose build still
runs (asked ahead by `stack-build.sh`), or whose build `gh` does not find (a
start without a credential for it), is waited for, up to the same 20 minutes; a wait that ends with no image
stops the same way and names the same rerun, dispatch or publication. Up, down, up with the same inputs builds
once: the teardown removes the instance's repository, ghcr keeps the
image. `scripts/stack-build.sh` (the `stack-build` of `t3.json`) asks for
the same build ahead of a start and returns at once, so that the image
builds while other work goes on; the start then finds it, or waits for
the rest.

`gcp-down.sh` removes, by kind and without the module's state, what that
label selects: the instance's Cloud Scheduler jobs (first, so no tick
starts a job; their description is `sandcastle-stand=<key>`), Cloud Run
jobs (so no execution makes a service after the services are listed) and services, the stagings' among them (their migration jobs too), the buckets with every object
version, the Artifact Registry repositories, the secrets, the instance's Cloud Logging
view (`views`, of the `_Default` bucket; its description is the owner), the project
bindings of its service accounts (their `deleted:` forms too), the accounts
(the stand's grants go with the converge and the roots identity); then the stand's
directory. The env secret goes with the secrets (the key's label selects it)
and is counted in the inventory's `secrets`. What the stagings made goes with them: their services by the
key's label, their IaC states and locks with the state bucket, their build
sources (and the stand's package) with the source bucket, their images with the images repository.
It works after a partial start, leaves the project's APIs enabled, the
image on ghcr and anything of another key alone; it exits 1 and
keeps its directory when something stays. Then it lists each kind again,
and that inventory decides: anything the key still owns, or a kind it could
not list again, fails it (exit 1) and keeps its directory. It
prints, `eval`-able, `SANDCASTLE_GCP_INVENTORY` (`<kind>=<count>` of what
the key still owns: `schedules`, the Scheduler job, `jobs`, the converge,
reconcile and roots jobs, `tags`, the instance's tag key, and `views`, its log view, among them; each
one left is named on stderr; then `shared-state=<count>`, the stand's
shared state's bucket among the `buckets`: the only shared state it
removes, never another bucket such as the owner's `fixmate-r0-tfstate`),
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
routes, its sign-in form, its issue and PR pages and an App's creation
page); `SANDCASTLE_GCP_GITHUB_PAGE`, the link that lets
[a browser](#the-fake-github-in-a-browser) into them; the GitHub and
Sandcastle tokens of demo-agent (`_GITHUB_TOKEN`, `_TOKEN`) and of the
approver (`_APPROVER_GITHUB_TOKEN`, `_APPROVER_TOKEN`); the converge
identity, the Store's bucket, the App key's secret; the state bucket
(`SANDCASTLE_GCP_STATE_BUCKET`), the images repository
(`SANDCASTLE_GCP_IMAGES_REPOSITORY`, `<region>-docker.pkg.dev/<project>/<prefix>-images`)
and the converge job (`SANDCASTLE_GCP_CONVERGE_JOB`), beside the region
and the prefix (`SANDCASTLE_GCP_REGION`, `SANDCASTLE_GCP_PREFIX`); the
attempt commands `SANDCASTLE_GCP_ATTEMPT_*` and `SANDCASTLE_GCP_CREATE_APP`,
the command that [creates an App](#the-fake-github-in-a-browser) (in `gcp.env` alone, not in
`stack-up`'s block); the spend: `SANDCASTLE_GCP_SPEND` (dollars, two
decimals), `_SPEND_ESTIMATED` (the part of it that is an estimate),
`_SPEND_SOURCE` (`billing`, `billing+estimate` or `estimate`) and
`_SPEND_LIMIT`; `SANDCASTLE_GCP_STAGINGS`; `SANDCASTLE_GCP_RECONCILE_JOB` (the
Cloud Run job of `sandcastle reconcile`: its executions' logs are the
passes', `gcloud run jobs execute "$SANDCASTLE_GCP_RECONCILE_JOB" --project
"$SANDCASTLE_GCP_PROJECT" --region "$SANDCASTLE_GCP_REGION" --wait` runs one
by hand) and
`SANDCASTLE_GCP_SCHEDULER_JOB` (the Cloud Scheduler job that runs it every
5 minutes); `SANDCASTLE_GCP_IMAGE` (the sandcastle image by digest),
`_IMAGE_BUILD` (`built`: this start had GitHub Actions build it, or
`reused`: the instance's repository or ghcr held it), `_IMAGE_BUILD_ID` and
`_IMAGE_BUILD_DURATION` (the URL of the Actions run that built it for this
start and how long the start waited for it in seconds, such as `431s`;
each `unknown` when reused or no run was found); the deployed sizes
`SANDCASTLE_GCP_<SIZE>` of each name above; and the approver's CLI and its login,
the script of one pass and the long-lived roots' lines
([gcp-roots.md](gcp-roots.md#what-the-start-prints)). Its stderr says the spend
first, then the image's build and the sizes.

The fake GitHub moves `demo/infra-gcp`'s default branch to `module-change`,
a commit whose only change is the stack's local module (`modules/run`), and
back to `main`:

```sh
curl -sS -u "stand:$SANDCASTLE_GCP_GITHUB_CREDENTIAL" -d branch=module-change \
  "$SANDCASTLE_GCP_GITHUB_URL/_stand/repos/demo/infra-gcp/default-branch"   # {"full_name":"demo/infra-gcp","default_branch":"module-change","sha":…}
```

Its branch `slow` is `main` with one file more, `stack/slow.tf`: a
`terraform_data` whose provisioners sleep 90 seconds when it is created and
when it is destroyed, so that an apply adding it and the destroy of a
staging holding it stay open long enough to cancel their execution midway.
`scripts/gcp-cancel.sh cancel|delete <staging> <seq> <condition>…`, run in
the background, waits for a point of a staging's execution (Sandcastle's
lock record held, a build `WORKING`, an event of the seq's logs), then
cancels or deletes that execution with `gcloud` and prints it; it reads
`gcp.env`'s variables (its head says the rest). Both are fixtures for
provoking a fault, not timers of the stand.

## The fake GitHub in a browser

Open a link the start prints, `SANDCASTLE_GCP_GITHUB_PAGE` (the issues of
`demo/hello`) or a pull request's `SANDCASTLE_GCP_ROOTS_<PR>_PAGE`: it ends
with `?stand=<credential>`, which any of the fake's pages takes. The fake
leaves the browser a cookie and goes on to the page without the credential;
from then on that browser opens every page and sends every form, the sign-in
of `sandcastle login` and an App's creation page included. Without the
cookie or the credential a page answers 403 and no browser prompts.

`SANDCASTLE_GCP_CREATE_APP` creates another GitHub App of this instance on
that fake GitHub, as [on the local stand](app.md#creating-an-app), its values
going to `github-app.auto.tfvars.json` in `created-app` of the stand's
directory. Open a page link in the browser first: the command's page is
another site, and GitHub's creation page opens to the form it posts only
with the cookie.

```sh
set -a; . ./gcp.env; set +a
eval "$SANDCASTLE_GCP_CREATE_APP"   # open SANDCASTLE_GCP_GITHUB_PAGE in a browser, then the address it prints in the same one
jq keys ~/.local/state/sandcastle/gcp/*/"$SANDCASTLE_GCP_EPIC_ID"/created-app/github-app.auto.tfvars.json   # every github_* variable of bootstrap/gcp
```

## The walk

```sh
set -a; . ./gcp.env; set +a
curl -sS "$SANDCASTLE_GCP_HEALTH_URL"                                   # {"status":"ok","version":"<version>"}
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
# the fake GitHub's controls and forms: 403 without the credential, 200 with it
# (the sign-in form as serve's sign-in asks for it: the App's client id, serve's callback)
signin="/login/oauth/authorize?client_id=Iv23.sandcastle-stand&redirect_uri=$(jq -rn --arg u "$SANDCASTLE_GCP_URL/oauth/callback" '$u|@uri')"
for p in /_stand/api-reads "$signin" /demo/hello/issues/1; do
  curl -sS -o /dev/null -w "$p %{http_code} " "$SANDCASTLE_GCP_GITHUB_URL$p"
  curl -sS -o /dev/null -w "%{http_code}\n" -u "stand:$SANDCASTLE_GCP_GITHUB_CREDENTIAL" "$SANDCASTLE_GCP_GITHUB_URL$p"
done                                                                    # 403 200, three times
```

The Sandcastle tokens live an hour; a new one is a token exchange of the
GitHub token, as on the local stand.

## A staging, create to destroy

The stand's config stages `hello` and `site` with the example stack: a
create waits for the stack's approval, an approval restarts it to `ready`
(hello's image and site's asset bundle on Cloud Build, both services on
Cloud Run, its state and lock in the state bucket), every execution reads
GitHub with a token of its own, and a destroy leaves nothing labelled.
`urls.site` opened in a browser shows `Assets of walk`: the stand's smoke
of the asset service. In bash, after the walk above:

```sh
api() { curl -sS "$SANDCASTLE_GCP_REST_URL$1" -H "Authorization: Bearer $SANDCASTLE_GCP_TOKEN" -H 'content-type: application/json' "${@:2}"; }
wait1() { api "/stagings/walk/wait?seq=$1&timeout_seconds=900"; }
api /stagings -d '{"name":"walk"}' | jq -c .                              # {"name":"walk","seq":1,…}
id="$(wait1 1 | jq -r .approval.id)"; echo "$id"                         # awaiting_approval: the stack's approval id
curl -sS -X POST --data-binary '' "$SANDCASTLE_GCP_REST_URL/approvals/$id" -H "Authorization: Bearer $SANDCASTLE_GCP_APPROVER_TOKEN" | jq -c .restarted   # [{"name":"walk","seq":1}]; the empty body's length, or Cloud Run answers 411
# while its events show the apply started: Sandcastle's record, beside the native lock's object
gcloud storage cat "gs://$SANDCASTLE_GCP_STATE_BUCKET/walk/sandcastle.lock"   # {"ID":…,"Who":"<execution>",…,"Operation":"sandcastle",…}
wait1 1 | jq -c '{status, urls, link: .builds.hello.link}'               # ready, the service's URL, Cloud Build's logUrl as it is
curl -sS "$(api /stagings/walk | jq -r .urls.hello)"                       # the service answers, with `package: <stand/package.txt's content>`
gcloud storage ls "gs://$SANDCASTLE_GCP_STATE_BUCKET/walk/"               # default.tfstate alone: the lock released
api '/stagings/walk/logs?seq=1' | jq -c '.events[] | select(.links or .image)'   # the image event's link is the logUrl as above, unprefixed; the apply's opens its output
gcloud run jobs executions list --job "$SANDCASTLE_GCP_CONVERGE_JOB" --region "$SANDCASTLE_GCP_REGION" --project "$SANDCASTLE_GCP_PROJECT"   # one per start, each completed
gcloud run jobs executions list --job "$SANDCASTLE_GCP_PREFIX-walk-hello-migrate" --region "$SANDCASTLE_GCP_REGION" --project "$SANDCASTLE_GCP_PROJECT"   # one, completed: the migration ran once
api '/stagings/walk/logs?seq=1' | jq -c '.events[] | select(.step == "migrate")'   # its job by short name; the ended event's link opens its lines, the last naming its logUri
link="$(api /stagings/walk | jq -r .builds.hello.link)"; build="${link##*/}"; build="${build%%\?*}"
gcloud builds describe "$build" --region "$SANDCASTLE_GCP_REGION" --project "$SANDCASTLE_GCP_PROJECT" --format='value(status,results.images[0].name,results.images[0].digest)'   # SUCCESS, <images>/build:<attempt>, the digest of builds.hello
curl -sS -u "stand:$SANDCASTLE_GCP_GITHUB_CREDENTIAL" -H 'accept: application/json' "$SANDCASTLE_GCP_GITHUB_URL/_stand/tokens" \
  | jq -c '.tokens[] | select(.scope.repositories and .scope.permissions == {"contents": "read"}) | {scope, repos_read}'   # one per execution: contents read on the config's repositories, read only those
api /stagings/walk -X DELETE | jq -c .                                    # seq 2
wait1 2 | jq -r .status                                                   # destroyed
gcloud storage ls "gs://$SANDCASTLE_GCP_STATE_BUCKET/walk/"               # nothing: state and lock gone
gcloud run services list --region "$SANDCASTLE_GCP_REGION" --project "$SANDCASTLE_GCP_PROJECT" --filter='metadata.labels.sandcastle=walk' --format='value(metadata.name)'   # nothing
gcloud run jobs list --region "$SANDCASTLE_GCP_REGION" --project "$SANDCASTLE_GCP_PROJECT" --filter='metadata.labels.sandcastle=walk' --format='value(metadata.name)'   # nothing: the migration job went with the destroy
```

The service's image is `<images>/build@<digest>` (`gcloud run services
describe`). A destroy mints no token: `/_stand/tokens` shows none for its execution.
A process's identity (`process.<hex>`) and its record are in the Store
(`gcloud storage ls "gs://$SANDCASTLE_GCP_STORE_BUCKET/processes/"`), each
launch's record at `launches/<key>`, naming its execution.

After `gcp-down.sh`, nothing of the prefix is left: the inventory lists
Cloud Run services and jobs in the stand's region, the scheduler's jobs,
the project's tag keys, the buckets and the soft-deleted ones (Cloud Storage's JSON API: `gcloud
storage buckets list` takes no `--soft-deleted`), the Artifact Registry
repositories, the secrets, the log views of the `_Default` bucket, the service accounts and the project's IAM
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
    if on logging; then gcloud logging views list --project "$p" --bucket=_Default --location=global --format='value(name)'; fi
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
