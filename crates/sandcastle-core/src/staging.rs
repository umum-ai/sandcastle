//! What the surfaces return for a staging: the handle and the result block
//! (PRD §6.6, `sandcastle-result/v1`).

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The longest a `wait` may block (PRD §6.1).
pub const MAX_WAIT_SECONDS: u64 = 15 * 60;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Handle {
    pub name: String,
    pub seq: u64,
    /// The request id the command was recorded under: the one given, or
    /// the one the server made.
    pub request_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Converging,
    Ready,
    Failed,
    Destroyed,
    /// The seq's stack content is not trusted (PRD §11.1): nothing was
    /// built or applied, and `approval` names what an approver must
    /// approve; an approval restarts the same seq. Ends a `wait` at once.
    AwaitingApproval,
    /// Sandcastle cannot settle the seq's outcome by itself (PRD §10):
    /// nothing was applied, and `attention` names what a human must
    /// inspect. An approver clears it (`unlock`, or a new update or
    /// destroy); the reconciler never restarts or expires it. Ends a `wait`
    /// at once.
    NeedsAttention,
    /// Only `wait` answers it, for a seq a newer command superseded; never
    /// stored, never answered by `get` or `list`.
    Superseded,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Pinned {
    /// The ref as asked: a branch, a commit SHA or `#<PR>` (an override
    /// only), or the default branch when none was given.
    pub requested: String,
    /// The commit SHA it resolved to at admission.
    pub sha: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StagingError {
    /// The step that failed: `resolve`, `start`, `build`, `apply`,
    /// `migrate`, `probe` or `destroy`.
    pub step: String,
    pub message: String,
    /// The end of the failing tool's output, at most 40 lines and 4 KiB; for
    /// a probe, the URL checked and what it last got. Empty where no tool ran.
    pub excerpt: String,
    /// Links to the failing tool's full output.
    pub links: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ResultBlock {
    /// Always `sandcastle-result/v1`.
    pub version: String,
    pub name: String,
    pub seq: u64,
    pub status: Status,
    /// With `superseded`: the seq whose admission superseded this one (the
    /// next admitted seq), and every field below is empty. Otherwise null.
    pub superseded_by: Option<u64>,
    /// The issue (`owner/repo#N`) a comment created the staging's
    /// incarnation from, which binds it until it is destroyed; null when
    /// none (and with `superseded`).
    pub basis: Option<String>,
    /// Service → requested ref and its SHA.
    pub composition: BTreeMap<String, Pinned>,
    /// Service → URL, from the stack's `sandcastle` output.
    pub urls: BTreeMap<String, String>,
    /// Phase → whole seconds it took (`resolve`, `build`, `apply`, `migrate`,
    /// `probe`, `destroy`).
    pub phases: BTreeMap<String, u64>,
    /// Service → the image it runs and the build that made it.
    pub builds: BTreeMap<String, ImageBuild>,
    pub error: Option<StagingError>,
    /// With `awaiting_approval`: what waits for an approver. Otherwise null.
    pub approval: Option<Approval>,
    /// With `needs_attention`: what a human must inspect. Otherwise null.
    pub attention: Option<Attention>,
    /// When the staging's create expires (its time plus `limits.ttl`), RFC3339 UTC.
    pub expires_at: String,
}

/// What a seq in `needs_attention` waits on a human for (PRD §6.6
/// `attention`): its cause, and the fields of that cause: `lock`, or
/// `outside_state` with `resources` and `message`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Attention {
    pub cause: Cause,
    /// With `lock`: the lock on the staging's `IaC` state that no dead
    /// execution of this staging left.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock: Option<HeldLock>,
    /// With `outside_state`: each container labelled with the staging and
    /// the instance that its `IaC` state does not hold.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resources: Vec<Outside>,
    /// With `outside_state`: what a human does, replacing `<address>` in
    /// each `import` with the stack's resource address of that container.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Cause {
    /// The staging's `IaC` state is locked by another writer: an approver
    /// releases it with `unlock <name> <lock.id>` once its holder is done,
    /// or it is removed by hand and an approver sends an update or destroy.
    Lock,
    /// Containers labelled with the staging are outside its `IaC` state
    /// (a crash mid-apply can leave one): each is imported or removed by
    /// hand, and an approver sends an update or destroy.
    OutsideState,
}

/// A container outside a staging's `IaC` state.
///
/// It has its name, its full container id, and the command that imports it
/// into the staging's state when run on the instance's host in a POSIX shell
/// with `<address>` replaced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Outside {
    pub name: String,
    pub id: String,
    pub import: String,
}

/// The placeholder of the resource address in an [`Outside::import`].
pub const ADDRESS: &str = "<address>";

impl Attention {
    /// The attention of containers outside the staging's state.
    #[must_use]
    pub fn outside(resources: Vec<Outside>) -> Self {
        Self {
            cause: Cause::OutsideState,
            lock: None,
            resources,
            message: Some(format!(
                "containers labelled with this staging are outside its IaC state: import each by running its `import` on the instance's host with {ADDRESS} replaced by the stack's resource address of that container, or remove it; then an approver sends an update (or a destroy)"
            )),
        }
    }
}

/// A lock on a staging's `IaC` state, as a human sees it: its id (what
/// `unlock` takes) and its holder (an execution's id, or any text another
/// writer put there).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HeldLock {
    pub id: String,
    pub holder: String,
}

