//! One converge run of a staging: its records and events, the failure of a step,
//! the steps of an `up` and its trust check.

use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use crate::{
    bundles, closure,
    config::Config,
    events::{self, Event, What},
    faults::during,
    logs,
    process::ToolFailed,
    providers::BuildLog,
    reclaim,
    staging::{Approval, Component, Journal, StagingError, Untrusted, rfc3339},
    store::StoreError,
    trust,
};

use super::{
    Converge,
    admission::{Waiting, holds},
    converge::{AtStep, Closures, Kept, ProbeFailed, Stop, Why},
    journal::{millis, secs, update},
    read,
};

/// One run of a seq: the journal it started from and what its steps share.
pub(super) struct Run<'a> {
    pub(super) c: &'a Converge,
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
        match read(&*self.c.store, self.name()).map_err(Stop::Store)? {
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
    pub(super) async fn step<T>(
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
        let mut components = vec![(
            trust::STACK,
            Shown {
                repo: stack.repo.clone(),
                sha: stack.sha.clone(),
                path: stack.path.clone(),
                directories: closure.directories.clone(),
                remotes: closure.remotes.clone(),
            },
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
            let component = Shown {
                repo: repo.clone(),
                sha: sha.clone(),
                path: entry.clone(),
                directories: closure.directories.clone(),
                remotes: closure.remotes.clone(),
            };
            components.push((trust::SERVICE, component, digest));
            closures.reach(Some(name), &closure);
            closures
                .modules
                .insert(name.clone(), (entry, closure.files));
        }
        let (untrusted, shown) = self.untrusted(components).await?;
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

    /// The untrusted ones of `components`, and each as its approval shows
    /// it. Only an untrusted component is shown: the default branches of
    /// its repositories, each read once, are the bases of its compare links.
    async fn untrusted(
        &self,
        components: Vec<(&'static str, Shown, String)>,
    ) -> Result<(Vec<Untrusted>, Vec<Component>), Stop> {
        let fail = |e: anyhow::Error| Stop::Failed(self.failure("trust", &e));
        let (mut untrusted, mut shown) = (Vec::new(), Vec::new());
        let mut defaults = BTreeMap::new();
        let github = &self.c.settings.github;
        for (role, component, digest) in components {
            if trust::trusted(&*self.c.store, &digest).map_err(Stop::Store)? {
                continue;
            }
            untrusted.push(Untrusted {
                digest,
                role: role.into(),
            });
            let repos =
                std::iter::once(&component.repo).chain(component.remotes.iter().map(|r| &r.repo));
            for repo in repos {
                if !defaults.contains_key(repo) {
                    let default = self.c.github.default_branch(repo).await.map_err(|e| {
                        fail(e.context(format!("reading the default branch of {repo}")))
                    })?;
                    defaults.insert(repo.clone(), default);
                }
            }
            let Shown {
                repo,
                sha,
                path,
                directories,
                remotes,
            } = component;
            let at = Component::at(github, &repo, &sha, &defaults[&repo], &path, &directories);
            shown.push(at.with_remotes(github, &remotes, &defaults));
        }
        Ok((untrusted, shown))
    }
}

/// A component as an approval would show it, before its links are made.
struct Shown {
    repo: String,
    sha: String,
    path: String,
    directories: Vec<String>,
    remotes: Vec<closure::Remote>,
}
