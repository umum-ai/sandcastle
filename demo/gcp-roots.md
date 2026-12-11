# Long-lived roots on the Google Cloud stand

The example of long-lived roots on [the Google Cloud stand](gcp.md): the same
repository `demo/platform`, its roots `network` and `app` and its two pull
requests as on the local stand ([roots](roots.md)), run by the roots job under
the roots identity ([gcp roots](../docs/gcp-roots.md)). This is a reference of
what the start makes and prints. Nobody who uses these lines needs `gcloud` or
a console: each script holds the access it needs (decision 24).
`scripts/stack-lib/gcp-roots.sh` holds what differs from the local stand's
example, `scripts/stack-lib/roots.sh` the rest.

## The states and the repository

The roots' states are in a bucket of the stand, apart from the stagings':
`<prefix>-roots-state-<number>`, labelled `sandcastle-stand=<key>` from its
creation. An existing bucket of that name labelled otherwise stops the start,
nothing written to it. The start makes it before the bootstrap applies and
lists `gs://<bucket>/network` and `gs://<bucket>/app` in the module's
[`root_states`](../docs/gcp-roots.md#the-variable-root_states). Each root
declares `backend "gcs"` with that bucket and its own name as the prefix, so
its state is `<root>/default.tfstate` and its lock `<root>/default.tflock`.

The code names the stand's bucket and its fake GitHub's URL, so it is written
per stand, while the image is the same for every stand. The image holds the
branches of `demo/platform` with links in place of the files
(`/stand/control/demo/platform`, `bootstrap/gcp/Dockerfile`); each link leads to
a secret of the stand, which Cloud Run mounts into the fake GitHub as it does
the control repository's config:

| secret | file |
|---|---|
| `<prefix>-roots-network`, `<prefix>-roots-app` | the `main.tf` of `network` and of `app` on `main` |
| `<prefix>-roots-network-change` | `network`'s on both pull requests' branches |
| `<prefix>-roots-app-change` | `app`'s on `network-app-change` |

Each root is one built-in `terraform_data`, made anew when its text changes,
its output, and [the slow step](#the-slow-apply): no provider and no resource of
Google Cloud, so nothing but the state is made or paid for. The stand gives the
roots job 1 vCPU and 512Mi, unless `SANDCASTLE_GCP_ROOTS_CPU` or
`SANDCASTLE_GCP_ROOTS_MEMORY` says another.

## What the start prints

Once the config is approved, the start opens the two pull requests as
`demo-agent`, waits up to 3 minutes for each one's roots reply to show an
approval id, and prints the lines below; without them it fails, and
`gcp-down.sh` removes what was made. `SANDCASTLE_UNAPPROVED` is the local
stand's alone: this stand always approves its config. All the lines are in the
file `SANDCASTLE_GCP_ENV` names. In `stack-up`'s block those that begin with
`SANDCASTLE_GCP_ROOTS_` come right after the local stand's
`SANDCASTLE_ROOTS_…`, before everything else, so that a runner's tail drops them
first.

Per pull request (`<PR>` is `NETWORK` or `BOTH`):

| line | what it is |
|---|---|
| `SANDCASTLE_GCP_ROOTS_<PR>_PAGE` | its page on the fake GitHub, as a browser opens it: the link carries the stand's credential, which [lets the browser in](gcp.md#the-fake-github-in-a-browser) |
| `SANDCASTLE_GCP_ROOTS_<PR>_STATUS` | the approver's CLI reading its roots |
| `SANDCASTLE_GCP_ROOTS_<PR>_APPROVE` | the approver's CLI approving the id its reply shows now |
| `SANDCASTLE_GCP_ROOTS_<PR>_APPLY`, `…_APPLY_COMMENT` | the approver's CLI command and the comment that apply the plan set its reply offers; `<plan-set-id>`, beside a note, while it offers none: take the id from the reply |
| `SANDCASTLE_GCP_ROOTS_<PR>_PUSH` | pushes a commit to it, which voids its id |
| `SANDCASTLE_GCP_ROOTS_<PR>_HAND_MERGE` | merges it as someone on GitHub would, a squash; not printed once it is merged |

For the repository (`<ROOT>` is `NETWORK` or `APP`):

| line | what it is |
|---|---|
| `SANDCASTLE_GCP_ROOTS_UNLOCK_<ROOT>`, `…_COMMENT` | the approver's unlock of that root with the CLI, and the comment, on any PR of `demo/platform` |
| `SANDCASTLE_GCP_ROOTS_UNLOCK_<ROOT>_POST_COMMENT`, `…_POST_COMMENT_OUTSIDER` | post that comment on `BOTH`'s PR, as the approver and as `demo-outsider`, who is refused |
| `SANDCASTLE_GCP_ROOTS_DRIFT_<ROOT>` | changes that root [outside Sandcastle](#a-root-made-to-drift) |
| `SANDCASTLE_GCP_ROOTS_SLOW_APPLY` | arms [the slow apply](#the-slow-apply) |
| `SANDCASTLE_GCP_ROOTS_INTERRUPT` | [interrupts](#the-interrupt) the running apply |
| `SANDCASTLE_GCP_ROOTS_DRIFT_PLAN` | the approver's CLI running the drift plan now |
| `SANDCASTLE_GCP_ROOTS_DRIFT_OUTPUT` | the approver's CLI reading a root's output in a drift plan: put the run and the root in place of `<run>` and `<root>` |

For the stand:

| line | what it is |
|---|---|
| `SANDCASTLE_GCP_APPROVER_CLI` | the CLI as the approver, on this stand's `serve`, whatever the caller exports |
| `SANDCASTLE_GCP_APPROVER_LOGIN` | logs that CLI in: run it first, since the start leaves the CLI logged out, and again once the token has expired |
| `SANDCASTLE_GCP_RECONCILE` | runs one pass of the reconcile job now and waits for it; fails when that execution does |
| `SANDCASTLE_GCP_ROOTS_JOB`, `SANDCASTLE_GCP_ROOTS_IDENTITY`, `SANDCASTLE_GCP_ROOTS_STATE_BUCKET` | the roots job, the roots identity's email and the bucket of the states, which the scripts read |
| `SANDCASTLE_GCP_ROOTS_CPU`, `SANDCASTLE_GCP_ROOTS_MEMORY` | the roots job's deployed size |

The values that are commands run with `eval`, those that are one script's path
as they are (`"$SANDCASTLE_GCP_APPROVER_LOGIN"`), from any directory.

## The scripts and their access

The start writes the scripts under `bin/` of the stand's directory
(`~/.local/state/sandcastle/gcp/<project>/<key>`). `approver-cli` runs a copy of
the binary kept there. Each other one runs the code of the checkout the stand
was started from, with the `PATH` and the `gcloud`
configuration (`CLOUDSDK_CONFIG`) of that start, reads the stand's `gcp.env`
and secrets there, and gets its credentials when it runs. No token is in a
process's arguments.

| script | access | where it comes from |
|---|---|---|
| `approver-cli` | the approver's Sandcastle login | `approver-cli-tokens` of the stand's directory, which `approver-login` fills |
| `approver-login` | the approver's fake GitHub token | the stand's secrets; `serve` exchanges it for the login |
| `comment` | the fake GitHub token of the account named first | the stand's secrets |
| `github-post` | the stand's credential for the fake GitHub | `gcp.env` |
| `roots-slow` | the stand's credential for the fake GitHub | `gcp.env` |
| `reconcile` | the start's `gcloud` account: runs the reconcile job | `gcloud`, at each call |
| `roots-interrupt` | the same account: lists and cancels the roots job's executions; the stand's credential, to take the slow apply back | `gcloud`, at each call; `gcp.env` |
| `roots-drift` | the roots identity, which reads and writes the roots' states | an access token `gcloud` mints at each run by impersonation, given to `tofu` as `GOOGLE_OAUTH_ACCESS_TOKEN` |

The start grants its `gcloud` account Token Creator on the roots identity, as on
the converge identity: a grant of the stand, outside the module. An instance
of an adopter's gives nobody that right.

## The slow apply

The container of a run sees no file of the host, so the slow apply is armed on
the fake GitHub, which both the host and the run reach. `roots-slow` posts
`{"armed": true}` to `/_stand/roots-slow` with the stand's credential. The fake
keeps that in its state in the bucket, so a replaced instance still knows it.

Beside its own resource each root has a second one, `terraform_data.wait`, made
anew with the first, whose `local-exec` sleeps as many seconds as the fake
answers. The answer comes from `GET /roots-wait?of=<id>`, a state document with
the output `seconds`, read by the built-in `terraform_remote_state` (backend
`http`); it asks for no credential. `<id>` is the id of the root's own resource.
While a change of it is planned that id is unknown, so the read waits for the
apply. The fake answers 300 to the first id it has not seen while armed, and
disarms; else it answers 0. It remembers every id, so a plan of an unchanged
root, a drift plan too, shows no changes and leaves the slow apply armed.

So the next apply that changes a root takes 5 minutes, one root of it, and
the applies after it none. The first plan of a root shows `2 to add`, not the
local stand's `1 to add`; a plan that changes its text shows `2 to add, 0 to
change, 2 to destroy`.

## The interrupt

`roots-interrupt` cancels the running executions of the roots job whose args
begin with `root-apply`, then takes back an armed slow apply. A plan or a drift
run is left alone. While no apply runs it exits 1, changes nothing and says what
to run first: arm the slow apply, then apply a plan set with changes.

The cancelled run ends nothing by itself: a pass reads its apply interrupted
only once the run's last renewal is 90 s old
([liveness](../docs/gcp-roots.md#liveness-and-late-containers)), so a pass
before that changes nothing. The root stays held, and the killed `tofu` leaves
its lock in the root's state, where the local stand's goes with the process. An
approver's unlock (`SANDCASTLE_GCP_ROOTS_UNLOCK_<ROOT>`) has the root planned
again ([an interrupted apply](../docs/root-applies.md#an-interrupted-apply)),
and that run releases the lock first
([root locks on Google Cloud](../docs/gcp-root-locks.md)): nobody clears it by hand.

## A root made to drift

`roots-drift network|app` applies another text of that root (`…, changed by hand
outside Sandcastle`) with the host's `tofu`, on the same state in the bucket.
That code has no slow step, so it is never slowed and removes
`terraform_data.wait`. The root's next plan on `main` shows `2 to add, 0 to
change, 1 to destroy`, and the drift plan finds it drifted. A plan set of that
root made before is stale. While the state is locked, by a running apply or
one that was interrupted, the script fails and changes nothing.

## What differs from the local stand

- No `…_MOVE_BASE` and `…_MOVE_BASE_TO_HEAD` lines and no `base-move` script:
  a base moved by someone else is the local stand's.
- `…_PUSH` and `…_HAND_MERGE` go through `github-post`, since the fake GitHub's
  `/_stand/` routes ask for the stand's credential here.
- The pull requests, their comments, pushes and merges live in the fake
  GitHub's state in its bucket, not in its memory: a replaced instance still
  has them.

## A second start

A start while the stand is up finds each pull request by its head branch and
opens none again. It writes the scripts anew, keeps the roots' states and
prints the lines again, with the approval id and the plan set each reply shows
now. A PR whose reply shows no approval id gets a push, for `serve` to
select its roots. A PR Sandcastle merged gets its page and its status command
alone.

## What the teardown removes

`gcp-down.sh` removes what the roots added with the rest of the stand, by the
key's label or description, also after a partial start, and counts it in the
kinds of its inventory:

| kind | what the roots added |
|---|---|
| `jobs` | the roots job, with its executions |
| `buckets` | the bucket of the roots' states, with every version of its objects and any lock left there |
| `secrets` | the four secrets of `demo/platform`'s code |
| `accounts` | the roots identity, with the stand's grant on it |

The pull requests go with the fake GitHub's state, the scripts and the
approver's login with the stand's directory. The spend the stand measures
covers the roots job, as every Cloud Run job of the project.
