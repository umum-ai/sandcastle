//! The core operations (PRD §6.1) the surfaces call, and the converge run
//! (PRD §7.3) of one staging, in the part this milestone needs.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    path::{Path, PathBuf},
    pin::pin,
    sync::{Arc, Mutex},
    time::Duration,
};

use serde::{Deserialize, Serialize};

use crate::{
    binaries::{Binaries, Got, Resolved},
    builds::{self, Entry},
    bundles::{self, Bundle},
    clock::Clock,
    closure,
    config::{Config, Output, Settings},
    control::Current,
    events::{self, Event, What},
    faults::{Faults, during, fault},
    logs,
    process::ToolFailed,
    providers::{
        ApplyRequest, Attempt, BuildRequest, Builder, Documents, Executor, GitHub, IacRunner,
        Images, IssueComments, Jobs, NoDocuments, Probe, Prober, Registry, Remnants, StackInputs,
        StackOutput, StateBackend, StateLock, Took,
    },
    reclaim,
    staging::{
        Approval, Attention, BuildRef, Cause, Component, HeldLock, ImageBuild, Journal, Lease,
        Lock, Op, Outside, Pending, RESULT_VERSION, ResultBlock, StagingError, Status, Untrusted,
        rfc3339,
    },
    store::{Store, StoreError},
    sweep::{self, Held, Take},
    trust::{self},
};
use journal::{claim_taken, log_wait, millis, put, secs, update};

pub use errors::OpError;
pub(crate) use journal::{read, release};

mod admit;
mod commands;
mod configs;
mod errors;
mod journal;
mod reads;
mod reconcile;
mod refs;
mod slots;

/// How often `wait` re-reads the record and a failing probe is tried again.
pub const POLL: Duration = Duration::from_secs(1);

/// The longest one probe attempt may take, on the injected clock.
pub const PROBE_ATTEMPT: Duration = Duration::from_secs(10);

/// The starts one seq gets: when the last of them is dead, the seq ends
/// `failed` (PRD §7.5, §10 "Repeated crashes").
pub const MAX_STARTS: u32 = 3;

/// The names that hold the slots of `limits.stagings`, each with the seq it
/// took its slot for and the receipts of the admissions that took it: every
/// create of a new or destroyed name adds itself here with compare-and-swap
/// before its journal is written, so two creates racing for the last slot
/// meet on this one record. A name counts until its journal is destroyed at
/// that seq or later; while its journal is absent or still destroyed at an
/// earlier seq, only as long as one of its receipts can be resumed (see
/// [`Ops::held`]).
const LIVE: &str = "live";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Slot {
    seq: u64,
    /// Every receipt whose admission may still write the journal: two
    /// requests for one name share its slot, and neither frees it while
    /// the other is in flight.
    receipts: BTreeSet<String>,
}

/// The seq the journal records for receipt `id`, if it admitted one.
fn admitted(journal: &Journal, id: &str) -> Option<u64> {
    journal
        .receipts
        .iter()
        .find(|(_, r)| *r == id)
        .map(|(seq, _)| *seq)
}

/// Whether the execution `me` holds the staging's lease.
fn holds(journal: &Journal, me: &str) -> bool {
    journal.lease.as_ref().and_then(|l| l.holder.as_deref()) == Some(me)
}

/// How an attempt to end a seq went.
enum Finish {
    /// The seq ended; the lease is released: the record and the lease it
    /// had.
    Done(Journal, Lease),
    /// A newer seq was admitted first: the record.
    Newer(Journal),
    /// The execution no longer holds the lease: nothing was written.
    Lost,
}

/// Ends `seq` with `outcome` and releases the lease in the same write, only
/// while `seq` is the latest and the execution `me` holds the lease; `mark`
/// adds what the seq waits on. Its events are the caller's to append.
fn finish(
    store: &dyn Store,
    name: &str,
    seq: u64,
    me: &str,
    outcome: &Result<Status, StagingError>,
    mark: impl Fn(&mut Journal),
) -> Result<Finish, StoreError> {
    loop {
        let Some((generation, mut journal)) = read(store, name)? else {
            return Ok(Finish::Lost);
        };
        if !holds(&journal, me) {
            return Ok(Finish::Lost);
        }
        if journal.result.seq != seq {
            return Ok(Finish::Newer(journal));
        }
        let lease = journal.lease.take().expect("held");
        end(&mut journal, outcome);
        mark(&mut journal);
        if put(store, name, &journal, generation)? {
            return Ok(Finish::Done(journal, lease));
        }
    }
}

/// Sets the terminal status of the record's seq.
fn end(journal: &mut Journal, outcome: &Result<Status, StagingError>) {
    match outcome {
        Ok(status) => {
            journal.result.status = *status;
            match status {
                Status::Destroyed => journal.result.urls.clear(),
                Status::Ready => journal.ready = journal.result.seq,
                _ => {}
            }
        }
        Err(error) => {
            journal.result.status = Status::Failed;
            journal.result.error = Some(error.clone());
        }
    }
}

/// The events that end a seq: its failure, if any, and its terminal status.
fn closing(outcome: &Result<Status, StagingError>, at: &str) -> Vec<Event> {
    let mut events = Vec::new();
    let status = match outcome {
        Ok(status) => *status,
        Err(error) => {
            events.push(Event {
                at: at.into(),
                what: What::Failed(error.clone()),
            });
            Status::Failed
        }
    };
    events.push(Event {
        at: at.into(),
        what: What::Finished { status },
    });
    events
}

/// The converging seq of `journal` that no launch has claimed (its admission
/// crashed before the launch), or the seq waiting for approval or needing
/// attention (its execution ended): a newer command ends its log as
/// superseded, as no execution ever will.
fn unclaimed(journal: &Journal) -> Option<u64> {
    let waits = journal.result.status.waits();
    (waits && journal.lease.is_none()).then_some(journal.result.seq)
}

/// What a seq waits on when its content is untrusted: the block's
/// `approval` and the digests of its components with their roles.
struct Waiting {
    approval: Approval,
    untrusted: Vec<Untrusted>,
}

/// Turns the seq `seq` waiting for approval on `id` back to converging, once
/// its components are all trusted, with `lease` (none: for a launch to
/// claim, or the lease of the execution that goes on itself). The journal's
/// compare-and-swap lets one of two restarts win: `None` when the seq waits
/// no longer (or not yet), or its components are not all trusted.
fn go_on(
    store: &dyn Store,
    clock: &dyn Clock,
    name: &str,
    seq: u64,
    id: &str,
    lease: Option<&Lease>,
) -> Result<Option<Journal>, StoreError> {
    loop {
        let Some((generation, mut journal)) = read(store, name)? else {
            return Ok(None);
        };
        if journal.result.seq != seq || !journal.waits_on(id) || journal.lease.is_some() {
            return Ok(None);
        }
        for u in &journal.untrusted {
            if !trust::trusted(store, &u.digest)? {
                return Ok(None);
            }
        }
        journal.result.status = Status::Converging;
        journal.result.approval = None;
        journal.untrusted.clear();
        journal.lease = lease.cloned();
        if put(store, name, &journal, generation)? {
            let what = What::Trusted { id: id.into() };
            events::append(
                store,
                name,
                seq,
                &[Event {
                    at: rfc3339(clock.now()),
                    what,
                }],
            )?;
            return Ok(Some(journal));
        }
    }
}

/// Turns the seq of `name` waiting for approval back to converging, for a
/// launch to claim, when its components are all trusted now (see [`go_on`]):
/// its seq, or `None`. Approve calls it for every staging after recording
/// trust, and so does every reconciler pass, so an approval that died midway
/// leaves no staging waiting on trusted content.
fn go_on_trusted(
    store: &dyn Store,
    clock: &dyn Clock,
    name: &str,
) -> Result<Option<u64>, StoreError> {
    let Some((_, journal)) = read(store, name)? else {
        return Ok(None);
    };
    let Some(waits) = journal
        .result
        .approval
        .filter(|_| journal.result.status == Status::AwaitingApproval)
    else {
        return Ok(None);
    };
    let seq = journal.result.seq;
    Ok(go_on(store, clock, name, seq, &waits.id, None)?.map(|_| seq))
}

/// Ends the log of each seq from `from` up to, not including, `to` with its
/// supersession by the seq after it.
fn supersede(
    store: &dyn Store,
    clock: &dyn Clock,
    name: &str,
    from: u64,
    to: u64,
) -> Result<(), StoreError> {
    let at = rfc3339(clock.now());
    for seq in from..to {
        let what = What::Superseded { by: seq + 1 };
        let at = at.clone();
        events::append(store, name, seq, &[Event { at, what }])?;
    }
    Ok(())
}

/// The request ids being admitted now in this `serve`, so that each receipt
/// has one admitter at a time (the request, a retry of its id, the pass at
/// start, the tick) and one verdict. A mark lives as long as its admitter's
/// future, also one dropped mid-way (the client gone): the tick then admits
/// the receipt.
#[derive(Default)]
pub(crate) struct Admitting {
    ids: Mutex<BTreeSet<String>>,
    released: tokio::sync::Notify,
}

pub(crate) struct Mark<'a>(&'a Admitting, String);

