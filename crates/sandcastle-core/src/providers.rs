//! The provider traits (PRD §8) the core needs in this milestone. An adapter
//! implements them (`sandcastle-local`, `sandcastle-github`, `sandcastle-iac`);
//! the acceptance tests give each a double.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::Duration,
};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::{config::Output, staging::Outside};

pub use documents::{DOCUMENT_LIMIT, Documents, NoDocuments};
pub use github::{
    GitCommit, GitHub, HookDeliveries, HookDelivery, HookPage, Issue, IssueComment, IssueComments,
    NewCommit, OpenPull, PULL_FILES_LIMIT, PullFile, PullHead, PullRevision, Refused, RepoTokens,
    TestMerge,
};
pub use jobs::{Exit, JobRun, Jobs};
pub use read_state::{NoSharedStates, SharedStates, fresh_dir, outputs_only, write_outputs};
pub use secrets::{EnvSecret, NoSecrets, Secrets, read_env_secrets};

mod documents;
mod github;
mod jobs;
pub mod read_state;
mod secrets;

pub type Result<T> = anyhow::Result<T>;

/// What a tool run gave, with its whole output (stdout, then stderr). A run
/// that fails returns a [`crate::process::ToolFailed`] carrying its output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Logged<T> {
    pub value: T,
    pub output: String,
}

/// Starts `converge` executions and tells whether one still lives.
#[async_trait]
pub trait Executor: Send + Sync {
    /// Launches one execution of `name` for `seq` with the launch key `key`;
    /// returns its id once it is launched. An id names that execution alone:
    /// never a later one that reuses its resources (a process id, say).
    ///
    /// The launch begins when the executor durably marks `key` as begun,
    /// before anything that may run the execution (the spawn). A launcher
    /// that dies before the mark leaves a launch that never began (its start
    /// is claimed again, uncounted); after it, the start is used, even if no
    /// execution was ever spawned ([`Launch::Lost`]).
    ///
    /// `repos`: the repositories the execution reads on GitHub: those of the
    /// config `seq` was admitted under, none for a destroy (it runs from its
    /// bundles). An adapter whose executions do not act as the App gives them
    /// access to exactly these; the local one ignores it.
    async fn start(&self, name: &str, seq: u64, key: &str, repos: &[String]) -> Result<String>;
    /// Whether the execution (or the process of `serve` or `sandcastle
    /// reconcile`) `id` still lives, also one an earlier `serve` launched; one
    /// that ended or was killed does not.
    async fn alive(&self, id: &str) -> Result<bool>;
    /// What became of the launch `key`, asked once its launcher is dead: the
    /// execution it launched, alive or dead, also one its launcher died
    /// before recording; else whether the launch began.
    async fn launched(&self, key: &str) -> Result<Launch>;
    /// Launches the root run of the approval `run` with the launch key
    /// `key` (PRD §14): an execution given `token`, which reads the
    /// contents of the PR's repository alone, and none of Sandcastle's own
    /// secrets; returns its id once it is launched.
    async fn start_root(&self, _run: &str, _key: &str, _token: &str) -> Result<String> {
        anyhow::bail!("this executor runs no root")
    }
}

/// What became of a launch, by its key ([`Executor::launched`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Launch {
    /// It never began: nothing marks it, and its start is not used.
    NotBegun,
    /// It began and no execution of it is known: none was spawned, or one
    /// died before anyone recorded its id. Its start is used.
    Lost,
    /// The execution with this id, alive or dead.
    Execution(String),
}

/// The record of the lock on a staging's `IaC` state, as its backend keeps
/// it: Sandcastle's own, taken by an execution around each apply and
/// destroy, or one another writer left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateLock {
    pub id: String,
    /// Changes with every write of the record, also one that repeats its
    /// id: a release names the one it read.
    pub generation: u64,
    /// Who holds it: an execution's id for Sandcastle's own, any text for
    /// another writer's.
    pub holder: String,
}

/// What an attempt to take the record found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Took {
    /// The record was absent and is now this one.
    Mine(StateLock),
    /// A record was there, and stays: this one.
    Held(StateLock),
}

