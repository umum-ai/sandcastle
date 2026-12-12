//! The journal of a staging (`journal/<name>`): its seqs, its lease, its lock
//! on the `IaC` state and its pending operation.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{HeldLock, ResultBlock, Status};

/// The record at `journal/<name>`. Keeping the command, result and lease
/// together lets the final write release the lease and publish the result
/// atomically, conditional on this seq still being current.
///
/// It holds what is shown, the command of the current (latest admitted) seq,
/// the stack it is applied from, its expiry, the execution that runs and the
/// seqs that were superseded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Journal {
    pub result: ResultBlock,
    /// Selected before the first image claim. A restarted sequence keeps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_builder: Option<String>,
    /// The command of the current seq.
    pub op: Op,
    /// The stack repository at the current create's admission.
    pub stack: StackPin,
    /// When the current create expires, since the epoch, at the clock's full
    /// precision: no automatic `down` may start before it.
    pub expires: Duration,
    /// The expiry check, or the check of a closed basis, queued the current
    /// create's automatic `down`; they queue one per create, together.
    pub expired: bool,
    /// Bundle digests in this incarnation whose applies may have
    /// written the `IaC` state, oldest first: each apply's bundle is added
    /// before it runs, and one that succeeds leaves only itself, since the
    /// state then holds only what it manages. A destroy runs from the newest
    /// and falls back to older ones while the state is not empty (an update
    /// whose new stack fails `init` touched nothing); one that empties the
    /// state leaves none.
    pub bundles: Vec<String>,
    /// The bundle of the last apply that succeeded.
    pub good: Option<String>,
    /// The lease of the staging's one execution: claimed when an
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
    /// (stack, `repos`, services) from it; `env`, `env_secrets`, `read_state` and `iac`
    /// come from the config current when the execution starts and stay
    /// fixed across handoffs to newer seqs.
    pub config: crate::control::Current,
    /// When the newest command admitted for the name was issued, kept
    /// across its incarnations: a command issued before it is stale
    /// ([`crate::watermark`]).
    pub watermark: crate::watermark::Watermark,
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
///
/// Also its repository, its entry directory and every directory of its
/// closure, its own and its remote modules', which its approval records
/// ([`crate::trust::Dir`]) and its pending approval is shown from
/// ([`crate::trust::shown`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Untrusted {
    pub digest: String,
    pub role: String,
    pub repo: String,
    pub path: String,
    pub directories: Vec<crate::trust::Dir>,
    pub remote_modules: Vec<crate::trust::Dir>,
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
    /// When the first start of `seq` was claimed (or entered by an
    /// execution moving on to it), to the clock's full precision: a
    /// resource the instance created since is a dead start's of this seq,
    /// and one created earlier in the same second is not.
    pub first: Duration,
    /// When its holder last renewed it, in seconds on the clock: only an
    /// execution whose end the `Executor` cannot prove renews it (`gcp`,
    /// where Cloud Run may report an execution ended and still run its
    /// container), and such a holder counts dead only once its renewals
    /// stopped for [`crate::ops::LEASE_LIVENESS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renewed: Option<u64>,
    /// The fault of the Store its execution ended on, when that could be
    /// written: the failure after the seq's last start names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fault: Option<String>,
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