impl Drop for Mark<'_> {
    fn drop(&mut self) {
        self.0.ids.lock().unwrap().remove(&self.1);
        self.0.released.notify_waiters();
    }
}

impl Admitting {
    pub(crate) fn try_mark(&self, id: &str) -> Option<Mark<'_>> {
        let mut ids = self.ids.lock().unwrap();
        ids.insert(id.to_owned()).then(|| Mark(self, id.to_owned()))
    }

    /// Waits while another admitter holds the mark of `id`.
    pub(crate) async fn mark(&self, id: &str) -> Mark<'_> {
        loop {
            let mut released = pin!(self.released.notified());
            released.as_mut().enable();
            if let Some(mark) = self.try_mark(id) {
                return mark;
            }
            released.await;
        }
    }
}

/// The launches in flight in this process, by launch key: a lease this
/// process claimed and has no holder yet is in flight while its launch's
/// future lives (a dropped one, the client gone, launched nothing more).
#[derive(Default)]
struct Launching(Mutex<BTreeSet<String>>);

struct Launch<'a>(&'a Launching, String);

impl Drop for Launch<'_> {
    fn drop(&mut self) {
        self.0.0.lock().unwrap().remove(&self.1);
    }
}

impl Launching {
    fn begin(&self, key: &str) -> Launch<'_> {
        self.0.lock().unwrap().insert(key.to_owned());
        Launch(self, key.to_owned())
    }

    fn contains(&self, key: &str) -> bool {
        self.0.lock().unwrap().contains(key)
    }
}

/// Why an attempt made nothing: its build or push failed, or its push's fate
/// is unknown (the claim stays, for whoever takes it over to find by tag).
enum Made {
    Failed(anyhow::Error),
    Unknown(anyhow::Error),
}

/// What became of the execution of a staging's lease.
enum Found {
    /// It lives, or its launch is in flight.
    Live,
    /// Launched, its launcher died before recording it: it lives, with this id.
    Unrecorded(String),
    /// The execution with this id died (also one that died before anyone
    /// recorded it): its start is used.
    Dead(String),
    /// Its launch began and no execution of it is known (none was spawned,
    /// or one died before anyone recorded its id): its start is used.
    Lost,
    /// Never launched (its launcher died first): its start is not used.
    Unlaunched,
}

/// How the lease of an ended execution ended: whether its start is used.
enum Ended {
    /// Its execution, with this id, died.
    Dead(String),
    /// Its launch began and nothing recorded an execution of it.
    Lost,
    /// Its launch never began: the same start is launched again.
    Unlaunched,
}

/// Who sent a command, and how.
pub struct Sender<'a> {
    /// The account it was authenticated as.
    pub actor: &'a str,
    /// `mcp`, `api` (REST), `cli` (REST marked by the CLI) or `comment`.
    pub surface: &'a str,
    /// The client's request id; without one the server makes one.
    pub request_id: Option<&'a str>,
    /// The issue (`owner/repo#N`) of a command by comment; none on the
    /// other surfaces.
    pub basis: Option<&'a str>,
}

/// What `serve` does: admit commands and read the records.
pub struct Ops {
    /// The instance settings, read at the start.
    pub settings: Arc<Settings>,
    pub store: Arc<dyn Store>,
    pub github: Arc<dyn GitHub>,
    pub executor: Arc<dyn Executor>,
    /// This instance's images, for the sweeper.
    pub images: Arc<dyn Images>,
    /// Tells the sweeper whether a claim's attempt still runs, and its tag.
    pub builder: Arc<dyn Builder>,
    /// The instance's registry, whose asset bundles the sweeper deletes.
    pub registry: Arc<dyn Registry>,
    /// Fetches the metadata documents of clients identified by URL.
    pub documents: Arc<dyn Documents>,
    /// The records of the stagings' state locks, which `unlock` reads.
    pub state: Arc<dyn StateBackend>,
    pub clock: Arc<dyn Clock>,
    pub faults: Faults,
    /// This process's id, by which the `Executor` tells whether it lives: the
    /// admitter of the receipts and the launcher of the leases it writes.
    pub me: String,
    /// Where a reclamation's lines go as their events happen: `serve`'s log
    /// (stderr, the default), `sandcastle reconcile`'s output.
    pub say: Say,
    /// The GitHub logins whose `approve` is accepted ([`APPROVERS`] of
    /// `serve`'s environment, never the config).
    pub approvers: Vec<String>,
    /// The approved config last read, by the generation of its record.
    config: Mutex<Option<(u64, Current, Arc<Config>)>>,
    /// Told of each config approval: it wakes a waiting background loop.
    approved: tokio::sync::Notify,
    admitting: Admitting,
    launching: Launching,
    /// GitHub's issue comments as the bot: `serve`'s alone, which reads
    /// permissions and writes replies with them ([`crate::replies`]).
    pub comments: Option<Arc<dyn IssueComments>>,
    /// The replies being posted now in this process, by request id.
    pub(crate) replying: Admitting,
}

/// The variable of `serve`'s environment that names the approvers: GitHub
/// logins, separated by commas or whitespace.
pub const APPROVERS: &str = "SANDCASTLE_APPROVERS";

/// The logins a value of [`APPROVERS`] names.
pub fn approvers(value: &str) -> Vec<String> {
    value
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect()
}

/// A writer of lines, called as each event happens.
pub type Say = Arc<dyn Fn(&str) + Send + Sync>;

/// What [`Ops::new`] builds on: one provider each, as `Converge`'s fields.
pub struct Providers {
    pub settings: Arc<Settings>,
    pub store: Arc<dyn Store>,
    pub github: Arc<dyn GitHub>,
    pub executor: Arc<dyn Executor>,
    pub images: Arc<dyn Images>,
    pub builder: Arc<dyn Builder>,
    pub registry: Arc<dyn Registry>,
    pub state: Arc<dyn StateBackend>,
    pub clock: Arc<dyn Clock>,
}

impl Ops {
    /// The operations over `providers`, as the process `me`.
    #[must_use]
    pub fn new(providers: Providers, me: String) -> Self {
        let Providers {
            settings,
            store,
            github,
            executor,
            images,
            builder,
            registry,
            state,
            clock,
        } = providers;
        Self {
            settings,
            store,
            github,
            executor,
            images,
            builder,
            registry,
            state,
            documents: Arc::new(NoDocuments),
            clock,
            faults: Faults::default(),
            me,
            say: Arc::new(|line| eprintln!("{line}")),
            approvers: Vec::new(),
            config: Mutex::default(),
            approved: tokio::sync::Notify::new(),
            admitting: Admitting::default(),
            launching: Launching::default(),
            comments: None,
            replying: Admitting::default(),
        }
    }

    /// The same, stopping at the fault-injection points `faults` arms.
    #[must_use]
    pub fn with_faults(self, faults: Faults) -> Self {
        Self { faults, ..self }
    }

    /// The same, fetching client metadata documents with `documents`.
    #[must_use]
    pub fn with_documents(self, documents: Arc<dyn Documents>) -> Self {
        Self { documents, ..self }
    }

    /// The same, accepting `approve` from `approvers` (GitHub logins).
    #[must_use]
    pub fn with_approvers(self, approvers: Vec<String>) -> Self {
        Self { approvers, ..self }
    }

    /// The same, a reclamation's lines written by `say`.
    #[must_use]
    pub fn saying(self, say: Say) -> Self {
        Self { say, ..self }
    }
}

/// What `wait` answers for the seq `seq` of `name` that a newer command
/// superseded: its identifiers, `superseded` and the seq after it, every
/// other field empty or null.
#[must_use]
pub fn superseded(name: &str, seq: u64) -> ResultBlock {
    ResultBlock {
        version: RESULT_VERSION.into(),
        name: name.into(),
        seq,
        status: Status::Superseded,
        superseded_by: Some(seq + 1),
        basis: None,
        composition: BTreeMap::new(),
        urls: BTreeMap::new(),
        phases: BTreeMap::new(),
        builds: BTreeMap::new(),
        error: None,
        approval: None,
        attention: None,
        expires_at: String::new(),
    }
}

/// A probe that did not hold by its deadline: its excerpt and every attempt.
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
struct ProbeFailed {
    message: String,
    excerpt: String,
    attempts: String,
}

/// A failure whose tool output is already kept under `link`.
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
struct Kept {
    message: String,
    output: String,
    link: String,
}

/// What one `converge` execution does for a staging: build, apply, migrate,
/// probe, record the terminal status. It never resolves a ref: it works from
/// the SHAs recorded at admission.
pub struct Converge {
    /// The instance settings (GitHub's web, for the components' links).
    pub settings: Arc<Settings>,
    pub store: Arc<dyn Store>,
    pub github: Arc<dyn GitHub>,
    pub builder: Arc<dyn Builder>,
    /// Where asset bundles are pushed and pulled from.
    pub registry: Arc<dyn Registry>,
    pub iac: Arc<dyn IacRunner>,
    /// The `IaC` binaries: shipped, kept and downloaded.
    pub binaries: Arc<Binaries>,
    pub jobs: Arc<dyn Jobs>,
    pub remnants: Arc<dyn Remnants>,
    pub prober: Arc<dyn Prober>,
    pub clock: Arc<dyn Clock>,
    /// Scratch space for the fetched sources: `<work>/<name>/<seq>/`.
    pub work: PathBuf,
    /// This execution's id, as the Executor that launched it returned it.
    pub execution: String,
    /// Tells whether another execution lives.
    pub executor: Arc<dyn Executor>,
    pub state: Arc<dyn StateBackend>,
    pub faults: Faults,
}