/// The image a service runs (PRD §6.6 `builds`): its digest, whether this
/// seq built it or reused it, the build that made it and that build's
/// output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ImageBuild {
    /// What the stack runs: the image digest, which pins it; of an asset
    /// bundle, the artifact's digest, which it is pulled by.
    pub digest: String,
    /// An asset bundle's full reference in the registry,
    /// `<registry>/<repository>@<digest>`; none for an image.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    /// Built for this seq; else reused from an earlier build.
    pub built: bool,
    /// The staging and seq whose build made it.
    pub from: BuildRef,
    /// The build's full output, or a note that it was lost.
    pub link: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BuildRef {
    pub name: String,
    pub seq: u64,
}

/// What a seq waiting for approval waits on (PRD §6.6 `approval`).
///
/// It is the id of its pending manifest (16 hex of the manifest's digest;
/// stagings waiting on the same content share it) and its untrusted
/// components.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Approval {
    pub id: String,
    pub components: Vec<Component>,
}

/// An untrusted component.
///
/// It has the repository and entry directory of its content, and each
/// directory of its closure (the entry directory included, sorted) with a link
/// to it at its commit on the configured GitHub web address
/// (`<web>/<owner>/<repo>/tree/<sha>/<path>`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Component {
    pub repo: String,
    pub path: String,
    pub directories: Vec<Directory>,
    /// Each directory of a remote module the component reaches (its
    /// repository at the pinned commit), sorted by repository, commit and
    /// path; absent when it reaches none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remote_modules: Vec<RemoteModule>,
}

/// A directory of a remote module: its repository, the commit it is
/// pinned to, its path there and a link to it at that commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RemoteModule {
    pub repo: String,
    pub commit: String,
    pub path: String,
    pub diff_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Directory {
    pub path: String,
    pub diff_url: String,
}

impl Component {
    /// The component of the entry directory `path` of `repo` (`owner/name`)
    /// at the commit `sha` whose closure is `directories`, each linked on
    /// GitHub's web (`github.web`, else `github.url`).
    #[must_use]
    pub fn at(
        github: &crate::config::GitHub,
        repo: &str,
        sha: &str,
        path: &str,
        directories: &[String],
    ) -> Self {
        let mut directories: Vec<_> = directories
            .iter()
            .map(|d| Directory::at(github, repo, sha, d))
            .collect();
        directories.sort_by(|a, b| a.path.cmp(&b.path));
        Self {
            repo: repo.to_owned(),
            path: path.trim_matches('/').to_owned(),
            directories,
            remote_modules: Vec::new(),
        }
    }

    /// The same, listing each directory of the remote modules `remotes`
    /// (a closure's), linked as its own directories are.
    #[must_use]
    pub fn with_remotes(
        mut self,
        github: &crate::config::GitHub,
        remotes: &[crate::closure::Remote],
    ) -> Self {
        for r in remotes {
            for d in &r.directories {
                let Directory { path, diff_url } = Directory::at(github, &r.repo, &r.sha, d);
                self.remote_modules.push(RemoteModule {
                    repo: r.repo.clone(),
                    commit: r.sha.clone(),
                    path,
                    diff_url,
                });
            }
        }
        self
    }
}

