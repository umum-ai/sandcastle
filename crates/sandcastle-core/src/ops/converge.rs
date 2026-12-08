//! The converge run of one staging (PRD §7.3): its entry, the hold of its
//! lease, and how a step stops it; the closures it trusted and what it built.

use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use crate::{
    binaries::Binaries,
    builds, bundles,
    clock::Clock,
    closure,
    config::{Config, Settings},
    events,
    faults::{Faults, fault},
    providers::{
        Builder, Executor, GitHub, IacRunner, Jobs, Prober, Registry, Remnants, StateBackend,
    },
    staging::{
        Attention, Cause, HeldLock, Journal, Lock, Op, Outside, RESULT_VERSION, ResultBlock,
        StagingError, Status, rfc3339,
    },
    store::{Store, StoreError},
};

use super::{
    admission::{Finish, Waiting, closing, finish, go_on, holds, reads, supersede},
    journal::{log_wait, put, update},
    read,
    run::Run,
};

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
pub(super) struct ProbeFailed {
    pub(super) message: String,
    pub(super) excerpt: String,
    pub(super) attempts: String,
}

/// A failure whose tool output is already kept under `link`.
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub(super) struct Kept {
    pub(super) message: String,
    pub(super) output: String,
    pub(super) link: String,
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
pub(super) struct AtStep(pub(super) StagingError);

/// Why a run of a seq stopped before its end.
pub(super) enum Stop {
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
pub(super) enum Why {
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
    /// latest, in the write that releases the lease. A seq that fails once
    /// GitHub refused this execution's token ([`GitHub::refused`]) is not
    /// failed: the execution ends as a crash, its lease held.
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
    /// journal cannot be read, the Store fails, or GitHub refused the token.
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
            if self.uncovered(name, &journal)? {
                return Ok(journal.result);
            }
            let mut config = journal.config.config()?;
            if let Some(now) = &runtime {
                (config.env, config.iac) = (now.env.clone(), now.iac.clone());
            }
            if !self.enter(name, seq)? {
                return Err(lost());
            }
            let run = Run {
                c: self,
                config: Arc::new(config),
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
                Err(Stop::Failed(e)) if self.github.refused() => return Err(crash(name, seq, &e)),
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

    /// Whether this execution's GitHub access does not cover the seq of
    /// `journal` (its token was minted for another config's repositories);
    /// then its lease is released, before `enter` counts a start: the seq
    /// stays converging, and the next pass launches an execution of its own
    /// for it.
    fn uncovered(&self, name: &str, journal: &Journal) -> anyhow::Result<bool> {
        if self.github.covers(&reads(journal)?) {
            return Ok(false);
        }
        let me = self.execution.as_str();
        update(&*self.store, name, |j| {
            if holds(j, me) {
                j.lease = None;
            }
        })?;
        Ok(true)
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

/// The end of a run whose seq failed once GitHub refused the execution's
/// token: a crash, the seq not failed; the next pass starts it again, with a
/// token minted anew.
fn crash(name: &str, seq: u64, failure: &StagingError) -> anyhow::Error {
    let message = &failure.message;
    anyhow::anyhow!("staging {name} seq {seq}: GitHub refused this execution's token: {message}")
}

/// What the trust check read, all trusted: the stack's closure files, and
/// each module service's entry directory and closure files, at their paths
/// in their repositories.
pub(super) struct Closures {
    /// The stack's entry directory as the reader resolved it (`.` is `""`).
    pub(super) entry: String,
    pub(super) stack: Vec<bundles::File>,
    pub(super) modules: BTreeMap<String, (String, Vec<bundles::File>)>,
    /// The remote modules every component reaches, and their calls.
    pub(super) remotes: bundles::Remotes,
}

impl Closures {
    /// Adds the remote modules and calls of the closure of `owner` (`None`
    /// the stack, else a service), and every directory it reached.
    pub(super) fn reach(&mut self, owner: Option<&str>, closure: &closure::Closure) {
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
pub(super) struct Built {
    pub(super) images: BTreeMap<String, String>,
    pub(super) assets: BTreeMap<String, String>,
}