/// The backend of the staging states (PRD §8 `StateBackend`): the record of
/// each staging's state lock. Every take and release is one step,
/// serialised with every other writer's.
#[async_trait]
pub trait StateBackend: Send + Sync {
    /// The record on the state of `name`, if there is one.
    async fn lock(&self, name: &str) -> Result<Option<StateLock>>;
    /// Writes a record for `holder` with a new random id, only while there
    /// is none; a record found is not overwritten.
    async fn take(&self, name: &str, holder: &str) -> Result<Took>;
    /// Deletes the record of `name` only while it is still at
    /// `generation`; `false` when it changed or is gone.
    async fn release(&self, name: &str, generation: u64) -> Result<bool>;
}

/// One build of an image or an asset bundle (PRD §9.3). The inputs of its
/// key carry nothing of a staging; what it makes belongs to the incarnation
/// that claimed its key, [`BuildRequest::inc`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildRequest {
    /// The fetched source tree, a directory of this attempt alone.
    pub context: PathBuf,
    /// Relative to the context.
    pub dockerfile: String,
    pub target: Option<String>,
    /// Build arguments after `{name}` templating; never the commit SHA.
    pub args: BTreeMap<String, String>,
    /// An image, or (`assets`) the `target` stage's files exported into
    /// [`BuildRequest::exported`], with no image made.
    pub output: Output,
    /// The attempt id the build is tagged with, by which it is found.
    pub attempt: String,
    /// The incarnation whose key this attempt builds (never part of the key).
    pub inc: String,
    /// Where a builder that publishes an `assets` build itself
    /// ([`Builder::publishes`]) puts its artifact: the attempt's tag in the
    /// incarnation's repository ([`Registry::destination`]); `None` for an
    /// image.
    pub destination: Option<String>,
    /// The build secrets the build gets as `BuildKit` secrets, each id
    /// with its source (the config's `build_secrets`): names only, read by
    /// the builder when the build runs; never part of the key.
    pub secrets: BTreeMap<String, String>,
}

impl BuildRequest {
    /// Where an `assets` build exports its files: a directory of this
    /// attempt alone, beside the context.
    #[must_use]
    pub fn exported(&self) -> PathBuf {
        let dir = self.context.parent().unwrap_or(&self.context);
        dir.join(format!("{}.assets", self.attempt))
    }
}

/// What the builder knows of an attempt, found by its tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Attempt {
    /// Still building.
    Running,
    /// Built: the image's digest, and the build's log while the builder
    /// still holds it.
    Finished {
        digest: String,
        log: Option<BuildLog>,
    },
    /// Never submitted, failed, or gone with the execution that ran it.
    Absent,
}

/// A build's log: its whole output, or the builder's own absolute link to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuildLog {
    Output(String),
    Link(String),
}

#[async_trait]
pub trait Builder: Send + Sync {
    /// Submits the build tagged with `request.attempt` and awaits it: the
    /// image's digest, as the tool reports it, with the build's log. An
    /// `assets` build writes the stage's files into
    /// [`BuildRequest::exported`] and gives that directory instead; with a
    /// builder that [`Builder::publishes`], the build itself publishes them
    /// as an asset bundle at [`BuildRequest::destination`] and gives its
    /// digest.
    async fn build(&self, request: &BuildRequest) -> Result<(String, BuildLog)>;
    /// The attempt tagged `attempt`: an image's; an asset bundle's only with
    /// a builder that [`Builder::publishes`] (its digest found by its
    /// destination's tag once the build succeeded), else it is found in
    /// the [`Registry`].
    async fn find(&self, attempt: &str) -> Result<Attempt>;
    /// Whether an `assets` build publishes its asset bundle itself, at
    /// [`BuildRequest::destination`], rather than exporting its files for
    /// the core to push: then nothing pushes an asset bundle, and one found
    /// absent after its build is built again, never pushed.
    fn publishes(&self) -> bool {
        false
    }
    /// The builder's version, a part of every build key.
    async fn version(&self) -> Result<String>;
    /// The tag the build of `attempt` issues to its image: the sweeper
    /// removes only tags Sandcastle issued.
    fn tag(&self, attempt: &str) -> String;
    /// What the stack gets in `images{svc}` for the image `digest`: the
    /// digest (local), or the complete reference in the adapter's registry.
    fn reference(&self, digest: &str) -> String {
        digest.to_owned()
    }
}