/// The failure of a step run within another (`iac` within `destroy`): it
/// stands as the failure of the run.
#[derive(Debug, thiserror::Error)]
#[error("{}", .0.message)]
struct AtStep(StagingError);

/// Why a run of a seq stopped before its end.
enum Stop {
    Failed(StagingError),
    /// A newer seq was admitted: the record read between steps.
    Newer(Box<Journal>),
    /// The execution no longer holds the staging's lease.
    Lost,
    Store(StoreError),
    /// The stack content is untrusted: the seq waits for approval.
    Waiting(Waiting),
    /// The seq needs attention: nothing was applied.
    Attention(Why),
}

/// Why a seq needs attention.
enum Why {
    /// The state is locked by another writer.
    Lock(Lock),
    /// Containers labelled with the staging are outside its state.
    Outside(Vec<Outside>),
}

impl Why {
    /// The attention of the result block.
    fn attention(self) -> Attention {
        match self {
            Self::Lock(lock) => Attention {
                cause: Cause::Lock,
                lock: Some(HeldLock {
                    id: lock.id,
                    holder: lock.holder,
                }),
                resources: Vec::new(),
                message: None,
            },
            Self::Outside(resources) => Attention::outside(resources),
        }
    }
}

impl From<StagingError> for Stop {
    fn from(e: StagingError) -> Self {
        Self::Failed(e)
    }
}

impl Converge {
    /// The approved config now (`None` while nothing is).
    fn runtime(&self) -> anyhow::Result<Option<Config>> {
        let current = crate::control::current(&*self.store)?;
        Ok(current.map(|(_, c)| c.config()).transpose()?)
    }

    /// The execution launched for `launched`: it takes the staging's lease
    /// (again without a write when it holds it already; it exits without
    /// work when another execution holds it) and converges the latest seq.
    /// It and its launcher both log its start, once ([`events::started`]):
    /// a dead execution's start is logged by the pass that finds it at the
    /// latest.
    /// Between steps it reads the journal again (a step in flight is never
    /// interrupted); on a newer seq it ends the older one as superseded,
    /// counts itself the first start of the newer one and converges it from
    /// the top. The terminal status is written only while its seq is the
    /// latest, in the write that releases the lease.
    ///
    /// Each seq's sources (the stack, `repos`, the services) are those of
    /// the config it was admitted under, which its pins were resolved
    /// against (recorded in the journal); its runtime settings (`env`,
    /// `iac`) are those of the config current when this execution starts,
    /// read once before any step and kept across its handoffs to newer
    /// seqs: it finishes on them. An apply replayed or a destroy runs from
    /// its recorded bundle.
    ///
    /// # Errors
    ///
    /// When another execution holds the lease, the runtime settings or the
    /// journal cannot be read, or the Store fails.
    pub async fn run(&self, name: &str, launched: u64) -> anyhow::Result<ResultBlock> {
        let store = &*self.store;
        let me = self.execution.as_str();
        let mut journal = self.hold(name, launched)?;
        // Read once, before any step, and kept across handoffs to newer seqs:
        // a config approved later applies to the next execution.
        let runtime = self.runtime()?;
        fault!(self.faults, "after-lease");
        let lost = || anyhow::anyhow!("staging {name}: another execution holds the lease");
        // The first seq whose log this execution has yet to end.
        let mut from = journal.lease.as_ref().map_or(launched, |l| l.seq);
        loop {
            let seq = journal.result.seq;
            supersede(store, &*self.clock, name, from, seq)?;
            from = seq;
            let mut config = journal.config.config()?;
            if let Some(now) = &runtime {
                (config.env, config.iac) = (now.env.clone(), now.iac.clone());
            }
            let config = Arc::new(config);
            if !self.enter(name, seq)? {
                return Err(lost());
            }
            let run = Run {
                c: self,
                config,
                // A run's own directory: no build context is shared between
                // executions or attempts, so no builder's cache of an earlier
                // context at the same path (BuildKit keeps one per path) can
                // stand for this one.
                work: self
                    .work
                    .join(name)
                    .join(seq.to_string())
                    .join(builds::attempt_id()?),
                journal,
                links: Mutex::default(),
                firsts: Mutex::default(),
            };
            let outcome = match run.journal.op {
                Op::Up => run.up().await.map(|()| Status::Ready),
                Op::Down => run.down().await.map(|()| Status::Destroyed),
            };
            let (mut waiting, mut why) = (None, None);
            let outcome = match outcome {
                Ok(status) => Ok(status),
                Err(Stop::Waiting(w)) => {
                    waiting = Some(w);
                    Ok(Status::AwaitingApproval)
                }
                Err(Stop::Attention(w)) => {
                    why = Some(w);
                    Ok(Status::NeedsAttention)
                }
                Err(Stop::Failed(error)) => Err(error),
                Err(Stop::Newer(newer)) => {
                    journal = *newer;
                    continue;
                }
                Err(Stop::Lost) => return Err(lost()),
                Err(Stop::Store(e)) => return Err(e.into()),
            };
            fault!(self.faults, "before-terminal-write");
            let at = rfc3339(self.clock.now());
            let foreign = match &why {
                Some(Why::Lock(lock)) => Some(lock.clone()),
                _ => None,
            };
            let attention = why.map(Why::attention);
            // Before the write: what it waits on precedes a restart.
            log_wait(store, name, seq, waiting.as_ref(), attention.as_ref(), &at)?;
            let mark = |j: &mut Journal| {
                if let Some(w) = &waiting {
                    j.result.approval = Some(w.approval.clone());
                    j.untrusted.clone_from(&w.untrusted);
                }
                if attention.is_some() {
                    j.result.attention.clone_from(&attention);
                    j.foreign.clone_from(&foreign);
                }
            };
            match finish(store, name, seq, me, &outcome, mark)? {
                Finish::Done(done, lease) => {
                    events::append(store, name, seq, &closing(&outcome, &at))?;
                    // An approval may have recorded trust after this run read
                    // it and before it wrote its wait, and found no staging
                    // waiting: with trust now there, the seq goes on here.
                    if let Some(w) = &waiting {
                        let id = &w.approval.id;
                        let clock = &*self.clock;
                        if let Some(resumed) = go_on(store, clock, name, seq, id, Some(&lease))? {
                            journal = resumed;
                            continue;
                        }
                    }
                    return Ok(done.result);
                }
                Finish::Newer(newer) => {
                    // A failure stays in the log before the supersession.
                    let events = closing(&outcome, &at);
                    if outcome.is_err() {
                        events::append(store, name, seq, &events[..1])?;
                    }
                    journal = newer;
                }
                Finish::Lost => return Err(lost()),
            }
        }
    }

    /// The journal of `name` with this execution holding the lease of its
    /// start `launched`, recorded and its start logged.
    fn hold(&self, name: &str, launched: u64) -> anyhow::Result<Journal> {
        let store = &*self.store;
        let me = self.execution.as_str();
        Ok(loop {
            let Some((generation, mut journal)) = read(store, name)? else {
                anyhow::bail!("no staging {name}");
            };
            let Some(lease) = journal.lease.as_mut() else {
                anyhow::bail!("staging {name}: no execution of seq {launched} was launched");
            };
            let (seq, start, by) = (lease.seq, lease.start, lease.by.clone());
            match &lease.holder {
                Some(holder) if holder == me => {}
                Some(holder) => {
                    anyhow::bail!("staging {name}: the execution {holder} holds the lease")
                }
                None => {
                    lease.holder = Some(me.into());
                    if !put(store, name, &journal, generation)? {
                        continue;
                    }
                }
            }
            // Its launcher recorded it and may have died before logging it.
            events::started(store, name, seq, start, &by, &rfc3339(self.clock.now()))?;
            break journal;
        })
    }

    /// Counts this execution, which holds the lease, as the first start of
    /// `seq` when it moves on to it: a seq's starts begin with the execution
    /// that first converges it. `false` when it holds the lease no more.
    fn enter(&self, name: &str, seq: u64) -> Result<bool, StoreError> {
        let store = &*self.store;
        loop {
            let Some((generation, mut journal)) = read(store, name)? else {
                return Ok(false);
            };
            if !holds(&journal, &self.execution) {
                return Ok(false);
            }
            let lease = journal.lease.as_mut().expect("held");
            if lease.seq == seq {
                return Ok(true);
            }
            let by = format!(
                "the execution {} of seq {}, moving on",
                self.execution, lease.seq
            );
            (lease.seq, lease.start, lease.by) = (seq, 1, by.clone());
            if put(store, name, &journal, generation)? {
                events::started(store, name, seq, 1, &by, &rfc3339(self.clock.now()))?;
                return Ok(true);
            }
        }
    }
}

