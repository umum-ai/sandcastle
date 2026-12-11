# Bundles

What an apply stores before it runs, and how destroy, expiry and the replay of
a dead apply run from it.

## What a bundle holds

Every apply first writes its bundle to the Store under its incarnation
(`bundles/<incarnation>/<digest>`, the incarnation encoded as every Store
accepts), and replay and destroy look it up there. It holds exactly the
files of the approved components, as the config's binary selects them
([trust](trust.md#the-files-each-binary-reads): under Terraform no `.tofu…`
file), and nothing else of any repository: the stack's at their paths in its repository (a stack at the repository's root
under a directory `stack` of its own, so that `../svc` stays in the bundle),
each module service's at their paths in its repository under `<area>/<name>/`,
where `<area>` is the first of `sandcastle-modules`, `sandcastle-modules-2`, …
that no stack file occupies, and the services' entry directories by name, from
which materialising the bundle makes `<parent of the stack's
directory>/svc/<name>` a relative directory link to that entry (OpenTofu
follows it, and resolves the module's own calls, `../shared` say, from its
target; links a repository holds are refused). Each remote module's files, as
fetched, go at their paths in its repository under `<remote
area>/<owner>/<repo>/<commit>/`, the first of `sandcastle-remote`,
`sandcastle-remote-2`, … that no stack file, link or module area occupies (a
repository at one commit once, whichever components reach it), and the bundle
records each block whose effective source is remote ([trust](trust.md#remote-modules)):
the directory of the bundle making the call, the block's name and the
directory of the copy. Materialising the bundle then writes, beside the
`svc/<name>` link, in each such directory an override file of Sandcastle's
own, `{"module":{"<block>":{"source":"<relative path to the copy>"}}}`, the
path counted from the directory's real place in the tree (under
`sandcastle-modules[-N]/…` for a service's module, never from its
`svc/<name>` link), named `sandcastle_override.tf.json`, else, when an
override file of the directory sorts after that name, `<that last override's
name without its extension>_sandcastle_override.tf.json`, the same step
taken again while a directory of the bundle there has that name: free there
and the last by name, so it wins over the adopter's override files (OpenTofu merges
them in the order of their names) and overwrites none. It is derived only
from the approved sources and the bundle's layout and is never a file of the
stored bundle; `init`, apply and destroy read every module from the
materialised bundle and download none (providers are fetched as before). The
apply runs in the stack's directory of that tree, so a stack reading a file
outside its closure fails at the apply. A directory a component reached
that holds no file of the bundle (under Terraform, a module directory whose
only files are `.tofu`) is recorded at its place in the bundle and
materialised empty, so that the call of it still finds it. Also the inputs (name, refs, images by digest or ID, assets), the
IaC environment of the apply, the mapping of its `env_secrets` and the IaC
binary's name, version and
executable checksum ([below](#the-iac-binary)); identical
content is one digest, stored once per incarnation. The journal references its
bundles by digest (the pending one, the last good one, earlier ones whose
state still holds resources).

## Running from a bundle

Destroy, expiry and the replay of a dead apply run from the stored bundle with
exactly the IaC executable it records, and fetch none of the project's code
(a replay of the seq whose apply died applies that seq's pending bundle
without building again, and reads no repository). Each asset the bundle
records is pulled again by its digest from the `Registry` and unpacked into
the run's `assets/<svc>` ([builds](builds.md#asset-bundles)): a replay's at
its step `iac`, once it holds each of them (one the registry no longer
holds fails it), before its binary is resolved; a destroy's before each
bundle's destroy. Before it applies, the
replay removes what that dead apply created outside the state (a labelled
container or service the instance created since the seq's first start),
each at the id found; anything else outside the state stops it
`needs_attention` ([gcp recovery](gcp-recovery.md#remnants)). The executable is the
shipped `tofu` or a kept one when its bytes hash to the bundle's checksum;
else it is downloaded again from its release source, the instance settings'
`iac_releases` or `terraform_releases` (by default OpenTofu's GitHub Releases
and HashiCorp's releases), its `SHA256SUMS` file and its archive, and run
only when it hashes to that checksum ([below](#the-iac-binary)). Every state read for a bundle a destroy visits uses that bundle's
executable, whatever the approved config names now (on `gcp`, `sandcastle
import` runs its version built for its host instead,
[below](#on-google-cloud)). A staging with no bundle
(its create failed before the apply, at `iac` say) never ran an apply, so it
has no state: its destroy and its expiry resolve no binary, download nothing
and run no IaC command.

### The env secrets

A fresh apply's bundle records the mapping of the config's `env_secrets` (the
variable to the secret's name), never a value, and omits it from its JSON when
it is empty. Every run of a bundle (the apply, a replay, a destroy, an expiry,
and `sandcastle import`) reads each secret of the bundle's mapping
again from the instance's `Secrets`: a destroy and a replay use the
bundle's mapping, not the current config's, so a config that dropped or
renamed a secret since does not change what the bundle runs with. The value
goes only to the environment of the IaC process of that run. A secret that
cannot be read fails the run at its step (`apply`, or `destroy`) with `the env
secret <secret> of <VAR> cannot be read: <why>` and runs no IaC command; no
value is in a bundle, a Store record, an event, an attention, a reply or the
result block. The import command of a container outside the state holds
none either, on both adapters: it is `sandcastle import --settings <path>
--name <staging> --bundle <digest> '<address>' <id>`, which reads the
bundle and each secret of its mapping when it runs (on the local adapter
the instance's env file, on the host of the instance, a relative
`cloud.local.env_file` read beside the settings file whatever directory
the operator runs it in; `local/import.rs`),
so a value changed since is the one imported with, and a secret it cannot
read stops it, naming the secret, before any IaC command; the value
reaches `tofu` through its environment alone, never as an argument. On the
local adapter it takes exactly the bundle's binary (the host is the
instance's), works in a directory of `./sandcastle-import` made new for
that import (`import`, else `import-<n>`), pulls the bundle's assets from
the local registry into its `assets/<svc>`, materialises the bundle under
its `stack` and imports into the staging's state file
`<data>/state/<name>.tfstate`; it removes and writes over nothing that
exists under `./sandcastle-import`.

### The shared states

A fresh apply's bundle records the config's `read_state`, the
sources' names in the config's order, never a value, and omits it from its
JSON when it is empty. A create or an update reads the sources of the config
current when its execution starts; every later run of the bundle (a replay,
a destroy at each bundle it visits, an expiry, `sandcastle import`) reads
that bundle's sources again, within the instance's reach at that time, so an
output changed since is the one it runs with. Each source is read through
the adapter's `SharedStates` (`providers/read_state.rs`) and written into
a directory of the run's made new for them (`read_state/<i>.tfstate`, the
next `read_state-<n>/` when that exists), only once every source was read:
a version-4 state file of
the local backend holding the source's outputs alone (each with its type,
value and `sensitive` as the source has it), no resource. The IaC process
gets the paths in the variable `read_state` (`TF_VAR_read_state`, a JSON
list in the config's order, set only when the bundle lists a source); no
backend, argument or variable names a source, and the backend and lock it
composes are the staging's own. A source that cannot be read fails the
step `iac` naming it, before any IaC command (a destroy reads in a step
`iac` of its own for each bundle that lists one); no output's value is in a
Store record, an event, a reply or an error. On the local adapter each read
first judges the resolved source, its directory and an existing lock again
(alias, overlap, [trust](trust.md#config-approval)) and refuses, naming it,
before any change; on `gcp` a run of the instance's identity first asks
Cloud Storage for its own write permissions on the source's bucket and
fails on any or on no answer (an error, or none within 30 s on the injected
clock) ([gcp secrets](gcp-secrets.md#shared-states-in-bootstrapgcp)).
`sandcastle import` reads the bundle's sources with the operator's
credentials into a new directory of its workspace (on the local adapter a
workspace made new for the import), first of all, before it pulls anything
and before it runs the IaC, and stops naming the source when one cannot be
read or is refused; on the local adapter it clears no directory, so a listed
state under `./sandcastle-import`, or behind a link there, stays as it is. On `gcp` it makes no check of
permissions.

## The state lock

An execution holds the staging's state lock around the apply of a bundle and
around a destroy's whole step (`destroy`, every bundle it visits), and no
longer. It takes the lock before the apply and releases it after,
success or failure, and a destroy takes it before its first bundle and
releases it after its last. The local adapter's lock is a record,
`<data>/state/<name>.lock`, taken and released under the `flock` of
`<name>.guard`; tofu's own OS lock on `<name>.tfstate` is separate and stays
as tofu takes it.

Before it takes the lock the journal names the execution as its `locker`,
cleared once it released the lock. A lock found is released, at the
generation read, when its holder is the dead execution the journal names (or
the execution itself), or when it is the one an approver's `unlock` released
for this seq. The execution then takes its own lock: an apply replays the
pending bundle when a dead execution of the seq left one (a replay applies
that bundle without building again, [above](#running-from-a-bundle)), a
destroy runs again from its recorded bundles. Any other lock ends the seq
`needs_attention`, naming its id and holder, with nothing applied or
destroyed; `lock_released`, `needs_attention` and `unlocked` are logged
([rest](rest.md#calls)).

A local lock record is JSON with `id` and `holder`. A malformed record
fails the step. Every reader and writer, including an operator, takes the
guard only for the read or change. File identity, size and timestamps
determine the generation, so rewriting the same id still invalidates
an unlock. A competing `tofu` holding its own OS lock causes a tool failure
instead of `needs_attention`.

For [unlock](rest.md#calls), the approver names the id and Sandcastle
checks the recorded generation against the backend. One conditional
journal write records the id, generation and approver and returns that seq
to `converging`. If the service dies after that write, a pass can restart
it. Only the execution removes the matching record. A replacement survives
and stops the seq again. An approver in `allow` can also issue a new update
or destroy, which checks afresh. See the [operator playbook](how-to/operations.md#recover-a-staging-in-needs_attention).

**Recovery gap.** The executor should ask the IaC process to stop gracefully
ten minutes before its own timeout to reduce partially recorded applies.
The runner currently has no such advance signal. Recovery must handle an
abrupt stop, including resources missing from the state.

## The IaC binary

An execution resolves the binary at the step `iac`, before anything of the
apply (a create's after its build; a replay's from its pending bundle; a
destroy's, within its step `destroy`, for each bundle it visits). A create
and a replay first pull and unpack their assets in that step
([builds](builds.md#asset-bundles)), so an asset that fails there ends the
run before any IaC command, the shipped `tofu`'s `version` included. The checksum
recorded for a binary, in the bundle and in a reuse event, is the SHA-256 of
the executable that runs.

- **The shipped binary**: the `tofu` the instance finds on its `PATH` (on the
  stand, `mise.toml`'s 1.13.11). A create runs it when the config has no `iac`,
  or names `tofu` at the version it reports; asking it its version is the
  only command run before the requested binary is verified. One whose
  `version` fails reports no version: a named one is kept or downloaded, and
  with none named that failure is the error. Nothing is
  downloaded and no event is logged. It stands in only for `tofu`: a config
  naming `terraform`, at whatever version, never runs it nor asks it anything.
- **A kept binary**: any other version, and any Terraform release, kept in the
  instance's data at
  `<data>/iac/<binary>/<version>/<checksum>` (the file named by the SHA-256 of
  its bytes). It runs only while its bytes hash to its name: one that does not
  is never run as it is; its version is downloaded again and the verified
  executable renamed over it. It is never unlinked, so an execution that read
  the damaged bytes cannot remove the copy another one just verified there. Reusing
  one logs `iac_reused` (`binary`, `version`, `checksum`).
- **A download**: from the binary's release source, laid out as its
  publisher lays it out, for the host's platform (`linux_amd64`,
  `linux_arm64`, `darwin_arm64`, …):
  - `tofu`: the instance setting `iac_releases` (by default OpenTofu's
    releases, `https://github.com/opentofu/opentofu/releases/download`),
    `<source>/v<version>/tofu_<version>_SHA256SUMS` and then
    `<source>/v<version>/tofu_<version>_<os>_<arch>.zip`;
  - `terraform`: the instance setting `terraform_releases` (by default
    HashiCorp's releases, `https://releases.hashicorp.com/terraform`),
    `<source>/<version>/terraform_<version>_SHA256SUMS` and then
    `<source>/<version>/terraform_<version>_<os>_<arch>.zip`, whose
    executable is `terraform`.

  The archive is
  verified against the SHA-256 the sums file publishes for it; only then is
  the executable taken out of the zip, written under a name of its own and
  renamed to its kept path, so executions in other processes that need the
  same version at once never run or keep a partial or unverified file, and one
  copy stays. It logs `iac_downloaded` (`binary`, `version`, `url` of the
  archive, `checksum`: the archive's published SHA-256).
- **A bundle's binary**: exactly its checksum: for a bundle of `tofu`, the
  shipped `tofu` when its bytes hash to it; else the kept file of that
  checksum, else its version downloaded and verified from its binary's
  source, whose executable must hash to the bundle's checksum (a release
  whose executable is another ends the execution at `iac`, and that
  executable is neither kept nor run). A kept copy removed, or a shipped
  `tofu` replaced, is so recovered by a download. A destroy, an expiry and a
  replay run the bundle's binary whatever the current config names (a
  Terraform staging is destroyed by Terraform after the config switched to
  OpenTofu): its events, its messages (`terraform destroy failed`) and its
  plugin cache are that binary's.

The step `iac` fails, and no IaC command of the requested binary runs, when:

- the archive's bytes do not match the published checksum: the message names
  the binary, the version, the archive's URL, the published checksum and that
  of the bytes received, and nothing of the download is kept;
- the release does not exist, or the source refuses it (a 403): the message
  names the binary, the version, the URL (the sums file's, fetched first) and
  the answer, which settles it at once;
- the source cannot be reached, fails, breaks off or stays silent until the
  repeats of that download are used up ([the reads of a
  run](builds.md#the-reads-of-a-run)): the same, with how often it was asked
  and what came last. What came of a
  broken archive is neither kept nor run, and an archive may take as long as
  it keeps coming. The download of `sandcastle import`, which is no run, is
  one request, failed when it has not ended within 120 s;
- an asset bundle cannot be pulled or is refused (its archive holds a link
  leading out of its directory; for a replay, the registry no longer holds
  it): the message names the service and the artifact's full reference, and
  no IaC command runs at all, the binary not yet resolved.

### On Google Cloud

On `gcp` an execution of the converge job ([gcp](gcp.md)) has no instance
data that outlives it: the shipped binary is the `tofu` on its image's
`PATH`, and its kept binaries and plugin cache are under its container's
scratch space (`$TMPDIR/sandcastle/iac`, `…/plugins`), gone when it ends.
So a replay of a pending bundle, a destroy and an expiry run the image's
`tofu` when its bytes hash to the bundle's checksum and download nothing
else of the binary; a bundle of any other binary or version is downloaded
from its release source (`iac_releases`, by default OpenTofu's GitHub
Releases; `terraform_releases` for Terraform), its `SHA256SUMS` and its
archive, and verified again by every execution that runs it. Either way
`init` downloads the stack's providers again, the cache being empty, and
each asset the bundle records is pulled again from the incarnation's
package on Artifact Registry ([gcp](gcp.md#asset-bundles)) as the deployer.
A replay reads no repository of the project (it runs from the bundle) and is
launched with no GitHub token: neither a release download nor Artifact
Registry needs one.

`sandcastle import` ([gcp](gcp-recovery.md#remnants)) runs on a human's
host, whose platform is not the converge job's `linux_amd64` that the
bundle's checksum is of: it resolves the bundle's binary by its name and
version as a create resolves a configured one, for its host (the `tofu` on
`PATH` reporting that version, else one kept or downloaded under
`./sandcastle-import/iac`, which stays between its runs), not by the
checksum: with no such `tofu` on `PATH` and none kept, it downloads that
version's `SHA256SUMS` and archive for its host from the release source of
its instance settings (by default OpenTofu's GitHub Releases) and verifies
it. It reads the bundle and the journal from the Store and reads no
repository of the project. Before it resolves the binary, it pulls each
asset the bundle records by its digest from Artifact Registry with the
operator's own Google credential and unpacks it into a fresh
`./sandcastle-import/assets/<svc>` (one refused stops the import there),
and gives the IaC binary those directories as `assets`; `init` downloads
the providers into `./sandcastle-import/plugins`.

### The provider plugin cache

Each command of an apply or a destroy (`init`, then `apply` or `destroy`)
gets `TF_PLUGIN_CACHE_DIR` set explicitly, over any of the host's or of the
config's `env`:

- **OpenTofu**: the instance's shared `<data>/plugins`. OpenTofu (1.10 and
  later) locks it around `tofu init`, so parallel executions download each
  provider once.
- **Terraform**: a directory of the execution's own, `plugins` under its work
  directory (`<data>/work/<name>/<seq>/<attempt>/plugins`). Terraform's
  cache is not safe for concurrent use, so no two executions share one; each
  downloads its providers again.

The real download over HTTPS is exercised only on the stand
([demo/config.md](../demo/config.md#the-iac-binary-on-the-stand)); every test
of `ci` replaces the fetch of a URL with a double.

On the stand:
[demo/stacks.md](../demo/stacks.md#the-bundle-in-the-store-and-the-digest-a-destroy-runs-from);
the lock: [a foreign lock on the stand](../demo/locks.md#a-foreign-lock-on-the-stand).