impl Directory {
    /// The directory `path` of `repo` at the commit `sha`, linked on
    /// GitHub's web (`github.web`, else `github.url`).
    #[must_use]
    pub fn at(github: &crate::config::GitHub, repo: &str, sha: &str, path: &str) -> Self {
        let web = github.web.as_deref().unwrap_or(&github.url);
        let path = path.trim_matches('/');
        // each segment percent-encoded (a `#` or `?` of a directory's name
        // stays in the path); `.` and empty ones dropped, so the repository's
        // root links to `/tree/<sha>`
        let segments = encode_path(path);
        Self {
            path: path.to_owned(),
            diff_url: format!("{}/{repo}/tree/{sha}{segments}", web.trim_end_matches('/')),
        }
    }
}

/// `path`'s segments, each as `/` and the segment encoded; `.` and empty
/// ones dropped.
pub(crate) fn encode_path(path: &str) -> String {
    path.split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .fold(String::new(), |mut out, s| {
            out.push('/');
            out.push_str(&encode_segment(s));
            out
        })
}

/// `segment` with every byte but RFC 3986's unreserved ones as `%XX`.
pub(crate) fn encode_segment(segment: &str) -> String {
    segment
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            b => format!("%{b:02X}"),
        })
        .collect()
}

/// What `approve` answers: the approval it accepted (its components now
/// trusted) and each staging it restarted, at the seq that goes on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Approved {
    pub id: String,
    pub components: Vec<Component>,
    pub restarted: Vec<BuildRef>,
}

/// What `destroy` answers: the handle of the admitted `down` (status
/// `converging`), or of a staging already destroyed (status `destroyed`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DestroyHandle {
    pub name: String,
    pub seq: u64,
    pub status: Status,
    /// The request id the command was recorded under: the one given, or
    /// the one the server made.
    pub request_id: String,
}

/// One live staging, as `list` shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Live {
    pub name: String,
    pub seq: u64,
    pub status: Status,
    /// The block's `approval`.
    pub approval: Option<Approval>,
    /// The block's `attention`.
    pub attention: Option<Attention>,
    pub expires_at: String,
    /// The block's `composition`: each service's ref as asked and its SHA.
    pub composition: BTreeMap<String, Pinned>,
}

pub const RESULT_VERSION: &str = "sandcastle-result/v1";

impl ResultBlock {
    /// The block with its error's and its builds' links, recorded as paths,
    /// under `base` (the instance's `public_url`), as every surface answers
    /// them.
    #[must_use]
    pub fn under(mut self, base: &str) -> Self {
        if let Some(error) = &mut self.error {
            for link in &mut error.links {
                link.insert_str(0, base);
            }
        }
        for image in self.builds.values_mut() {
            image.link.insert_str(0, base);
        }
        self
    }
}

impl Status {
    #[must_use]
    pub fn is_terminal(self) -> bool {
        self != Self::Converging
    }

    /// Converging, or waiting on a human: a newer command supersedes it.
    #[must_use]
    pub const fn waits(self) -> bool {
        matches!(
            self,
            Self::Converging | Self::AwaitingApproval | Self::NeedsAttention
        )
    }
}

