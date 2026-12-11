# Builds and their artifacts

How Sandcastle builds a staging's images and asset bundles: what belongs to
one incarnation, the keys builds are indexed by, and asset bundles in the
registry. What happens to them later: [bundles](bundles.md),
[removal](removal.md), [the registry's stored bytes](reclaim.md).

## One incarnation's artifacts

Only the builder's layer cache can be shared across stagings (decision 8).
The instance is a single trust domain for that cache. Staging artifacts
are never promoted to production. A staging's incarnation is its name from a
create to the destroy that ends it, named by the name and the seq of that
create (the journal keeps seqs through a destroy, so a name created again is a
new incarnation). Everything a build makes or the staging applies belongs to
one incarnation and is reused only by it: its `builds/` entries, the image
tags issued for its builds, its asset artifacts (in a registry repository of
its own) and its `bundles/`. Another staging, or the same name created again,
never hits them, even with identical inputs, and its removal never reaches
what another incarnation made: an image ID two incarnations built alike goes
only with its last tag, and a blob two artifacts share stays in the other's
repository.

## Build keys

The build key hashes paths, contents and executable bits in the context,
the Dockerfile, target, arguments after `{name}` substitution, output kind
and builder version. The stack receives the commit SHA in `refs` at runtime.
Keeping it out of build arguments lets updates with identical inputs reuse
a build. A floating base tag can change without changing this key.

Only a `builds/<incarnation>/<key>` entry
of the same incarnation that an execution wrote after a successful build is a
hit (an update reuses what an earlier seq of it built: `from` names that seq);
a miss is claimed create-if-absent and built once, others of the incarnation
needing the key wait for it; a failed or abandoned claim does not block the
key, a live one is never taken over. The stack runs each image by its digest,
never by a reusable tag: on the local adapter `images{svc}` is the digest;
on Google Cloud, the complete reference `<images_repository>/build@<digest>`
in Artifact Registry, composed only for the IaC run (the bundle and the
`builds/` entry keep the digest). A build's log is its whole output, kept
and linked under the `public_url`, or the builder's own absolute link
(Cloud Build's `logUrl`), linked as it is in the result block and the
events ([gcp](gcp.md#builds-state-and-remnants)).

## Build secrets

A service's `build.secrets` names ids of the config's `build_secrets`, each
mapped to a source. The build gets each as a BuildKit secret, which
its Dockerfile mounts (`RUN --mount=type=secret,id=<id>`). The build request
carries the ids and their sources, never a value. The key excludes all
three. Changing only the binding or rotating a secret reuses the build. On the local adapter `Buildx` reads each source from the
instance's env file when the build runs (a name it lost fails `build`,
naming it) and gives `buildx` `--secret id=<id>,env=<var>`, the value in that
process's environment alone; before the output is kept (a success's log behind
its link, a failure's log and excerpt), each supplied value is replaced by
`[build secret]` (by nothing when that marker holds a value, and so is a
value the replacing joins anew, until none is left), in the output whole, so
that no value spans its two streams: these literal values only, no general
masking. On Google
Cloud the build fetches each secret itself ([gcp secrets](gcp-secrets.md)).
A source the instance does not reach is a problem of the config on every pass
and at approval ([trust](trust.md#config-approval)). What Sandcastle cannot
control: service code that copies what it read into the image or prints it
in a form other than the literal value, and Google's own build log.

## Asset bundles

A service whose build has `output: assets` (and a `target`) is built into an
asset bundle. The stage is exported with `--output type=local` and
published as an OCI artifact of type `application/vnd.sandcastle.assets.v1`
with an empty config and one gzipped tar layer. Its repository belongs to
the incarnation (`sandcastle/<instance>-i/…`). The local adapter uses
`oci-client` over plain HTTP at `cloud.local.registry`. A builder that
publishes (`Builder::publishes`: Cloud Build on Google Cloud,
[gcp](gcp.md#asset-builds)) pushes the bundle itself: the core gives its
request a destination, the attempt's tag in the incarnation's repository
(`Registry::destination`), never pushes, and once the build succeeded takes
the digest at that tag, recorded in the incarnation's blob record as a push
records it ([reclaim](reclaim.md#what-an-incarnation-pushed)). It goes through
the same index, claims, waiters, attempt tag and recovery as an image (the
push is tagged with the attempt, and a claim taken from a dead execution finds
its artifact by that tag in the registry, as a failed push does at once: its
answer may be lost after the registry committed it, and with the registry not
answering the claim stays for its next taker); the output kind is part of the
key. With a builder that publishes, the taker asks the builder by the
attempt's tag instead: a build still running is awaited, a successful one's
digest is read at its destination's tag, and an attempt with no build, a
failed one or a successful one with nothing at its tag (a removal took that
digest meanwhile) is built again under a fresh claim. The build's own
execution likewise builds again under a fresh claim, never pushing, when its
build succeeded with nothing at its tag (`Unpublished`) or the asset is found
absent at its hold; a tag it could not read after the success, or a build
whose end it could not read (a create's answer lost, a poll failed), is
`Unread`: the attempt unknown, its claim kept for a takeover or a removal,
which asks the builder by the attempt's tag. The events show the
asset as a miss or a hit (`asset`), its push (`asset_pushed`) and each pull
(`asset_pulled`), each naming the full reference
`<registry>/<repository>@<digest>`; the result block shows it under `builds`
as an image, with that `reference`. Each asset is pulled by digest and
unpacked into the run's directory `<work>/assets/<svc>`, which the stack gets
as `assets{svc}`: at the step `iac`, before the IaC binary is resolved (a
create's after its build; the replay of a dead apply's once it holds each
asset its pending bundle pins, one gone failing it: "no longer in the
registry: the replay cannot apply it"), and in a destroy before each bundle's
destroy ([bundles](bundles.md#running-from-a-bundle)). The bundle records the
digest, never the path, so destroy and replay pull again and fetch nothing
from GitHub. The files come from untrusted service code. Unpacking (`sandcastle_core::assets::unpack`, every adapter's)
refuses, before it writes anything, an archive holding a symbolic or hard link
that resolves outside the directory (an absolute target, or one climbing out
through `..`, through the archive's other links); a hard link to a symbolic
link is that symbolic link read from the hard link's directory, as Linux's
`link` keeps it (GNU tar writes one for a symbolic link with two names), both
where it is checked and on the way of every other link. A failed push fails the step `build`; a failed pull or a
refused archive fails the step `iac`, so no IaC command runs (a destroy's
fails its step `destroy` before that bundle's destroy runs), naming the
artifact's full reference with its digest.

## The reads of a run

What an execution of a staging, or a run of long-lived roots (a plan, an
apply, a drift plan), reads outside the Store it asks again after a fault that
may pass, by one rule (`sandcastle-core/src/again.rs`), the same on both
adapters:

- GitHub: the archive of a commit, the commit a remote module is pinned to,
  the default branch an approval's links start from, and, where the run acts
  as the App itself (the local adapter), a repository's installation; a run
  of the roots, the commit it checks out and its archive;
- the registry: whether it holds an asset bundle's digest (after the bundle
  was pushed or published, at a reuse of an earlier build, and before a dead
  start's pending bundle is applied again), the digest at an attempt's tag,
  the download of a bundle;
- Google Cloud: a build in Cloud Build, a job, its executions, its output and
  the labelled services ([what differs](gcp-migrations.md#a-read-that-fails)),
  the values of secrets, the shared states;
- the publisher of an IaC binary: its `SHA256SUMS` and its archive, each a
  download ([the IaC binary](bundles.md#the-iac-binary)).

Each read:

- **An answer settles it**, and it is acted on at once: a success, also one
  that cannot be understood; a 404, with what it means to that read (of a
  digest's check, the request for the digest alone: only then is it absent);
  any other 4xx; an error the fetch of the process's own Google token gave.
- **A passing fault is asked again** (`providers::Passing`): the status 408,
  429 or any 5xx, a request that ended without a whole answer, whatever the
  transport said, or 20 s in which nothing came, neither the beginning of the
  answer nor a further piece of it. What came of a broken download is thrown
  away. One attempt of a digest's check, whatever it consists of, has 20 s in
  all.
- The first repeat comes 5 s after the fault, each later pause is twice as
  long, and no attempt begins once 3 minutes are used up, counted from the
  beginning of the first, a download's from its first fault: it may take as
  long as it keeps coming. Each read has its own 3 minutes. At the registry a
  reclamation's hold is waited out and uses up none of them
  ([reclaim](reclaim.md#registry-calls-during-a-collection)).
- **Used up, the step fails** as at any failure of that read, its message
  naming what was read, how often it was asked and the last thing that came.
  Nothing is taken as absent: nothing is built or pushed again, and a build's
  record and claim stay.

Only reads are repeated. What changes something outside (a build's create, a
migration's start, a removal, a push, the mint of a token, a version of a
secret added or destroyed, the apply of a root's plan) is sent once, and a
read beside it is repeated alone: the reads of a bundle's tag and of the bundle in Artifact Registry keep
the registry token they minted, and a fault of that mint fails them at once
(the digest's check mints one each time it is asked). A read begins with a
token that has more than 10 seconds left, else mints one; its repeats go with
that token until it ends.

An address a service redirected to is never shown, nor what it answered there
but its status, as it may quote that address, nor a success of a token
service, also when it cannot be read: each may hold a credential. So the text
of the error is all that is shown of such a failure: in a staging's result, a
pull request's reply, the roots' status and the output behind their links. The
drift issue shows not even that ([root drift](root-drift.md#the-drift-issue)).

The limits are constants. The execution renews its lease meanwhile where it
renews one. Nobody else repeats: a reconciler pass, an admission, an approval,
`validate`, the import and the remover make one request and leave a fault to
whoever comes next.
