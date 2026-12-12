//! The converge run of one staging: its entry, the hold of its
//! lease, and how a step stops it; the closures it trusted and what it built.

use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use crate::{
    again,
    binaries::Binaries,
    builds, bundles,
    clock::Clock,
    closure,
    config::{Config, Settings},
    events,
    faults::{Faults, fault},
    providers::{
        Builder, Executor, GitHub, IacRunner, Jobs, Prober, Registry, Remnants, Secrets,
        SharedStates, StateBackend,
    },
    staging::{
        Attention, Cause, HeldLock, Journal, Lock, Op, Outside, RESULT_VERSION, ResultBlock,
        StagingError, Status, rfc3339,
    },
    store::{Store, StoreError},
};

use super::{
    admission::{Finish, Waiting, closing, finish, holds, supersede},
    journal::log_wait,
    lease::crash,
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
    /// None when it could not be kept.
    pub(super) link: Option<String>,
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
    /// The secrets each `IaC` run reads its bundle's `env_secrets` from.
    pub secrets: Arc<dyn Secrets>,
    /// The shared states each `IaC` run reads its bundle's `read_state`
    /// from, before its step `iac`.
    pub states: Arc<dyn SharedStates>,
    pub remnants: Arc<dyn Remnants>,
    pub prober: Arc<dyn Prober>,
    pub clock: Arc<dyn Clock>,
    /// Taken from the launch, even when a new config has since been approved.
    pub soft_timeout: Duration,
    pub started: Duration,
    /// Scratch space for the fetched sources: `<work>/<name>/<seq>/`.
    pub work: PathBuf,
    /// This execution's id, as the Executor that launched it returned it.
    pub execution: String,
    /// The key it was launched with (`--launch`): it takes the lease only
    /// while the lease names that key, so a start the reconciler counted
    /// dead and replaced (a new key persisted before the next launch) that
    /// runs late writes nothing.
    pub launch: String,
    /// Whether it renews its lease while it runs, every
    /// [`super::LEASE_RENEW`]: on `gcp`, where the `Executor`'s report of
    /// an execution's end is no proof that its container stopped.
    pub renews: bool,
    /// Tells whether another execution lives.
    pub executor: Arc<dyn Executor>,
    pub state: Arc<dyn StateBackend>,
    pub faults: Faults,
}

/// `config` with the runtime settings of `now`, the config current when
/// the execution started: `env`, `iac`, `env_secrets` and `read_state`.
fn runtime_of(config: &mut Config, now: &Config) {
    (config.env, config.iac) = (now.env.clone(), now.iac.clone());
    config.env_secrets.clone_from(&now.env_secrets);
    config.read_state.clone_from(&now.read_state);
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
    /// The Store failed: the execution ends as a crash, the seq not failed,
    /// and the next start goes on.
    Store(anyhow::Error),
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

impl Stop {
    pub(super) fn store(e: StoreError) -> Self {
        Self::Store(e.into())
    }
}

/// The stop of a step run within another (`iac` within `destroy`), as the
/// outer one's error: its failure stands as the run's ([`AtStep`]).
pub(super) fn within(stop: Stop) -> anyhow::Error {
    match stop {
        Stop::Failed(e) => AtStep(e).into(),
        Stop::Store(e) => e,
        _ => unreachable!("a step fails, or the Store under it"),
    }
}

/// The end of an execution that no longer holds the lease of `name`.
fn lost(name: &str) -> anyhow::Error {
    anyhow::anyhow!("staging {name}: another execution holds the lease")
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
    /// failed, nor is one a fault of the Store stopped: the execution ends
    /// as a crash, its lease held.
    ///
    /// Each seq's sources (the stack, `repos`, the services) are those of
    /// the config it was admitted under, which its pins were resolved
    /// against (recorded in the journal); its runtime settings (`env`,
    /// `env_secrets`, `read_state`, `iac`) are those of the config current when this execution starts,
    /// read once before any step and kept across its handoffs to newer
    /// seqs: it finishes on them. An apply replayed or a destroy runs from
    /// its recorded bundle.
    ///
    /// # Errors
    ///
    /// When another execution holds the lease, the runtime settings or the
    /// journal cannot be read, the Store fails, or GitHub refused the token.
    pub async fn run(&self, name: &str, launched: u64) -> anyhow::Result<ResultBlock> {
        // boxed: the steps' futures together are too large for the caller's stack
        let run = again::reading(self.clock.clone(), self.held(name, launched));
        let mut held = Box::pin(run);
        let result = if self.renews {
            loop {
                let mut renewing = self.renewing(name);
                tokio::select! {
                    biased;
                    result = &mut held => {
                        renewing.shutdown().await;
                        break result;
                    }
                    _ = renewing.join_next() => {}
                }
                // a renewal between the wait for an approval this run wrote
                // and the lease it took again as the approval was there
                // already found none: renewed anew
                if let Ok(journal) = read(&*self.store, name)
                    && !journal.is_some_and(|(_, j)| holds(&j, &self.execution))
                {
                    return Err(lost(name));
                }
            }
        } else {
            held.await
        };
        if let Err(e) = &result
            && let Err(e) = self.crashed(name, e)
        {
            eprintln!("staging {name}: leaving the lease: {e}");
        }
        result
    }

    /// [`Converge::run`], its lease renewed meanwhile when it renews one.
    async fn held(&self, name: &str, launched: u64) -> anyhow::Result<ResultBlock> {
        let store = &*self.store;
        let me = self.execution.as_str();
        let mut journal = self.hold(name, launched)?;
        // Read once, before any step, and kept across handoffs to newer seqs:
        // a config approved later applies to the next execution.
        let runtime = self.runtime()?;
        let started = self.executor.started_at(me).await?.unwrap_or(self.started);
        let stop_at = started + self.soft_timeout;
        fault!(self.faults, "after-lease");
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
                runtime_of(&mut config, now);
            }
            if !self.enter(name, seq)? {
                return Err(lost(name));
            }
            let attempt = builds::attempt_id()?;
            let run = Run {
                c: self,
                stop_at,
                config: Arc::new(config),
                // A run's own directory: no build context is shared between
                // executions or attempts, so no builder's cache of an earlier
                // context at the same path (BuildKit keeps one per path) can
                // stand for this one.
                work: self.work.join(name).join(seq.to_string()).join(attempt),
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
                Err(Stop::Lost) => return Err(lost(name)),
                Err(Stop::Store(e)) => {
                    return Err(e.context(format!("staging {name} seq {seq}: the Store failed")));
                }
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
                    if let Some(w) = &waiting
                        && let Some(resumed) =
                            self.go_on_or_show(name, seq, &w.approval.id, &lease)?
                    {
                        journal = resumed;
                        continue;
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
                Finish::Lost => return Err(lost(name)),
            }
        }
    }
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