/// The record of one staging in the Store, `journal/<name>` (PRD §7.2, the
/// part this milestone needs).
///
/// It holds what is shown, the command of the current (latest admitted) seq,
/// the stack it is applied from, its expiry, the execution that runs and the
/// seqs that were superseded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Journal {
    pub result: ResultBlock,
    /// The command of the current seq.
    pub op: Op,
    /// The stack repository at the current create's admission.
    pub stack: StackPin,
    /// When the current create expires, since the epoch, at the clock's full
    /// precision: no automatic `down` may start before it.
    pub expires: Duration,
    /// The expiry check queued the current create's automatic `down`; it
    /// queues one per create.
    pub expired: bool,
    /// The bundles (`bundles/<digest>`, PRD §9.4) whose apply may have
    /// written the `IaC` state, oldest first: each apply's bundle is added
    /// before it runs, and one that succeeds leaves only itself, since the
    /// state then holds only what it manages. A destroy runs from the newest
    /// and falls back to older ones while the state is not empty (an update
    /// whose new stack fails `init` touched nothing); one that empties the
    /// state leaves none.
    pub bundles: Vec<String>,
    /// The bundle of the last apply that succeeded.
    pub good: Option<String>,
    /// The lease of the staging's one execution (PRD §7.2): claimed when an
    /// execution is launched, taken by it, released in the write of the
    /// terminal status.
    pub lease: Option<Lease>,
    /// The apply attempt that runs: set with its pending bundle before the
    /// apply, cleared when it ends. A dead one's attempt left here is applied
    /// again by the next execution of its seq.
    pub pending: Option<Pending>,
    /// The execution that is about to hold, or holds, the record of the
    /// staging's state lock: written before it takes the record, cleared
    /// once it released it. A record whose holder is this execution, dead,
    /// is released by the next execution that needs the state.
    pub locker: Option<String>,
    /// With `needs_attention` for a lock: the record found, its generation
    /// included.
    pub foreign: Option<Lock>,
    /// The record an approver's `unlock` released for the current seq: its
    /// run deletes it only while it is still at that generation.
    pub unlocked: Option<Unlocked>,
    /// The seqs admitted while they were still converging: each was
    /// superseded by the seq after it and never ends otherwise.
    pub superseded: BTreeSet<u64>,
    /// The request id of the command that admitted each seq (an automatic
    /// `down` has none): the evidence that a receipt was admitted when its
    /// own update never landed.
    pub receipts: BTreeMap<u64, String>,
    /// The seqs a comment admitted whose reply has not taken their end yet
    /// (see [`Journal::keep`]).
    pub commented: BTreeSet<u64>,
    /// The result of each such seq that ended (`ready`, `failed`,
    /// `destroyed`) before a newer seq replaced it, kept for its reply
    /// until the reply has taken it.
    pub kept: BTreeMap<u64, ResultBlock>,
    /// The end a comment's destroy of a destroyed staging was answered
    /// with, by the comment's request id, until its reply has taken it:
    /// the same comment admitted again (a lost receipt write) is answered
    /// with it, even once a create made the name live, and each such reply
    /// has its own.
    pub answered: BTreeMap<String, ResultBlock>,
    /// The seq of the create that began the staging's incarnation (a name
    /// from a create to the destroy that ends it): what its builds made and
    /// its bundles are of that incarnation alone ([`incarnation`]).
    pub created: u64,
    /// The newest seq of the incarnation that ended `ready` (0: none): a
    /// sweep hold of an earlier seq no longer counts.
    pub ready: u64,
    /// With `awaiting_approval`: the digests of `result.approval`'s
    /// components with their roles, in its order (the pending manifest),
    /// whose trust records an approval writes.
    pub untrusted: Vec<Untrusted>,
    /// The approved config the current seq was admitted under: its pins were
    /// resolved against it, and every execution of the seq takes its sources
    /// (stack, `repos`, services) from it; `env` and `iac` come from the
    /// config current when the execution starts, kept across its handoffs.
    pub config: crate::control::Current,
}

/// A record of a lock on a staging's state, as the journal keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lock {
    pub id: String,
    pub generation: u64,
    pub holder: String,
}

/// An approver's release of a lock: the record (id and generation) and who.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unlocked {
    pub id: String,
    pub generation: u64,
    pub by: String,
}

/// What `unlock` answers: the staging, the seq that goes on and the lock
/// released for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Unlock {
    pub name: String,
    pub seq: u64,
    pub lock: HeldLock,
}

/// An untrusted component of a seq: its digest and its role (`stack`,
/// `service`), which its trust record keeps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Untrusted {
    pub digest: String,
    pub role: String,
}

impl Journal {
    /// The staging's incarnation, as [`incarnation`] names it.
    #[must_use]
    pub fn incarnation(&self) -> String {
        incarnation(&self.result.name, self.created)
    }

    /// Before a newer seq replaces `ended` (the record's current result):
    /// when a comment admitted it, its end is kept for its reply, so that
    /// the reply shows its own seq's result whenever `serve` publishes it.
    /// A seq that still waits is superseded instead ([`Journal::superseded`]).
    pub fn keep(&mut self, ended: &ResultBlock) {
        if self.commented.remove(&ended.seq) && !ended.status.waits() {
            self.kept.insert(ended.seq, ended.clone());
        }
    }

