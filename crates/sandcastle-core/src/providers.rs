//! Provider interfaces shared by Google Cloud, the local adapter and test doubles.
//!
//! The installation schedules the reconciler and deploys the service.

use std::{collections::BTreeMap, path::PathBuf, time::Duration};

use async_trait::async_trait;

use crate::config::Output;

pub use documents::{DOCUMENT_LIMIT, Documents, NoDocuments};
pub use github::{
    Advance, CombinedStatus, CommitStatus, GitCommit, GitHub, HookDeliveries, HookDelivery,
    HookPage, Issue, IssueComment, IssueComments, ListedIssue, NewCommit, OpenPull,
    PULL_FILES_LIMIT, PullFile, PullHead, PullRevision, Refused, RepoTokens, TestMerge,
};
pub use iac::{
    ApplyRequest, IacRunner, LeftLocks, PlanRequest, Probe, StackInputs, StackOutput, StillLeads,
};
pub use jobs::{Exit, JobRun, Jobs};
pub use read_state::{NoSharedStates, SharedStates, fresh_dir, outputs_only, write_outputs};
pub use registry::{Collected, Passing, Recorder, Registry, Scan, refused};
pub use secrets::{EnvSecret, NoSecrets, Secrets, read_env_secrets};

mod documents;
mod github;
mod iac;
mod jobs;
pub mod read_state;
mod registry;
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
    /// Use this launch's approved limits even for a destroy without repositories.
    async fn start(
        &self,
        name: &str,
        seq: u64,
        key: &str,
        repos: &[String],
        limits: &crate::config::Limits,
    ) -> Result<String>;
    /// The platform's execution start, when it predates container entry.
    async fn started_at(&self, _id: &str) -> Result<Option<Duration>> {
        Ok(None)
    }
    /// Whether the execution (or the process of `serve` or `sandcastle
    /// reconcile`) `id` still lives, also one an earlier `serve` launched; one
    /// that ended or was killed does not.
    async fn alive(&self, id: &str) -> Result<bool>;
    /// What became of the launch `key`, asked once its launcher is dead or
    /// waits for its answer no more: the
    /// execution it launched, alive or dead, also one its launcher died
    /// before recording; else whether the launch began.
    async fn launched(&self, key: &str) -> Result<Launch>;
    /// Launches attempt `attempt` of the plan set `run` with launch key
    /// `key` and returns the execution id. The execution receives `token`
    /// with read access limited to the PR's repository. Sandcastle's own
    /// secrets stay with the service.
    ///
    /// A plan, apply or drift execution may start even if the launcher
    /// reports an error. Check [`Executor::launched`] before retrying.
    async fn start_root(
        &self,
        _run: &str,
        _attempt: u64,
        _key: &str,
        _token: &str,
    ) -> Result<String> {
        anyhow::bail!("this executor runs no root")
    }
    /// Launches the apply run of the plan set `set` with the launch key
    /// `key`, given `token` as [`Executor::start_root`] gives it;
    /// returns its id once it is launched.
    async fn start_apply(&self, _set: &str, _key: &str, _token: &str) -> Result<String> {
        anyhow::bail!("this executor applies no root")
    }
    /// Launches the drift run `run` with the launch key `key`,
    /// given a token per repository that reads the contents of that one
    /// alone; returns its id once it is launched.
    async fn start_drift(
        &self,
        _run: &str,
        _key: &str,
        _tokens: &BTreeMap<String, String>,
    ) -> Result<String> {
        anyhow::bail!("this executor plans no drift")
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

/// Manages the lock record for each staging's state. Taking and releasing
/// the lock must be atomic across writers. A release checks the generation
/// so a replacement lock survives even if its id was reused.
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

/// One build of an image or an asset bundle. The inputs of its
/// key carry nothing of a staging; what it makes belongs to the incarnation
/// that claimed its key, [`BuildRequest::inc`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildRequest {
    /// Pinned origin when a remote executor must fetch its own copy.
    /// No credential and no mutable service ref crosses this boundary.
    pub source: Option<Box<BuildSource>>,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildSource {
    pub repository: String,
    pub commit: String,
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

/// Compare and swap the claim just before sending a dispatch (None),
/// then save its run ID if GitHub acknowledges it.
pub type Dispatch<'a> = dyn FnMut(Option<u64>) -> Result<()> + Send + 'a;

#[async_trait]
pub trait Builder: Send + Sync {
    /// A composite selects one implementation per output. Recovery requests
    /// the recorded owner. Single implementations return themselves implicitly.
    ///
    /// # Errors
    ///
    /// When the recorded builder connection is unavailable.
    fn select(&self, _output: Output, _owner: Option<&str>) -> Result<Option<&dyn Builder>> {
        Ok(None)
    }

    /// Stable identity of the executor and its publication repository.
    fn owner(&self) -> Option<String> {
        None
    }

    /// Whether a missing run after submission is ambiguous.
    fn fence_dispatch(&self) -> bool {
        false
    }

    /// Builders with a dispatch fence mark it after all preflight reads.
    async fn submit(
        &self,
        request: &BuildRequest,
        _record: &mut Dispatch<'_>,
    ) -> Result<(String, BuildLog)> {
        self.build(request).await
    }

    /// An acknowledged run can be read directly, even after many later runs.
    async fn recover(&self, attempt: &str, _run_id: Option<u64>) -> Result<Attempt> {
        self.find(attempt).await
    }

    /// Resolve storage by the immutable reference, including retired repositories.
    ///
    /// # Errors
    ///
    /// When the repository no longer has a configured connection.
    fn image_store(&self, _reference: &str) -> Result<Option<&dyn Images>> {
        Ok(None)
    }

    /// Make an immutable image available to the consumer before apply.
    async fn prepare(&self, _reference: &str) -> Result<()> {
        Ok(())
    }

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

impl dyn Builder + '_ {
    /// # Errors
    ///
    /// When the operator has removed a required connection.
    pub fn selected(&self, output: Output, owner: Option<&str>) -> Result<&dyn Builder> {
        Ok(self.select(output, owner)?.unwrap_or(self))
    }

    /// Released bundles on Google Cloud held only the digest.
    #[must_use]
    pub fn pinned(&self, image: &str) -> String {
        if image.contains('@') {
            image.to_owned()
        } else {
            self.reference(image)
        }
    }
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
    /// Where a registry deletes a whole version, recheck its digest
    /// before deleting by version ID. Legacy stores untag by name.
    async fn untag_from(&self, tag: &str, _id: &str) -> Result<bool> {
        self.untag(tag).await
    }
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

/// Launches a reconciler pass in an execution of its own, where `serve`
/// runs no loop (gcp).
#[async_trait]
pub trait Passes: Send + Sync {
    /// Asks for it as the scheduler does, with nothing of its own.
    async fn launch(&self) -> Result<()>;
}

/// Fetches a URL of the `IaC` release source ([`crate::binaries`]): its bytes.
///
/// Its error says why none came (a status, a refused connection), naming no
/// address it was redirected to; [`Passing`] for a fault that may pass.
#[async_trait]
pub trait Fetch: Send + Sync {
    async fn get(&self, url: &str) -> Result<Vec<u8>>;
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
/// containers of this instance labelled `sandcastle=<name>`.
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
