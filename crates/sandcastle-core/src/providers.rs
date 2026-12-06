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

pub type Result<T> = anyhow::Result<T>;

/// What a tool run gave, with its whole output (stdout, then stderr). A run
/// that fails returns a [`crate::process::ToolFailed`] carrying its output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Logged<T> {
    pub value: T,
    pub output: String,
}

/// A pull request's head, as [`GitHub::pull_request`] reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullHead {
    pub sha: String,
    /// The name of its head branch (`head.ref`), in the head's repository.
    pub branch: String,
    /// The head lives in a fork: its repository is not the PR's base
    /// repository, or GitHub no longer has it (`head.repo` null).
    pub fork: bool,
}

/// The part of GitHub the core reads.
#[async_trait]
pub trait GitHub: Send + Sync {
    async fn default_branch(&self, repo: &str) -> Result<String>;
    /// The commit SHA of a branch or a SHA; `None` when it does not resolve.
    async fn resolve(&self, repo: &str, reference: &str) -> Result<Option<String>>;
    /// The commit SHA of the branch `name` of `repo` (GitHub's `GET
    /// /repos/{repo}/branches/{name}`): only a branch, never a commit SHA or
    /// a prefix of one, even of hex digits; `None` when `repo` has no such
    /// branch, an error when GitHub fails.
    async fn branch(&self, repo: &str, name: &str) -> Result<Option<String>>;
    /// The head of pull request `number` of `repo`, whatever its state
    /// (GitHub's `GET /repos/{repo}/pulls/{number}`): its last head commit
    /// and whether that head lives in another repository (a fork); `None`
    /// when `repo` has no such PR (an issue's number answers 404 there).
    async fn pull_request(&self, repo: &str, number: u64) -> Result<Option<PullHead>>;
    /// Writes the tree of `repo` at `sha` into the empty directory `dest`.
    async fn fetch(&self, repo: &str, sha: &str, dest: &std::path::Path) -> Result<()>;
    /// The bytes of the file `path` (relative to the root, `/`-separated)
    /// of `repo` at the commit `sha`; `None` when no such file is there
    /// (GitHub's contents API, raw). It reads the control repository's
    /// config ([`crate::config::head`]).
    async fn file(&self, repo: &str, sha: &str, path: &str) -> Result<Option<Vec<u8>>>;
    /// The login of the account the GitHub token `token` names (`GET
    /// /user`); `None` when GitHub refuses the token. The token goes only
    /// into the request to GitHub: never into an error or a log.
    async fn user(&self, token: &str) -> Result<Option<String>>;
    /// The URL of the GitHub App's user authorization page, where a browser
    /// goes with `state`, the PKCE `challenge` (S256) and `redirect_uri`, the
    /// callback GitHub sends it back to with a code and that state.
    ///
    /// # Errors
    ///
    /// When the GitHub App is not configured or the URL cannot be built.
    fn authorize_url(&self, state: &str, challenge: &str, redirect_uri: &str) -> Result<String>;
    /// Exchanges a code of the user authorization for a user token (GitHub's
    /// `login/oauth/access_token`, with the App's client id and secret, the
    /// PKCE `verifier` and the `redirect_uri` the code was sent to). Any
    /// refusal is an error; no error names the code, verifier, secret or
    /// token.
    async fn exchange_code(&self, code: &str, verifier: &str, redirect_uri: &str)
    -> Result<String>;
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
    async fn start(&self, name: &str, seq: u64, key: &str) -> Result<String>;
    /// Whether the execution (or the process of `serve` or `sandcastle
    /// reconcile`) `id` still lives, also one an earlier `serve` launched; one
    /// that ended or was killed does not.
    async fn alive(&self, id: &str) -> Result<bool>;
    /// What became of the launch `key`, asked once its launcher is dead: the
    /// execution it launched, alive or dead, also one its launcher died
    /// before recording; else whether the launch began.
    async fn launched(&self, key: &str) -> Result<Launch>;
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

/// One build of an image or an asset bundle (PRD §9.3). Its inputs carry
/// nothing of a staging; what it makes belongs to the incarnation that
/// claimed its key.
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
    /// Built: the image's digest, and the build's output while the builder
    /// still holds it.
    Finished {
        digest: String,
        output: Option<String>,
    },
    /// Never submitted, failed, or gone with the execution that ran it.
    Absent,
}