    /// Whether a command by comment from `basis` is refused: the staging is
    /// live and bound to another basis.
    #[must_use]
    pub fn bound_elsewhere(&self, basis: Option<&str>) -> Option<&str> {
        let bound = self.result.basis.as_deref()?;
        let live = self.result.status != Status::Destroyed;
        (live && basis.is_some_and(|b| b != bound)).then_some(bound)
    }
}

/// The incarnation of `name` created at `seq`, as one Store key part and
/// one registry repository component: `<name>-<seq>`.
///
/// It is unambiguous since the seq, after the last `-`, has digits only (a
/// name ending in `-` gives `a--3`, still a valid repository component).
#[must_use]
pub fn incarnation(name: &str, seq: u64) -> String {
    format!("{name}-{seq}")
}

/// Who holds a staging's lease, and which start of which seq it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lease {
    /// The execution's id (the `Executor`'s): recorded by its launcher once
    /// it is launched, or by the execution when it takes the lease first.
    /// `None` while the launch is in flight.
    pub holder: Option<String>,
    /// The process (`serve`, `sandcastle reconcile`) that claimed the lease
    /// and launches its execution: a claim without a holder is in flight
    /// while it lives.
    pub launcher: String,
    /// Who launched it, as its `execution_started` event names it:
    /// `serve`'s or `sandcastle reconcile`'s pass, the request that admitted
    /// its seq (`mcp request <id>`), or a live execution moving on to it.
    pub by: String,
    /// The key the execution is launched with: the `Executor` finds it by
    /// this key when its launcher died before recording its id.
    pub key: String,
    /// The seq whose starts it counts.
    pub seq: u64,
    /// Its number among the starts of `seq`, from 1.
    pub start: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    Up,
    Down,
}

/// An apply attempt: the bundle it applies, the seq it converges and the
/// execution that runs it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    pub bundle: String,
    pub seq: u64,
    pub execution: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StackPin {
    pub repo: String,
    pub path: String,
    /// The stack repository's default branch, resolved at admission.
    pub sha: String,
}

pub const JOURNALS: &str = "journal/";

#[must_use]
pub fn journal_key(name: &str) -> String {
    format!("{JOURNALS}{name}")
}

/// A time since the epoch as RFC3339 UTC, `2026-12-07T10:00:00Z`, with the
/// fraction of a second (`…:00.5Z`) only when there is one; never rounded.
#[must_use]
pub fn rfc3339(t: Duration) -> String {
    let secs = t.as_secs();
    let fraction = match t.subsec_nanos() {
        0 => String::new(),
        n => format!(".{n:09}").trim_end_matches('0').to_owned(),
    };
    // Days to the civil date (H. Hinnant's `civil_from_days`).
    let z = (secs / 86_400).cast_signed() + 719_468;
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let s = secs % 86_400;
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}{fraction}Z",
        s / 3600,
        s % 3600 / 60,
        s % 60
    )
}

/// PRD §6.1: lowercase `[a-z][a-z0-9-]*`, 2–29 characters.
#[must_use]
pub fn valid_name(name: &str) -> bool {
    let b = name.as_bytes();
    (2..=29).contains(&b.len())
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

#[cfg(test)]
mod tests {
    use super::{Duration, rfc3339, valid_name};

    #[test]
    fn times_are_rfc3339_utc() {
        let at = Duration::from_secs;
        assert_eq!(rfc3339(at(0)), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339(at(951_782_400)), "2000-02-29T00:00:00Z");
        assert_eq!(rfc3339(at(1_800_000_000)), "2027-01-15T08:00:00Z");
        assert_eq!(rfc3339(at(4_102_444_799)), "2099-12-31T23:59:59Z");
        assert_eq!(
            rfc3339(Duration::from_millis(1_800_000_120_500)),
            "2027-01-15T08:02:00.5Z"
        );
        assert_eq!(
            rfc3339(Duration::new(0, 1)),
            "1970-01-01T00:00:00.000000001Z"
        );
    }

    #[test]
    fn names_follow_prd_6_1() {
        for ok in ["ab", "api-76", "a-", &"a".repeat(29)] {
            assert!(valid_name(ok), "{ok}");
        }
        for bad in ["a", "1a", "-a", "Api", "a_b", "", &"a".repeat(30)] {
            assert!(!valid_name(bad), "{bad}");
        }
    }
}
