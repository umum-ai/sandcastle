//! One converge run of a staging: its records and events, the failure of a step,
//! the steps of an `up` and its trust check.

use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use crate::{
    bundles,
    config::Config,
    events::{self, Event, What},
    faults::during,
    logs,
    process::ToolFailed,
    providers::BuildLog,
    reclaim,
    staging::{Journal, StagingError, rfc3339},
    store::{StoreError, faulted},
};

use super::{
    Converge,
    admission::holds,
    converge::{AtStep, Kept, ProbeFailed, Stop, Why},
    journal::{millis, secs, update},
    read,
};

/// One run of a seq: the journal it started from and what its steps share.
pub(super) struct Run<'a> {
    pub(super) c: &'a Converge,
    pub(super) stop_at: Option<Duration>,
    /// The seq's admitted sources with the runtime settings it started on.
    pub(super) config: Arc<Config>,
    pub(super) journal: Journal,
    pub(super) work: PathBuf,
    /// The links of the current step's tool runs.
    pub(super) links: Mutex<Vec<String>>,
    /// When each step first started: a `migrate` step runs once per job.
    pub(super) firsts: Mutex<BTreeMap<String, Duration>>,
}

impl Run<'_> {
    pub(super) fn name(&self) -> &str {
        &self.journal.result.name
    }

    pub(super) const fn seq(&self) -> u64 {
        self.journal.result.seq
    }

    /// The staging's incarnation: what its builds made and its bundles are
    /// its alone.
    pub(super) fn inc(&self) -> String {
        self.journal.incarnation()
    }

    /// Every registry call of the run goes through it: none while a
    /// reclamation holds the registry.
    pub(super) fn guard(&self) -> reclaim::Guard<'_> {
        reclaim::Guard {
            store: &*self.c.store,
            clock: &*self.c.clock,
        }
    }

    /// Reads the journal between steps: a newer seq, or a lease that is no
    /// longer this execution's, stops the run.
    fn check(&self) -> Result<(), Stop> {
        match read(&*self.c.store, self.name()).map_err(Stop::store)? {
            Some((_, j)) if !holds(&j, &self.c.execution) => Err(Stop::Lost),
            Some((_, j)) if j.result.seq != self.seq() => Err(Stop::Newer(Box::new(j))),
            Some(_) => Ok(()),
            None => Err(Stop::Lost),
        }
    }

    /// Changes the journal only while this run's seq is the latest.
    pub(super) fn record(&self, change: impl Fn(&mut Journal)) -> Result<(), StoreError> {
        let seq = self.seq();
        update(&*self.c.store, self.name(), |j| {
            if j.result.seq == seq {
                change(j);
            }
        })
        .map(drop)
    }

    pub(super) fn event(&self, what: What) -> Result<(), StoreError> {
        let at = rfc3339(self.c.clock.now());
        let (name, seq) = (self.name(), self.journal.result.seq);
        events::append(&*self.c.store, name, seq, &[Event { at, what }])
    }

    /// Keeps a tool run's full output; its link goes to the current step.
    pub(super) fn keep(&self, output: &str) -> Result<String, StoreError> {
        let link = logs::keep(&*self.c.store, self.name(), self.journal.result.seq, output)?;
        self.links.lock().unwrap().push(link.clone());
        Ok(link)
    }

    /// [`Run::keep`] of the output of `step`'s failure, which a fault of the
    /// Store leaves what it is: then there is no link.
    pub(super) fn keep_failed(&self, step: &str, output: &str) -> Option<String> {
        self.keep(output)
            .inspect_err(|e| eprintln!("keeping the output of {step}: {e}"))
            .ok()
    }

    /// Links a build's log to the current step: its output kept, or the
    /// builder's own link as it is.
    pub(super) fn link(&self, log: BuildLog) -> Result<String, StoreError> {
        match log {
            BuildLog::Output(output) => self.keep(&output),
            BuildLog::Link(url) => {
                self.links.lock().unwrap().push(url.clone());
                Ok(url)
            }
        }
    }

    /// The failure of a step: the failing tool's output kept, its end as the
    /// excerpt; where no tool wrote anything, the diagnostic stands for it.
    pub(super) fn failure(&self, step: &str, e: &anyhow::Error) -> StagingError {
        if let Some(AtStep(failure)) = e.downcast_ref() {
            return failure.clone();
        }
        let message = format!("{e:#}");
        if let Some(Kept { output, link, .. }) = e.downcast_ref() {
            return StagingError {
                step: step.into(),
                message,
                excerpt: logs::excerpt(output),
                links: link.iter().cloned().collect(),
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
        let links = self.keep_failed(step, &output).into_iter().collect();
        StagingError {
            step: step.into(),
            message,
            excerpt,
            links,
        }
    }

    /// The stop of a run at `step` by `e`: a fault of the Store crashes the
    /// execution, any other error fails the seq.
    pub(super) fn failed(&self, step: &str, e: anyhow::Error) -> Stop {
        if faulted(&e).is_some() {
            return Stop::Store(e.context(format!("at the step {step}")));
        }
        Stop::Failed(self.failure(step, &e))
    }

    /// Runs one step between its start and end events and records how long
    /// its phase took; its error is the step's failure, or the Store's fault
    /// ([`Run::failed`]).
    pub(super) async fn step<T>(
        &self,
        step: &str,
        job: Option<&str>,
        run: impl Future<Output = anyhow::Result<T>>,
    ) -> Result<T, Stop> {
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
        let outcome = outcome.map_err(|e| self.failed(step, e));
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
            (Ok(_), Err(e)) => Err(self.failed(step, e.into())),
            (Ok(value), Ok(())) => Ok(value),
        }
    }

    pub(super) async fn up(&self) -> Result<(), Stop> {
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
        // The assets pulled and unpacked, the shared states read, then the
        // binary, before anything of the apply: an asset the unpacking
        // refuses, or a listed state that cannot be read, stops the run
        // before any IaC command. A create's binary as the config names it, a
        // replay's as its pending bundle recorded it, its assets held first.
        let (resolved, assets, read) = if let Some((built, _)) = &built {
            let prepared = async {
                let assets = self.pull_assets(&built.assets).await?;
                let read = self.read_shared(&self.config.read_state).await?;
                Ok((self.configured().await?, assets, read))
            };
            self.step("iac", None, prepared).await?
        } else {
            let digest = &self
                .journal
                .pending
                .as_ref()
                .expect("a replay's pending")
                .bundle;
            let exact = async {
                let bundle = bundles::read(&*self.c.store, &self.inc(), digest)?;
                self.hold_replayed(&bundle).await?;
                let assets = self.pull_assets(&bundle.inputs.assets).await?;
                let read = self.read_shared(&bundle.read_state).await?;
                Ok((self.exact(digest, &bundle).await?, assets, read))
            };
            self.step("iac", None, exact).await?
        };
        self.check()?;
        let lock = self.hold("apply").await?;
        let applied = self.apply(built, resolved, &assets, &read);
        let output = self.step("apply", None, applied).await;
        let released = self.unhold(&lock).await;
        let output = output?;
        released?;
        let output = output.map_err(|outside| Stop::Attention(Why::Outside(outside)))?;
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
}