#[async_trait]
pub trait Builder: Send + Sync {
    /// Submits the build tagged with `request.attempt` and awaits it: the
    /// image's digest, as the tool reports it, with the build's output. An
    /// `assets` build writes the stage's files into
    /// [`BuildRequest::exported`] and gives that directory instead.
    async fn build(&self, request: &BuildRequest) -> Result<Logged<String>>;
    /// The image attempt tagged `attempt` (an asset attempt is found in the
    /// [`Registry`]).
    async fn find(&self, attempt: &str) -> Result<Attempt>;
    /// The builder's version, a part of every build key.
    async fn version(&self) -> Result<String>;
    /// The tag the build of `attempt` issues to its image: the sweeper
    /// removes only tags Sandcastle issued.
    fn tag(&self, attempt: &str) -> String;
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
    /// Writes the files of the artifact `digest` of `inc` into the empty
    /// directory `dest`. A failure names the digest and the registry.
    async fn pull(&self, inc: &str, digest: &str, dest: &Path) -> Result<()>;
    /// Deletes the manifest `digest` from the repository of `inc` (and no
    /// other), by digest: the registry drops it with every tag naming it and
    /// keeps its blobs. One already absent counts as deleted. A refusal, or
    /// no answer, is an error naming the digest and the registry (the core
    /// bounds the wait for an answer on its clock, `sweep::REGISTRY_ANSWER`,
    /// here, in `delete_blob` and in `contains`).
    async fn delete(&self, inc: &str, digest: &str) -> Result<()>;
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

/// The images of this instance in the local image store (Docker's), for the
/// sweeper.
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
}

/// A container labelled with a staging and the instance: its name and its
/// full id, as the daemon lists them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Labelled {
    pub name: String,
    pub id: String,
}

/// What the stack may have left of a staging outside its state: the
/// containers of this instance labelled `sandcastle=<name>` (PRD §9.1).
#[async_trait]
pub trait Remnants: Send + Sync {
    async fn containers(&self, name: &str) -> Result<Vec<Labelled>>;
}

/// Runs the migration jobs a stack declares (PRD §8 `Jobs`).
#[async_trait]
pub trait Jobs: Send + Sync {
    /// Runs the job `job` of the staging `name` to its end and returns its
    /// exit status and whole output; an error only when it could not run.
    async fn run(&self, name: &str, job: &str) -> Result<JobRun>;
}

/// A migration job run to its end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobRun {
    /// The exit code; `None` when a signal ended the job.
    pub code: Option<i32>,
    /// stdout, then stderr.
    pub output: String,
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

/// The most a client's metadata document may hold, in bytes.
pub const DOCUMENT_LIMIT: usize = 64 * 1024;

/// Fetches a client's metadata document (PRD §11.2: a client whose id is
/// the URL of its document).
#[async_trait]
pub trait Documents: Send + Sync {
    /// The body of a `200` answer to a GET of `url`, at most
    /// [`DOCUMENT_LIMIT`] bytes. Any other status (a redirect included, never
    /// followed), a failed connection or a body past the limit is an error;
    /// a body past the limit is not read further. The core bounds the whole
    /// fetch on its clock.
    async fn fetch(&self, url: &str) -> Result<Vec<u8>>;
}

/// The fetcher of an instance that fetches no documents: every fetch fails.
pub struct NoDocuments;

#[async_trait]
impl Documents for NoDocuments {
    async fn fetch(&self, _url: &str) -> Result<Vec<u8>> {
        anyhow::bail!("this instance fetches no client metadata documents")
    }
}

/// A comment of an issue, as GitHub lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueComment {
    pub id: u64,
    /// Its author's login.
    pub login: String,
    /// Whether its author is of type `Bot`.
    pub bot: bool,
    pub body: String,
}

/// GitHub's issue comments and collaborator permissions, as the GitHub App's
/// bot (its installation's token).
///
/// It is what commands by comment read and write. Only `serve` has one. The
/// core bounds each call on its clock.
#[async_trait]
pub trait IssueComments: Send + Sync {
    /// The bot's own login: the author of every comment [`Self::post`]
    /// writes, and of no other.
    fn login(&self) -> &str;
    /// `login`'s permission on `repo` (`owner/name`), as GitHub's
    /// collaborator permission names it: `admin`, `write`, `read` or `none`.
    async fn permission(&self, repo: &str, login: &str) -> Result<String>;
    /// Every comment of `repo`'s issue `number`, oldest first.
    async fn comments(&self, repo: &str, number: u64) -> Result<Vec<IssueComment>>;
    /// Posts `body` as a new comment on `repo`'s issue `number`, authored by
    /// the bot; its id. An error may still have left the comment posted (no
    /// answer came).
    async fn post(&self, repo: &str, number: u64, body: &str) -> Result<u64>;
    /// Replaces the body of `repo`'s issue comment `id` with `body`
    /// (`PATCH /repos/{repo}/issues/comments/{id}`); the core edits only the
    /// bot's own recorded reply. An error may still have left the comment
    /// edited (no answer came).
    async fn edit(&self, repo: &str, id: u64, body: &str) -> Result<()>;
}