/// The instance's OCI registry (PRD §8 `Registry`), which holds the asset
/// bundles.
///
/// Each is an artifact addressed by its manifest's digest, in the repository
/// of its staging incarnation (`inc`, `staging::incarnation`), under the
/// instance's. Nothing reaches another incarnation's repository.
#[async_trait]
pub trait Registry: Send + Sync {
    /// Pushes the files under `dir` as one artifact tagged `tag` (the
    /// attempt that built it) into the repository of `inc`; returns its
    /// digest, `sha256:<hex>`. Before its first upload it gives `record` the
    /// digest of every blob it will upload and, apart, that of the manifest
    /// it will put, and uploads nothing when that fails. A failure names the
    /// digest and the registry.
    async fn push(&self, inc: &str, dir: &Path, tag: &str, record: &Recorder<'_>)
    -> Result<String>;
    /// The digest of the artifact tagged `tag` in the repository of `inc`;
    /// `None` when none is.
    async fn find(&self, inc: &str, tag: &str) -> Result<Option<String>>;
    /// The layer of the artifact `digest` of `inc`, the gzipped tar of its
    /// files, once its manifest is read as an asset bundle's
    /// ([`crate::assets::layer_of`]); [`crate::assets::pull_into`] unpacks
    /// it. A failure names the digest and the registry.
    async fn pull(&self, inc: &str, digest: &str) -> Result<Vec<u8>>;
    /// Deletes the manifest `digest` from the repository of `inc` (and no
    /// other), by digest: the registry drops it with every tag naming it and
    /// keeps its blobs. One already absent counts as deleted. A refusal, or
    /// no answer, is an error naming the digest and the registry (the core
    /// bounds the wait for an answer on its clock, `sweep::REGISTRY_ANSWER`,
    /// here, in `delete_blob` and in `contains`).
    async fn delete(&self, inc: &str, digest: &str) -> Result<()>;
    /// Deletes the tag `tag` from the repository of `inc`, by name, with
    /// whatever of it is written (a tag whose current link a stop cut still
    /// has its index link, which a delete by digest does not find and which
    /// keeps the manifest it names linked); its manifest stays. One absent
    /// counts as deleted. A refusal, or no answer, is an error as `delete`'s.
    async fn delete_tag(&self, inc: &str, tag: &str) -> Result<()>;
    /// Deletes the blob `digest` from the repository of `inc` (and no
    /// other: another repository's blob of the same digest stays). One the
    /// repository does not know counts as deleted.
    async fn delete_blob(&self, inc: &str, digest: &str) -> Result<()>;
    /// Whether the repository of `inc` holds the artifact `digest`. A
    /// registry that does not answer is an error naming the digest and the
    /// registry, never `false`.
    async fn contains(&self, inc: &str, digest: &str) -> Result<bool>;
    /// The artifact's full reference, `<registry>/<repository>@<digest>`.
    fn reference(&self, inc: &str, digest: &str) -> String;
    /// The full reference of the tag `tag` in the repository of `inc`,
    /// `<registry>/<repository>:<tag>`: where a builder that publishes an
    /// asset bundle itself puts it ([`BuildRequest::destination`]).
    fn destination(&self, inc: &str, tag: &str) -> String;
    /// Which of `digests` (blobs or manifests, `sha256:<hex>`) are
    /// *eligible*: their data is stored and no repository links them (no
    /// `link` file names them in any repository's `_layers` or
    /// `_manifests`), each with the bytes of its data; told without
    /// interrupting the registry. A digest whose links could not be read is
    /// unresolved, never eligible nor linked. On Artifact Registry deleting
    /// a version frees its bytes: nothing is ever eligible there.
    async fn eligible(&self, digests: &[String]) -> Result<Scan>;
    /// Frees the stored data of those of `digests` still eligible, checked
    /// again where no write can land meanwhile (on the local adapter: the
    /// registry stopped, the instance's registry gate held, then started and
    /// answering again before it returns), and reports what it freed. It
    /// deletes no manifest, tag or link, and frees nothing a link names.
    /// What the collection deleted it gives `record` before the registry
    /// accepts a write again (a later push may link a freed digest anew, so
    /// no later scan can tell it was freed), and starts nothing when that
    /// fails. Called again after a failure or by a taker, it finishes what an
    /// earlier call left (a collector still running ends first). On
    /// Artifact Registry it frees nothing.
    async fn free(&self, digests: &[String], record: &Collected<'_>) -> Result<Scan>;
}

/// What a push gives before its first upload: the blob digests it will
/// upload, and the digest of the manifest it will put.
pub type Recorder<'a> = dyn for<'b> Fn(&'b [String], &'b str) -> Result<()> + Send + Sync + 'a;

/// What [`Registry::free`] gives before the registry accepts writes again.
///
/// It is the scan of its collection (its `unlinked`, the data it deleted; a
/// digest in none of its lists is absent, deleted by an earlier collection).
pub type Collected<'a> = dyn Fn(&Scan) -> Result<()> + Send + Sync + 'a;

/// What the registry's storage holds of some digests, as
/// [`Registry::eligible`] or [`Registry::free`] tells it. A digest in none
/// of the three has no data stored.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scan {
    /// No repository links it: its bytes, stored (eligible) or freed.
    pub unlinked: BTreeMap<String, u64>,
    /// A repository links it: its data stays.
    pub linked: BTreeSet<String>,
    /// Its links could not be read, with why: it is neither.
    pub unresolved: BTreeMap<String, String>,
}

/// An image of this instance, as the image store lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    /// Its ID, `sha256:<hex>`.
    pub id: String,
    /// Every tag it carries (`repository:tag`), Sandcastle's or not.
    pub tags: Vec<String>,
}