/// What the trust check read, all trusted: the stack's closure files, and
/// each module service's entry directory and closure files, at their paths
/// in their repositories.
struct Closures {
    /// The stack's entry directory as the reader resolved it (`.` is `""`).
    entry: String,
    stack: Vec<bundles::File>,
    modules: BTreeMap<String, (String, Vec<bundles::File>)>,
    /// The remote modules every component reaches, and their calls.
    remotes: bundles::Remotes,
}

impl Closures {
    /// Adds the remote modules and calls of the closure of `owner` (`None`
    /// the stack, else a service), and every directory it reached.
    fn reach(&mut self, owner: Option<&str>, closure: &closure::Closure) {
        for r in &closure.remotes {
            let pin = closure::Pin {
                repo: r.repo.clone(),
                sha: r.sha.clone(),
            };
            let files = self.remotes.files.entry(pin.clone()).or_default();
            files.extend(r.files.iter().map(|f| (f.path.clone(), f.clone())));
            let dirs = r.directories.iter().map(|dir| closure::Place {
                pin: Some(pin.clone()),
                dir: dir.clone(),
            });
            let owner = owner.map(str::to_owned);
            self.remotes
                .reached
                .extend(dirs.map(|place| (owner.clone(), place)));
        }
        let calls = closure.calls.iter().cloned();
        let owner = owner.map(str::to_owned);
        self.remotes.calls.extend(calls.map(|c| (owner.clone(), c)));
        let own = closure.directories.iter().map(|dir| closure::Place {
            pin: None,
            dir: dir.clone(),
        });
        self.remotes
            .reached
            .extend(own.map(|place| (owner.clone(), place)));
    }
}

/// What a build gave the stack: each service's image, or its asset bundle,
/// by digest.
struct Built {
    images: BTreeMap<String, String>,
    assets: BTreeMap<String, String>,
}

/// One run of a seq: the journal it started from and what its steps share.
struct Run<'a> {
    c: &'a Converge,
    /// The seq's admitted sources with the runtime settings it started on.
    config: Arc<Config>,
    journal: Journal,
    work: PathBuf,
    /// The links of the current step's tool runs.
    links: Mutex<Vec<String>>,
    /// When each step first started: a `migrate` step runs once per job.
    firsts: Mutex<BTreeMap<String, Duration>>,
}