/// The images of this instance in its image store (Docker's locally,
/// Artifact Registry's on gcp), for the sweeper.
#[async_trait]
pub trait Images: Send + Sync {
    /// The images labelled with this instance (`sandcastle-instance`), each
    /// with its tags; none of another instance.
    async fn list(&self) -> Result<Vec<Image>>;
    /// Removes the tag `tag`, by the tag alone and never forced: the store
    /// deletes the image with its last tag unless a container uses it.
    /// `false` when no image carries the tag; an error when the store
    /// refuses.
    async fn untag(&self, tag: &str) -> Result<bool>;
    /// Deletes the image `id` once no tag is left on it, never forced: done
    /// when it returns (gone, absent, or kept by a tag that is not ours);
    /// an error leaves the removal outstanding. The local store deletes an
    /// image with its last tag: nothing is left to do there.
    async fn delete(&self, _id: &str) -> Result<()> {
        Ok(())
    }
}

/// Launches the execution that removes what a reconciler pass found owed,
/// where the pass's own identity may not remove it (gcp: the deployer's).
#[async_trait]
pub trait Remover: Send + Sync {
    /// Launches it under the launch key `key` (marked as
    /// [`Executor::start`] marks one), with no GitHub access: its id.
    async fn launch(&self, key: &str) -> Result<String>;
}

/// The inputs of the stack contract (PRD §9.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StackInputs {
    pub name: String,
    pub images: BTreeMap<String, String>,
    /// Each asset bundle by digest in a bundle; the local directory it was
    /// pulled into in the request that runs it.
    pub assets: BTreeMap<String, String>,
    pub refs: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyRequest {
    /// The `IaC` executable to run: the config's at apply, the bundle's at
    /// destroy and replay.
    pub binary: String,
    /// Which binary that executable is (`tofu`, `terraform`), as the
    /// bundle records it: what messages name and how its run is set up.
    pub iac: String,
    /// The execution's own work directory: nothing another execution
    /// writes is under it.
    pub work: PathBuf,
    /// The stack's root module, materialised from its bundle.
    pub dir: PathBuf,
    pub inputs: StackInputs,
    /// The config's `env` (PRD §12) at apply; the bundle's at destroy.
    pub env: BTreeMap<String, String>,
    /// The bundle's `env_secrets`, by variable, each read again for this
    /// run: their values go to the `IaC` process's environment alone, never
    /// into an import command or anything Sandcastle writes.
    pub secrets: BTreeMap<String, EnvSecret>,
    /// The run-local state files of the bundle's `read_state`, in its
    /// order, each the outputs only of a listed state read for this run
    /// ([`write_outputs`]): the stack's variable [`read_state::VARIABLE`].
    pub read_state: Vec<PathBuf>,
    /// The digest of the bundle it runs, which an import command names.
    pub bundle: String,
}

/// The stack's `sandcastle` output (PRD §9.1).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StackOutput {
    pub urls: BTreeMap<String, String>,
    /// The migration jobs to run after the apply, in order.
    pub migrate: Vec<String>,
    pub probes: Vec<Probe>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    pub url: String,
    /// Accepted HTTP statuses.
    pub status: Vec<u16>,
    /// A substring the body must hold.
    pub contains: Option<String>,
    /// How long the condition may take to hold, on the injected clock.
    pub timeout: Duration,
}

/// Fetches a URL of the `IaC` release source ([`crate::binaries`]): its bytes,
/// or an error saying why none came (a status, a refused connection).
#[async_trait]
pub trait Fetch: Send + Sync {
    async fn get(&self, url: &str) -> Result<Vec<u8>>;
}

#[async_trait]
pub trait IacRunner: Send + Sync {
    /// Applies the stack; the output is the `IaC` run's, never that of a
    /// command that prints sensitive values (`tofu output -json`).
    async fn apply(&self, request: &ApplyRequest) -> Result<Logged<StackOutput>>;
    /// Destroys what the stack applied with the same module and inputs;
    /// returns the `IaC` run's output.
    async fn destroy(&self, request: &ApplyRequest) -> Result<String>;
    /// The resource addresses the staging's state still holds (none when it
    /// has no state), as the executable `binary`, of the binary `iac`
    /// (`tofu`, `terraform`), lists them.
    async fn state(&self, name: &str, binary: &str, iac: &str) -> Result<Vec<String>>;
    /// The containers of `labelled` that the staging's state does not hold,
    /// each with the command that imports it there as `request` would apply
    /// (PRD §10). A container is held when a managed Docker container
    /// resource of the state, in any module, is that container, matched by
    /// its id; a data source or another resource carrying the id does not
    /// hold it. It reads the state file alone: it runs no command (none
    /// that prints sensitive values) and takes no lock.
    async fn outside(&self, request: &ApplyRequest, labelled: &[Labelled]) -> Result<Vec<Outside>>;
    /// The version the executable `binary` reports; an error when it cannot
    /// run.
    async fn version(&self, binary: &str) -> Result<String>;
    /// Removes the staging's state.
    async fn remove_state(&self, name: &str) -> Result<()>;
    /// Plans a long-lived root (PRD §14): `init`, then `plan` saved to
    /// `request.out`, in the root's own directory with the backend its own
    /// code declares, nothing overriding it; returns the run's output (a
    /// failure a [`crate::process::ToolFailed`] carrying it).
    async fn plan(&self, _request: &PlanRequest) -> Result<Logged<()>> {
        anyhow::bail!("this runner plans no root")
    }
}

/// The plan of one long-lived root on a checkout of its merge commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanRequest {
    /// The `IaC` executable: the config's binary, as a staging's apply runs.
    pub binary: String,
    /// Which binary that is (`tofu`, `terraform`).
    pub iac: String,
    /// The root's directory in the checkout: planned as it is, nothing
    /// written into it by Sandcastle.
    pub dir: PathBuf,
    /// Where the plan is saved, outside `dir`.
    pub out: PathBuf,
    /// The run's own scratch directory, outside the checkout: the tool's
    /// data directory and its plugins go there.
    pub work: PathBuf,
}

/// A container labelled with a staging and the instance.
///
/// Its name and its full id, as the daemon lists them, when it was created
/// and whether the instance's own identity created it. On Google Cloud it is a Cloud Run
/// service: `name` its full resource name, `id` its `uid`, `created` its
/// `createTime`, made by the instance when its `creator` is the settings'
/// `deployer_account`; docker records no creator, so on the local adapter
/// every container is the instance's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Labelled {
    pub name: String,
    pub id: String,
    /// Since the epoch; `None` when the listing gives no time it reads.
    pub created: Option<Duration>,
    pub by_instance: bool,
}

/// What the stack may have left of a staging outside its state: the
/// containers of this instance labelled `sandcastle=<name>` (PRD §9.1).
#[async_trait]
pub trait Remnants: Send + Sync {
    async fn containers(&self, name: &str) -> Result<Vec<Labelled>>;
    /// Removes the container `found` only while it is still that one (its
    /// `id`): `false` when it is gone or another took its name, nothing
    /// removed then.
    async fn remove(&self, found: &Labelled) -> Result<bool>;
}

pub struct ProbeResponse {
    pub status: u16,
    pub body: String,
}

/// One HTTP GET of a probe's URL.
#[async_trait]
pub trait Prober: Send + Sync {
    async fn get(&self, url: &str) -> Result<ProbeResponse>;
}