impl Run<'_> {
    fn name(&self) -> &str {
        &self.journal.result.name
    }

    const fn seq(&self) -> u64 {
        self.journal.result.seq
    }

    /// The staging's incarnation: what its builds made and its bundles are
    /// its alone.
    fn inc(&self) -> String {
        self.journal.incarnation()
    }

    /// Every registry call of the run goes through it: none while a
    /// reclamation holds the registry.
    fn guard(&self) -> reclaim::Guard<'_> {
        reclaim::Guard {
            store: &*self.c.store,
            clock: &*self.c.clock,
        }
    }

    /// Reads the journal between steps: a newer seq, or a lease that is no
    /// longer this execution's, stops the run.
    fn check(&self) -> Result<(), Stop> {
        match read(&*self.c.store, self.name()).map_err(Stop::Store)? {
            Some((_, j)) if !holds(&j, &self.c.execution) => Err(Stop::Lost),
            Some((_, j)) if j.result.seq != self.seq() => Err(Stop::Newer(Box::new(j))),
            Some(_) => Ok(()),
            None => Err(Stop::Lost),
        }
    }

    /// Changes the journal only while this run's seq is the latest.
    fn record(&self, change: impl Fn(&mut Journal)) -> Result<(), StoreError> {
        let seq = self.seq();
        update(&*self.c.store, self.name(), |j| {
            if j.result.seq == seq {
                change(j);
            }
        })
        .map(drop)
    }

    fn event(&self, what: What) -> Result<(), StoreError> {
        let at = rfc3339(self.c.clock.now());
        let (name, seq) = (self.name(), self.journal.result.seq);
        events::append(&*self.c.store, name, seq, &[Event { at, what }])
    }

    /// Keeps a tool run's full output; its link goes to the current step.
    fn keep(&self, output: &str) -> Result<String, StoreError> {
        let link = logs::keep(&*self.c.store, self.name(), self.journal.result.seq, output)?;
        self.links.lock().unwrap().push(link.clone());
        Ok(link)
    }

    /// The failure of a step: the failing tool's output kept, its end as the
    /// excerpt; where no tool wrote anything, the diagnostic stands for it.
    fn failure(&self, step: &str, e: &anyhow::Error) -> StagingError {
        if let Some(AtStep(failure)) = e.downcast_ref() {
            return failure.clone();
        }
        let message = format!("{e:#}");
        if let Some(Kept { output, link, .. }) = e.downcast_ref() {
            return StagingError {
                step: step.into(),
                message,
                excerpt: logs::excerpt(output),
                links: vec![link.clone()],
            };
        }
        let (output, excerpt) = match (e.downcast_ref::<ToolFailed>(), e.downcast_ref()) {
            (Some(t), _) if !t.output.trim().is_empty() => {
                (t.output.clone(), logs::excerpt(&t.output))
            }
            (
                _,
                Some(ProbeFailed {
                    excerpt, attempts, ..
                }),
            ) => (attempts.clone(), excerpt.clone()),
            _ => (message.clone(), logs::excerpt(&message)),
        };
        let links = match self.keep(&output) {
            Ok(link) => vec![link],
            Err(e) => {
                eprintln!("keeping the output of {step}: {e}");
                Vec::new()
            }
        };
        StagingError {
            step: step.into(),
            message,
            excerpt,
            links,
        }
    }

    /// Runs one step between its start and end events and records how long
    /// its phase took; its error is the step's failure.
    async fn step<T>(
        &self,
        step: &str,
        job: Option<&str>,
        run: impl Future<Output = anyhow::Result<T>>,
    ) -> Result<T, StagingError> {
        let started = self.c.clock.now();
        let job = job.map(str::to_owned);
        let first = *self
            .firsts
            .lock()
            .unwrap()
            .entry(step.into())
            .or_insert(started);
        // A step run within another (`iac` within `destroy`) links only its
        // own tool runs; the outer step's stay its own.
        let outer = std::mem::take(&mut *self.links.lock().unwrap());
        let begun = self.event(What::Started {
            step: step.into(),
            job: job.clone(),
        });
        let outcome = match begun {
            Ok(()) => run.await,
            Err(e) => Err(e.into()),
        };
        let now = self.c.clock.now();
        let outcome = outcome.map_err(|e| self.failure(step, &e));
        let links = std::mem::replace(&mut *self.links.lock().unwrap(), outer);
        let recorded = self
            .record(|j| {
                j.result.phases.insert(
                    step.into(),
                    secs(
                        now.checked_sub(first)
                            .expect("overflow when subtracting durations"),
                    ),
                );
            })
            .and_then(|()| {
                self.event(What::Ended {
                    step: step.into(),
                    job,
                    duration_ms: millis(
                        now.checked_sub(started)
                            .expect("overflow when subtracting durations"),
                    ),
                    links,
                })
            });
        match (outcome, recorded) {
            (Err(failure), _) => Err(failure),
            (Ok(_), Err(e)) => Err(self.failure(step, &e.into())),
            (Ok(value), Ok(())) => Ok(value),
        }
    }

    async fn up(&self) -> Result<(), Stop> {
        // A dead execution of this seq left the apply of its pending bundle
        // unfinished: that bundle is applied again, with the images it pins,
        // and its builds stay as that execution recorded them.
        let replay = self
            .journal
            .pending
            .as_ref()
            .is_some_and(|p| p.seq == self.seq() && p.execution != self.c.execution);
        let built = if replay {
            None
        } else {
            let files = self.trusted().await?;
            let built = self.step("build", None, self.build()).await?;
            self.check()?;
            Some((built, files))
        };
        // The binary, before anything of the apply: a create's as the config
        // names it, a replay's as its pending bundle recorded it.
        let resolved = if built.is_some() {
            self.step("iac", None, self.configured()).await?
        } else {
            let digest = &self
                .journal
                .pending
                .as_ref()
                .expect("a replay's pending")
                .bundle;
            let exact = async {
                let bundle = bundles::read(&*self.c.store, &self.inc(), digest)?;
                self.exact(digest, &bundle).await
            };
            self.step("iac", None, exact).await?
        };
        self.check()?;
        let lock = self.hold("apply").await?;
        let output = self.step("apply", None, self.apply(built, resolved)).await;
        self.unhold(&lock).await?;
        let output = output?.map_err(|outside| Stop::Attention(Why::Outside(outside)))?;
        self.check()?;
        for job in &output.migrate {
            self.step("migrate", Some(job), self.migrate(job)).await?;
            self.check()?;
        }
        let probes = self.probe_all(&output.probes);
        let probes = during!(self.c.faults, "mid-probe", probes);
        self.step("probe", None, probes).await?;
        Ok(())
    }

    /// The trust check (PRD §7.3 step 2) of a create or update: every
    /// component read and its digest looked up in the trust records. The
    /// stack fetched at its recorded SHA into this run's `stack` directory
    /// and its entry directory's local module closure read there; then each
    /// service with a `module`, in name order, fetched at the SHA the seq
    /// resolved for it into `svc/<name>` and its module's closure read. The
    /// closures' files when all are trusted (the bundle is made of them, and
    /// of nothing else of any repository); else `Stop::Waiting` with every
    /// untrusted component under one approval. A fetch that fails, or a
    /// closure that cannot be approved, fails the run at the step `trust`;
    /// a service's refusal names the service and its repository first.
    async fn trusted(&self) -> Result<Closures, Stop> {
        let config = &self.config;
        let stack = &self.journal.stack;
        let fail = |e: anyhow::Error| Stop::Failed(self.failure("trust", &e));
        // checked before anything is fetched
        if let Some(e) = trust::names(config).into_iter().next() {
            return Err(fail(e));
        }
        let root = self.work.join("stack");
        let fetch = closure::Fetch {
            github: &*self.c.github,
            dir: self.work.join("remote"),
        };
        let remotes = closure::Remotes {
            repos: &config.repos,
            checkout: Some(&fetch),
        };
        // the files the config's binary reads, which a first apply runs
        let reader = closure::Reader::of(config.iac.as_ref());
        let read = async {
            self.fetch(&stack.repo, &stack.sha, &root).await?;
            closure::stack(&root, &stack.path, &config.modules(), &remotes, reader).await
        };
        let closure = read.await.map_err(fail)?;
        let github = &self.c.settings.github;
        let mut components = vec![(
            trust::STACK,
            Component::at(
                github,
                &stack.repo,
                &stack.sha,
                &stack.path,
                &closure.directories,
            )
            .with_remotes(github, &closure.remotes),
            trust::digest(trust::STACK, &closure),
        )];
        let mut closures = Closures {
            entry: closure.entry.clone(),
            stack: closure.files.clone(),
            modules: BTreeMap::new(),
            remotes: bundles::Remotes::default(),
        };
        closures.reach(None, &closure);
        let composition = &self.journal.result.composition;
        for (name, service) in &config.services {
            let Some(module) = &service.module else {
                continue;
            };
            let repo = &service.repo;
            let sha = &composition
                .get(name)
                .ok_or_else(|| fail(anyhow::anyhow!("the seq pins no commit of {name}")))?
                .sha;
            let root = self.work.join("svc").join(name);
            let read = async {
                self.fetch(repo, sha, &root).await?;
                closure::service(&root, module, &remotes, reader).await
            };
            let closure = read
                .await
                .map_err(|e| fail(trust::in_service(name, repo, e)))?;
            let entry = closure.entry.clone();
            let digest = trust::digest(trust::SERVICE, &closure);
            let component = Component::at(github, repo, sha, &entry, &closure.directories)
                .with_remotes(github, &closure.remotes);
            components.push((trust::SERVICE, component, digest));
            closures.reach(Some(name), &closure);
            closures
                .modules
                .insert(name.clone(), (entry, closure.files));
        }
        let mut untrusted = Vec::new();
        let mut shown = Vec::new();
        for (role, component, digest) in components {
            if !trust::trusted(&*self.c.store, &digest).map_err(Stop::Store)? {
                let role = role.into();
                untrusted.push(Untrusted { digest, role });
                shown.push(component);
            }
        }
        if untrusted.is_empty() {
            return Ok(closures);
        }
        let digests: Vec<_> = untrusted.iter().map(|u| u.digest.clone()).collect();
        let approval = Approval {
            id: trust::manifest_id(&digests),
            components: shown,
        };
        Err(Stop::Waiting(Waiting {
            approval,
            untrusted,
        }))
    }

    async fn fetch(&self, repo: &str, sha: &str, dest: &Path) -> anyhow::Result<()> {
        if dest.exists() {
            std::fs::remove_dir_all(dest)?;
        }
        std::fs::create_dir_all(dest)?;
        self.c.github.fetch(repo, sha, dest).await
    }

    /// The build: each service's context fetched at its pinned SHA into
    /// this run's own directory, its key computed, its image or asset bundle
    /// taken from the build index or built (PRD §9.3). Each is recorded in
    /// the result block and the events as it is known.
    async fn build(&self) -> anyhow::Result<Built> {
        let journal = &self.journal;
        let version = self.c.builder.version().await?;
        let (mut images, mut assets) = (BTreeMap::new(), BTreeMap::new());
        let mut keys = BTreeSet::new();
        for (svc, pinned) in &journal.result.composition {
            let service = self
                .config
                .services
                .get(svc)
                .ok_or_else(|| anyhow::anyhow!("service {svc} is no longer in the config"))?;
            // The context's last path component is unique to this run and
            // attempt: BuildKit reuses its synced copy of an earlier context
            // with the same last component and skips the files whose size and
            // mtime match, so `src/hello` of two runs built the older one's file.
            let context = self
                .work
                .join("src")
                .join(format!("{svc}-{}", builds::attempt_id()?));
            self.fetch(&service.repo, &pinned.sha, &context).await?;
            let build = &service.build;
            let request = BuildRequest {
                context,
                dockerfile: build.dockerfile.clone(),
                target: build.target.clone(),
                args: build.args_for(self.name()),
                output: build.output,
                attempt: String::new(),
            };
            let key = builds::key(&request, &version)?;
            let mut image = self.image(svc, &key, request).await?;
            // a service sharing its key with an earlier one of this run reuses its image
            image.built &= keys.insert(key);
            if build.output == Output::Assets {
                image.reference = Some(self.c.registry.reference(&self.inc(), &image.digest));
            }
            self.record(|j| {
                j.result.builds.insert(svc.clone(), image.clone());
            })?;
            let (service, digest) = (svc.clone(), image.digest.clone());
            match build.output {
                Output::Image => {
                    self.event(What::Image { service, image })?;
                    images.insert(svc.clone(), digest);
                }
                Output::Assets => {
                    self.event(What::Asset { service, image })?;
                    assets.insert(svc.clone(), digest);
                }
            }
        }
        Ok(Built { images, assets })
    }

    fn me(&self) -> BuildRef {
        BuildRef {
            name: self.name().into(),
            seq: self.seq(),
        }
    }

    /// The build of the entry `entry_key` read at `generation`, when it is
    /// built and its artifact is held for this incarnation's reuse.
    async fn reuse(
        &self,
        entry_key: &str,
        generation: u64,
        entry: &Entry,
        output: Output,
    ) -> anyhow::Result<Option<ImageBuild>> {
        let Entry::Built { digest, link, from } = entry else {
            return Ok(None);
        };
        let bound = Take::Reuse(entry_key, generation);
        let reused = match output {
            Output::Image => {
                let record = sweep::image_key(&self.inc(), digest);
                sweep::hold(&*self.c.store, &record, digest, &self.me(), bound)? == Held::Taken
            }
            Output::Assets => self.hold_asset(digest, bound).await?,
        };
        Ok(reused.then(|| ImageBuild {
            digest: digest.clone(),
            reference: None,
            built: *from == self.me(),
            from: from.clone(),
            link: link.clone(),
        }))
    }

    /// The image or asset bundle of the build key `key`. A `builds/<key>` entry an
    /// execution wrote after a successful build is a hit. A miss (no entry,
    /// or a failed one) is claimed create-if-absent, conditional on the
    /// generation read, and built under a new attempt. A claim of another
    /// live execution is waited for, the Store read again every [`POLL`] on
    /// the clock, and nothing is built meanwhile. A claim whose execution
    /// is dead (or this one's, from an earlier run) is taken at the
    /// generation read (a loser reads the winner's claim and waits), and
    /// its attempt is asked of the builder: running, it is waited for;
    /// finished, its image is indexed as the claimant's build; absent, it
    /// is built again.
    async fn image(
        &self,
        svc: &str,
        key: &str,
        mut request: BuildRequest,
    ) -> anyhow::Result<ImageBuild> {
        let c = self.c;
        let store = &*c.store;
        let (inc, mut waiting) = (self.inc(), None);
        let entry_key = builds::builds_key(&inc, key);
        loop {
            let (generation, entry) = match builds::read(store, &entry_key)? {
                Some((generation, entry)) => (generation, Some(entry)),
                None => (0, None),
            };
            // Held before the journal names it; an entry a removal took (or
            // an asset the registry no longer holds) is taken as absent:
            // claimed over at the generation read, so that the removal loses
            // it, and built.
            if let Some(entry) = &entry
                && let Some(reused) = self
                    .reuse(&entry_key, generation, entry, request.output)
                    .await?
            {
                return Ok(reused);
            }
            let (attempt, from, holder) = match entry {
                // (a `Removing` entry is of a destroyed incarnation, never this one)
                None
                | Some(Entry::Failed { .. } | Entry::Built { .. } | Entry::Removing { .. }) => {
                    let claim = self.fresh_claim(&mut request)?;
                    let Some(generation) = builds::write(store, &entry_key, &claim, generation)?
                    else {
                        continue;
                    };
                    fault!(c.faults, "after-build-claim");
                    return self.submit(svc, &entry_key, generation, &request).await;
                }
                Some(Entry::Claimed {
                    execution,
                    attempt,
                    from,
                    ..
                }) => (attempt, from, execution),
            };
            if holder != c.execution && c.executor.alive(&holder).await? {
                if waiting.as_ref() != Some(&attempt) {
                    self.event(What::WaitingForBuild {
                        service: svc.into(),
                        key: key.into(),
                        attempt: attempt.clone(),
                        holder,
                    })?;
                    waiting = Some(attempt);
                }
                c.clock.sleep(POLL).await;
                continue;
            }
            let taken = Entry::Claimed {
                execution: c.execution.clone(),
                attempt: attempt.clone(),
                from: from.clone(),
                output: request.output,
            };
            let Some(mut generation) = builds::write(store, &entry_key, &taken, generation)? else {
                continue;
            };
            let output = request.output;
            let mut found = self.find(output, &attempt).await?;
            self.event(claim_taken(svc, key, &attempt, &holder, output, &found))?;
            while found == Attempt::Running {
                c.clock.sleep(POLL).await;
                found = self.find(output, &attempt).await?;
            }
            // Held as made, and indexed; an asset the registry no longer
            // holds (removed meanwhile) is built again, as an absent attempt.
            if let Attempt::Finished {
                digest,
                output: log,
            } = found
                && self.hold_made(&digest, output, &attempt).await?
            {
                let holds = match output {
                    Output::Image => "the builder still holds its image",
                    Output::Assets => "the registry holds its asset bundle",
                };
                let log = log.unwrap_or_else(|| {
                    format!(
                        "The output of attempt {attempt} was lost with its execution {holder}: \
                         {holds} {digest}, no longer its output.\n"
                    )
                });
                let link = self.keep(&log)?;
                return Ok(self.index(&entry_key, generation, digest, link, from)?);
            }
            let claim = self.fresh_claim(&mut request)?;
            let Some(claimed) = builds::write(store, &entry_key, &claim, generation)? else {
                continue;
            };
            generation = claimed;
            return self.submit(svc, &entry_key, generation, &request).await;
        }
    }

    /// This execution's claim of a new attempt, which `request` builds.
    fn fresh_claim(&self, request: &mut BuildRequest) -> anyhow::Result<Entry> {
        request.attempt = builds::attempt_id()?;
        Ok(Entry::Claimed {
            execution: self.c.execution.clone(),
            attempt: request.attempt.clone(),
            from: self.me(),
            output: request.output,
        })
    }

    /// The attempt `attempt` found by its tag: an image's by the builder, an
    /// asset bundle's in the registry, where only a pushed one is (a local
    /// build dies with its execution, so none still runs).
    async fn find(&self, output: Output, attempt: &str) -> anyhow::Result<Attempt> {
        match output {
            Output::Image => self.c.builder.find(attempt).await,
            Output::Assets => Ok(self
                .find_tag(attempt)
                .await?
                .map_or(Attempt::Absent, |digest| Attempt::Finished {
                    digest,
                    output: None,
                })),
        }
    }

    /// The asset artifact tagged `attempt` in the incarnation's repository.
    async fn find_tag(&self, attempt: &str) -> anyhow::Result<Option<String>> {
        let (registry, inc) = (&self.c.registry, self.inc());
        self.guard().call(|| registry.find(&inc, attempt)).await
    }

    /// Submits the claimed attempt `request.attempt` (an asset bundle: and
    /// pushes its files tagged with the attempt) and indexes what it made
    /// under the claim at `generation`; a failed build or push marks the key
    /// failed, so the next execution that needs it claims it again. A push
    /// whose fate is unknown (its answer lost, and the registry not telling
    /// whether the attempt's tag is there) keeps the claim: the execution
    /// that takes it over asks the registry for the tag.
    async fn submit(
        &self,
        svc: &str,
        key: &str,
        generation: u64,
        request: &BuildRequest,
    ) -> anyhow::Result<ImageBuild> {
        let made = async {
            let (mut digest, link) = self.make(svc, request).await?;
            // Held before the entry names it; an asset the registry no
            // longer holds (removed between the push and the hold) is
            // pushed again.
            let (output, attempt) = (request.output, &request.attempt);
            while !(self.hold_made(&digest, output, attempt).await).map_err(Made::Unknown)? {
                digest = self.push(svc, &request.exported(), attempt).await?;
            }
            Ok((digest, link))
        };
        let (digest, link) = match made.await {
            Ok(made) => made,
            Err(Made::Unknown(e)) => return Err(e),
            Err(Made::Failed(e)) => {
                let failed = Entry::Failed {
                    attempt: request.attempt.clone(),
                    from: self.me(),
                };
                builds::write(&*self.c.store, key, &failed, generation)?;
                return Err(e);
            }
        };
        Ok(self.index(key, generation, digest, link, self.me())?)
    }

    /// Builds the attempt, and pushes an asset bundle's files tagged with
    /// it: the digest, and the link to the build's output. A failed push is
    /// asked of the registry by the attempt's tag: a registry commits the
    /// manifest and its tag before it answers, so a lost answer leaves them
    /// there, and the push counts as done.
    async fn make(&self, svc: &str, request: &BuildRequest) -> Result<(String, String), Made> {
        let c = self.c;
        let built = during!(c.faults, "mid-build", c.builder.build(request))
            .await
            .map_err(Made::Failed)?;
        // Unknown, not failed: an image is already tagged, and its claim
        // stays for a takeover (or a removal) to settle that tag.
        let link = self
            .keep(&built.output)
            .map_err(|e| Made::Unknown(e.into()))?;
        if request.output == Output::Image {
            return Ok((built.value, link));
        }
        let digest = self.push(svc, Path::new(&built.value), &request.attempt);
        Ok((digest.await?, link))
    }

    /// Pushes the asset files under `dir` tagged with `attempt` to the
    /// incarnation's repository, each blob it uploads first added to the
    /// incarnation's blob record: the digest.
    async fn push(&self, svc: &str, dir: &Path, attempt: &str) -> Result<String, Made> {
        let (c, inc) = (self.c, self.inc());
        let record = |digests: &[String], manifest: &str| {
            sweep::add_blobs(&*c.store, &inc, digests, manifest).map_err(anyhow::Error::from)
        };
        let guard = self.guard();
        let push = guard.call(|| c.registry.push(&inc, dir, attempt, &record));
        let digest = match during!(c.faults, "mid-push", push).await {
            Ok(digest) => digest,
            Err(e) => {
                let e = e.context(format!("pushing the asset bundle of {svc}"));
                match self.find_tag(attempt).await {
                    Ok(Some(digest)) => digest,
                    Ok(None) => return Err(Made::Failed(e)),
                    Err(_) => return Err(Made::Unknown(e)),
                }
            }
        };
        self.event(What::AssetPushed {
            service: svc.into(),
            reference: c.registry.reference(&inc, &digest),
        })
        .map_err(|e| Made::Unknown(e.into()))?;
        Ok(digest)
    }

    /// The hold of this seq on what it made: an image with the tag its
    /// build issued; an asset bundle, then checked in the registry (`false`:
    /// absent).
    async fn hold_made(&self, digest: &str, output: Output, attempt: &str) -> anyhow::Result<bool> {
        match output {
            Output::Image => {
                let record = sweep::image_key(&self.inc(), digest);
                let tag = self.c.builder.tag(attempt);
                let made = Take::Made(Some(&tag));
                sweep::hold(&*self.c.store, &record, digest, &self.me(), made)?;
                Ok(true)
            }
            Output::Assets => self.hold_asset(digest, Take::Made(None)).await,
        }
    }

    /// The hold of this seq on the asset bundle `digest`, taken as `take`
    /// says, then the check that the registry holds it: `false` when the
    /// reuse is refused or the digest is absent. A record being deleted
    /// takes no hold: it is waited for, polled on the clock as a live claim
    /// is, until it is gone. A check the registry does not answer fails,
    /// naming the full reference; it is never taken as absent.
    async fn hold_asset(&self, digest: &str, take: Take<'_>) -> anyhow::Result<bool> {
        let (c, inc) = (self.c, self.inc());
        let record = sweep::asset_key(&inc, digest);
        loop {
            match sweep::hold(&*c.store, &record, digest, &self.me(), take)? {
                Held::Taken => break,
                Held::Refused => return Ok(false),
                Held::Deleting => c.clock.sleep(POLL).await,
            }
        }
        // The deadline is each dispatch's: a wait for a reclamation counts
        // in none.
        let check = || async {
            let check = sweep::answered(&*c.clock, c.registry.contains(&inc, digest)).await;
            check.unwrap_or_else(|| {
                anyhow::bail!(
                    "checking {}: the registry gave no answer within {}s",
                    c.registry.reference(&inc, digest),
                    sweep::REGISTRY_ANSWER.as_secs()
                )
            })
        };
        self.guard().call(check).await
    }

    /// Writes the hit of `key` over the claim at `generation`, once this
    /// seq holds it. Should the claim have been taken meanwhile, its taker
    /// indexes the same attempt.
    fn index(
        &self,
        key: &str,
        generation: u64,
        digest: String,
        link: String,
        from: BuildRef,
    ) -> Result<ImageBuild, StoreError> {
        let entry = Entry::Built {
            digest: digest.clone(),
            link: link.clone(),
            from: from.clone(),
        };
        builds::write(&*self.c.store, key, &entry, generation)?;
        Ok(ImageBuild {
            built: from == self.me(),
            digest,
            reference: None,
            from,
            link,
        })
    }

    /// The binary the config names, verified, its download or reuse logged.
    async fn configured(&self) -> anyhow::Result<Resolved> {
        let iac = self.config.iac.as_ref();
        let resolved = self.c.binaries.configured(iac, &*self.c.iac).await?;
        self.got(&resolved)?;
        Ok(resolved)
    }

    /// Exactly the binary the bundle `digest` recorded, verified, its
    /// download or reuse logged.
    async fn exact(&self, digest: &str, bundle: &Bundle) -> anyhow::Result<Resolved> {
        let resolved = self.c.binaries.exact(digest, &bundle.iac).await?;
        self.got(&resolved)?;
        Ok(resolved)
    }

    fn got(&self, resolved: &Resolved) -> Result<(), StoreError> {
        let iac = resolved.iac.clone();
        match &resolved.got {
            Got::Shipped => Ok(()),
            Got::Kept => self.event(What::IacReused {
                binary: iac.binary,
                version: iac.version,
                checksum: iac.checksum,
            }),
            Got::Downloaded { url, published } => self.event(What::IacDownloaded {
                binary: iac.binary,
                version: iac.version,
                url: url.clone(),
                checksum: published.clone(),
            }),
        }
    }

    /// The bundle of a new apply (PRD §9.4): the files of the closures as
    /// the trust check read them, laid out by [`bundles::layout`], the
    /// inputs, the config's `IaC` environment and the binary resolved for it.
    fn bundle(&self, built: Built, closures: Closures, resolved: &Resolved) -> Bundle {
        let journal = &self.journal;
        let refs = journal
            .result
            .composition
            .iter()
            .map(|(svc, pinned)| (svc.clone(), pinned.sha.clone()))
            .collect();
        let inputs = StackInputs {
            name: journal.result.name.clone(),
            images: built.images,
            assets: built.assets,
            refs,
        };
        let env = self.config.env.clone();
        let (files, path, modules, overrides, empty) = bundles::layout(
            &closures.entry,
            closures.stack,
            closures.modules,
            closures.remotes,
        );
        Bundle {
            files,
            path,
            modules,
            overrides,
            empty,
            inputs,
            env,
            iac: resolved.iac.clone(),
        }
    }

    /// The request that runs `bundle`, its files materialised into this
    /// run's `stack` directory, each asset bundle it names pulled by digest
    /// into a directory of this run (`assets/<svc>`), which the stack gets
    /// as `assets{svc}`: the bundle names only digests; `binary` is the
    /// verified executable of the bundle's binary.
    async fn request(&self, bundle: &Bundle, binary: &Path) -> anyhow::Result<ApplyRequest> {
        let mut inputs = bundle.inputs.clone();
        for (svc, asset) in &mut inputs.assets {
            let dest = self.work.join("assets").join(svc);
            let (registry, inc) = (&self.c.registry, self.inc());
            let reference = registry.reference(&inc, asset);
            let pull = || async {
                if dest.exists() {
                    std::fs::remove_dir_all(&dest)?;
                }
                std::fs::create_dir_all(&dest)?;
                registry.pull(&inc, asset, &dest).await
            };
            self.guard()
                .call(pull)
                .await
                .map_err(|e| e.context(format!("pulling the asset bundle of {svc}")))?;
            self.event(What::AssetPulled {
                service: svc.clone(),
                reference,
            })?;
            *asset = dest.display().to_string();
        }
        Ok(ApplyRequest {
            binary: binary.display().to_string(),
            iac: bundle.iac.binary.clone(),
            work: self.work.clone(),
            dir: bundle.materialise(&self.work.join("stack"))?,
            inputs,
            env: bundle.env.clone(),
        })
    }

    /// Applies a bundle and records its URLs, which stay when a later step
    /// fails: the bundle of what was `built` (written to the Store first), or
    /// with none the pending bundle a dead execution of this seq left, which
    /// needs nothing from GitHub. Before it applies, the containers labelled
    /// with the staging are checked against its state (PRD §10): with any
    /// outside it, nothing is applied and they are returned, each with the
    /// command that imports it as this apply would run.
    async fn apply(
        &self,
        built: Option<(Built, Closures)>,
        resolved: Resolved,
    ) -> anyhow::Result<Result<StackOutput, Vec<Outside>>> {
        let (store, name) = (&*self.c.store, self.name());
        let (digest, bundle, replay) = if let Some((built, files)) = built {
            let bundle = self.bundle(built, files, &resolved);
            let (digest, inc) = (bundle.digest(), self.inc());
            let (record, me) = (sweep::bundle_key(&inc, &digest), self.me());
            // Held before the journal names it. One absent, or taken by
            // a removal at the generation read, is held as made and
            // written anew, which that removal then loses.
            let key = bundles::bundle_key(&inc, &digest);
            let held = match store.get(&key)? {
                Some(b) => {
                    let bound = Take::Reuse(&key, b.generation);
                    sweep::hold(store, &record, &digest, &me, bound)? == Held::Taken
                }
                None => false,
            };
            if !held {
                sweep::hold(store, &record, &digest, &me, Take::Made(None))?;
                bundles::store(store, &inc, &bundle, true)?;
            }
            (digest, bundle, false)
        } else {
            let pending = self.journal.pending.as_ref().expect("a replay's pending");
            let bundle = bundles::read(store, &self.inc(), &pending.bundle)?;
            // Each asset it pins held, bound to no entry, and found in the
            // registry: one gone cannot be built again here.
            for (svc, asset) in &bundle.inputs.assets {
                if !self.hold_asset(asset, Take::Made(None)).await? {
                    let reference = self.c.registry.reference(&self.inc(), asset);
                    anyhow::bail!(
                        "the asset bundle of {svc}, {reference}, is no longer in the registry: the replay cannot apply it"
                    );
                }
            }
            (pending.bundle.clone(), bundle, true)
        };
        let request = self.request(&bundle, &resolved.path).await?;
        // The request's directory, which the import commands name, stays
        // under this run's work directory until a destroy removes the
        // staging's.
        let labelled = self.c.remnants.containers(name).await?;
        if !labelled.is_empty() {
            let outside = self.c.iac.outside(&request, &labelled).await?;
            if !outside.is_empty() {
                // Referenced, as for a failed apply: a container imported
                // with its command is in the state this bundle's destroy runs.
                update(store, name, |j| {
                    if j.bundles.last() != Some(&digest) {
                        j.bundles.push(digest.clone());
                    }
                })?;
                return Ok(Err(outside));
            }
        }
        self.event(What::ApplyBundle {
            bundle: digest.clone(),
            replay,
        })?;
        // Referenced before the apply runs, so that a partly applied staging
        // can be destroyed; whatever seq is the latest by then, since it is
        // what the staging has deployed. The earlier bundles stay until this
        // apply succeeds: if it fails before it touches the state, they still
        // own it. The pending attempt names this execution until it ends.
        let pending = Pending {
            bundle: digest.clone(),
            seq: self.seq(),
            execution: self.c.execution.clone(),
        };
        update(store, name, |j| {
            if j.bundles.last() != Some(&digest) {
                j.bundles.push(digest.clone());
            }
            j.pending = Some(pending.clone());
        })?;
        fault!(self.c.faults, "after-pending");
        let ran = during!(self.c.faults, "mid-apply", self.c.iac.apply(&request)).await;
        let ran = match ran {
            Ok(ran) => ran,
            Err(e) => {
                update(store, name, |j| j.pending = None)?;
                return Err(e);
            }
        };
        // Pending until the one write that makes it the good bundle: an
        // execution that dies in between leaves it to be replayed.
        self.keep(&ran.output)?;
        let output = ran.value;
        let seq = self.seq();
        update(store, name, |j| {
            j.bundles = vec![digest.clone()];
            j.good = Some(digest.clone());
            j.pending = None;
            if j.result.seq == seq {
                j.result.urls = output.urls.clone();
            }
        })?;
        Ok(Ok(output))
    }

    /// Takes the record of the staging's state lock for this execution,
    /// before an apply or a destroy (PRD §10): the journal names this
    /// execution as its locker first, and the record is written only while
    /// there is none. A record found is released at the generation read
    /// when its holder is the dead execution the journal names as the
    /// locker (or this one), or it is the one an approver's `unlock`
    /// released for this seq; a release that finds it changed releases
    /// nothing, and the record then found stays. Any other record stops the
    /// seq in `needs_attention`, nothing applied. A failure of the backend
    /// fails the seq at `step`.
    async fn hold(&self, step: &str) -> Result<StateLock, Stop> {
        let (state, store, name) = (&*self.c.state, &*self.c.store, self.name());
        let me = self.c.execution.as_str();
        let fail = |e: anyhow::Error| {
            let e = e.context(format!("the state lock of {name}"));
            Stop::Failed(self.failure(step, &e))
        };
        let mut judged = false;
        loop {
            if let Some(lock) = state.lock(name).await.map_err(fail)? {
                if !judged && self.releasable(&lock).await.map_err(fail)? {
                    judged = true;
                    if state.release(name, lock.generation).await.map_err(fail)? {
                        self.event(What::LockReleased {
                            lock: lock.id,
                            generation: lock.generation,
                            holder: lock.holder,
                        })
                        .map_err(Stop::Store)?;
                    }
                    continue;
                }
                return Err(Stop::Attention(Why::Lock(Lock {
                    id: lock.id,
                    generation: lock.generation,
                    holder: lock.holder,
                })));
            }
            update(store, name, |j| j.locker = Some(me.into())).map_err(Stop::Store)?;
            if let Took::Mine(lock) = state.take(name, me).await.map_err(fail)? {
                fault!(self.c.faults, "after-lock");
                return Ok(lock);
            }
        }
    }

    /// Whether `lock` may be released by this execution: the dead locker's
    /// (or its own), or the one an approver released for this seq.
    async fn releasable(&self, lock: &StateLock) -> anyhow::Result<bool> {
        let Some((_, journal)) = read(&*self.c.store, self.name())? else {
            return Ok(false);
        };
        let approved = journal.unlocked.as_ref().is_some_and(|u| {
            journal.result.seq == self.seq() && u.id == lock.id && u.generation == lock.generation
        });
        if approved {
            return Ok(true);
        }
        if journal.locker.as_deref() != Some(lock.holder.as_str()) {
            return Ok(false);
        }
        Ok(lock.holder == self.c.execution || !self.c.executor.alive(&lock.holder).await?)
    }

    /// Releases the record this execution took, at its generation, and
    /// stops naming itself the locker. A release that fails leaves both: the
    /// next execution that needs the state releases it.
    async fn unhold(&self, lock: &StateLock) -> Result<(), Stop> {
        let name = self.name();
        if let Err(e) = self.c.state.release(name, lock.generation).await {
            eprintln!("{name}: releasing the state lock {}: {e:#}", lock.id);
            return Ok(());
        }
        let me = &self.c.execution;
        update(&*self.c.store, name, |j| {
            if j.locker.as_ref() == Some(me) {
                j.locker = None;
            }
        })
        .map_err(Stop::Store)?;
        Ok(())
    }

    /// The destroy of a `down`, holding the state's record.
    async fn down(&self) -> Result<(), Stop> {
        let lock = self.hold("destroy").await?;
        let destroyed = self.step("destroy", None, self.destroy()).await;
        self.unhold(&lock).await?;
        Ok(destroyed?)
    }

    async fn migrate(&self, job: &str) -> anyhow::Result<()> {
        let run = during!(
            self.c.faults,
            "mid-migration",
            self.c.jobs.run(self.name(), job)
        );
        let run = run.await?;
        let link = self.keep(&run.output)?;
        let message = match run.code {
            Some(0) => return Ok(()),
            Some(code) => format!("migration job {job} exited with code {code}"),
            None => format!("migration job {job} was ended by a signal"),
        };
        Err(Kept {
            message,
            output: run.output,
            link,
        }
        .into())
    }

    async fn probe_all(&self, probes: &[Probe]) -> anyhow::Result<()> {
        for probe in probes {
            self.probe(probe).await?;
        }
        Ok(())
    }

    /// Tries the probe until its condition holds or its timeout passes. Each
    /// attempt is bounded on the clock too, so a pending request cannot carry
    /// the probe past its deadline. Every attempt is kept as the probe's
    /// output.
    async fn probe(&self, probe: &Probe) -> anyhow::Result<()> {
        let clock = &self.c.clock;
        let deadline = clock.now() + probe.timeout;
        let mut attempts = String::new();
        loop {
            let at = rfc3339(clock.now());
            let bound = PROBE_ATTEMPT.min(deadline.saturating_sub(clock.now()));
            let attempt = tokio::select! {
                biased;
                () = clock.sleep(bound) => None,
                answer = self.c.prober.get(&probe.url) => Some(answer),
            };
            let (last, body) = match attempt {
                None => (
                    format!("no answer within {}s", bound.as_secs()),
                    String::new(),
                ),
                Some(Ok(r)) if !probe.status.contains(&r.status) => {
                    (format!("status {}", r.status), r.body)
                }
                Some(Ok(r)) => match &probe.contains {
                    Some(needle) if !r.body.contains(needle.as_str()) => (
                        format!("status {}, body without {needle:?}", r.status),
                        r.body,
                    ),
                    // an answer that arrives at or after the deadline is too late
                    _ if clock.now() < deadline => {
                        let _ = writeln!(
                            attempts,
                            "{at} GET {}: status {}\n{}",
                            probe.url, r.status, r.body
                        );
                        self.keep(&attempts)?;
                        return Ok(());
                    }
                    _ => (
                        format!("status {}, a matching answer after the deadline", r.status),
                        r.body,
                    ),
                },
                Some(Err(e)) => (format!("{e:#}"), String::new()),
            };
            let _ = writeln!(attempts, "{at} GET {}: {last}", probe.url);
            if !body.is_empty() {
                attempts.push_str(&body);
                attempts.push('\n');
            }
            let now = clock.now();
            if now < deadline {
                clock.sleep(POLL.min(deadline.saturating_sub(now))).await;
            }
            // at the deadline the last attempt's failure stands: no new attempt could still count
            if clock.now() >= deadline {
                let message = format!(
                    "{} did not answer {:?}{} within {}s; last: {last}",
                    probe.url,
                    probe.status,
                    probe
                        .contains
                        .as_ref()
                        .map_or(String::new(), |c| format!(" containing {c:?}")),
                    probe.timeout.as_secs()
                );
                let excerpt = logs::probe_excerpt(&format!("GET {}\n{last}", probe.url), &body);
                return Err(ProbeFailed {
                    message,
                    excerpt,
                    attempts,
                }
                .into());
            }
        }
    }

    /// Destroys what the staging was applied from, from its bundles in the
    /// Store (the newest first, an older one while the state still holds
    /// resources), each with its own files, inputs, `IaC` environment and
    /// executable, and nothing from GitHub; then verifies that its state
    /// holds no resource and that no container labelled for it remains. Only
    /// then it removes its working directories and state, and the journal
    /// references no bundle. The run history (events and full outputs) and
    /// the bundles stay.
    async fn destroy(&self) -> anyhow::Result<()> {
        let journal = &self.journal;
        let (store, name, iac) = (&*self.c.store, self.name(), &self.c.iac);
        // The IaC destroy runs only for what its state manages: an apply that
        // failed before writing state (at init, say) left nothing to destroy,
        // and a destroy would fail the same way.
        // The executable of the last bundle visited: what its destroy left is
        // read with it, so an older bundle's executable is needed only while
        // the state still holds resources. A staging with no bundle never
        // ran an apply (each is referenced before it runs), so it has no
        // state: nothing is resolved or run for it.
        // (the executable, which binary it is)
        let mut binary: Option<(String, String)> = None;
        let (mut output, mut attempt, mut kept) = (None, None, None);
        for digest in journal.bundles.iter().rev() {
            if let Some((b, which)) = &binary
                && iac.state(name, b, which).await?.is_empty()
            {
                break;
            }
            let bundle = bundles::read(store, &self.inc(), digest)?;
            // A failure to recover the binary is the step `iac`'s.
            let resolved = self.step("iac", None, self.exact(digest, &bundle));
            let resolved = resolved.await.map_err(AtStep)?;
            let b = resolved.path.display().to_string();
            let which = bundle.iac.binary.clone();
            let empty = binary.is_none() && iac.state(name, &b, &which).await?.is_empty();
            binary = Some((b, which));
            if empty {
                break;
            }
            let request = self.request(&bundle, &resolved.path).await?;
            self.event(What::DestroyBundle {
                bundle: digest.clone(),
            })?;
            let run = during!(self.c.faults, "mid-destroy", iac.destroy(&request));
            // A failed attempt is reported with what remains after it.
            (output, attempt) = match run.await {
                Ok(o) => (Some(o), None),
                Err(e) => (
                    e.downcast_ref::<ToolFailed>().map(|t| t.output.clone()),
                    Some(format!("{e:#}")),
                ),
            };
            // Kept before the checks: a check that errors must not lose the
            // destroy's output, and a failure links the last such record.
            kept = output
                .as_deref()
                .or(attempt.as_deref())
                .map(|o| self.keep(o))
                .transpose()?;
        }
        let mut remains = Vec::new();
        let state = match &binary {
            Some((binary, which)) => iac.state(name, binary, which).await?,
            None => Vec::new(),
        };
        if !state.is_empty() {
            remains.push(format!("in the IaC state: {}", state.join(", ")));
        }
        let containers = self.c.remnants.containers(name).await?;
        if !containers.is_empty() {
            remains.push(format!(
                "containers labelled sandcastle={name}: {}",
                containers
                    .iter()
                    .map(|c| c.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        // Both checks decide: an attempt that failed yet left nothing
        // behind still destroyed the staging.
        if !remains.is_empty() {
            let failed =
                attempt.map_or(String::new(), |e| format!("; the IaC destroy failed: {e}"));
            let message = format!(
                "{name} is not destroyed; remaining {}{failed}",
                remains.join("; ")
            );
            return Err(match (output, kept) {
                (Some(output), Some(link)) => Kept {
                    message,
                    output,
                    link,
                }
                .into(),
                _ => anyhow::anyhow!(message),
            });
        }
        iac.remove_state(name).await?;
        update(store, name, |j| {
            (j.bundles, j.good, j.pending) = (Vec::new(), None, None);
        })?;
        match std::fs::remove_dir_all(self.c.work.join(name)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }
}
