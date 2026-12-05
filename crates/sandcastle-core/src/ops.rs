//! The core operations (PRD §6.1) the surfaces call, and the converge run
//! (PRD §7.3) of one staging, in the part this milestone needs.

use std::{
    collections::BTreeMap,
    fmt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use crate::{
    clock::Clock,
    config::Config,
    events::{self, Event, StagingLogs, What},
    logs,
    process::ToolFailed,
    providers::{
        ApplyRequest, BuildRequest, Builder, Executor, GitHub, IacRunner, Jobs, Probe, Prober,
        Remnants, StackInputs, StackOutput,
    },
    staging::{
        AppliedFrom, DestroyHandle, Handle, JOURNALS, Journal, Live, MAX_WAIT_SECONDS, Op, Pinned,
        RESULT_VERSION, ResultBlock, StackPin, StagingError, Status, journal_key, rfc3339,
        valid_name,
    },
    store::{Store, StoreError},
};

/// How often `wait` re-reads the record and a failing probe is tried again.
pub const POLL: Duration = Duration::from_secs(1);

/// The longest one probe attempt may take, on the injected clock.
pub const PROBE_ATTEMPT: Duration = Duration::from_secs(10);

/// An error the caller gets back as `<code>: <message>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpError {
    /// `invalid_name`, `already_exists`, `unknown_service`, `unresolved_ref`,
    /// `not_found`, `busy`, `invalid_timeout`, `github` or `internal`.
    pub code: &'static str,
    pub message: String,
}

impl fmt::Display for OpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

fn err(code: &'static str, message: impl Into<String>) -> OpError {
    OpError {
        code,
        message: message.into(),
    }
}

impl From<StoreError> for OpError {
    fn from(e: StoreError) -> Self {
        err("internal", e.to_string())
    }
}

fn read(store: &dyn Store, name: &str) -> Result<Option<(u64, Journal)>, StoreError> {
    let Some(record) = store.get(&journal_key(name))? else {
        return Ok(None);
    };
    let journal = serde_json::from_slice(&record.value)
        .map_err(|e| StoreError::Io(format!("journal/{name}: {e}")))?;
    Ok(Some((record.generation, journal)))
}

/// Applies `change` to the record with compare-and-swap, again on a conflict.
fn update(
    store: &dyn Store,
    name: &str,
    mut change: impl FnMut(&mut Journal),
) -> Result<Journal, StoreError> {
    loop {
        let (generation, mut journal) =
            read(store, name)?.ok_or_else(|| StoreError::Io(format!("journal/{name} is gone")))?;
        change(&mut journal);
        let value = serde_json::to_vec(&journal).expect("a journal serializes");
        match store.put(&journal_key(name), &value, generation) {
            Ok(_) => return Ok(journal),
            Err(StoreError::Conflict(_)) => continue,
            Err(e) => return Err(e),
        }
    }
}

/// Writes `journal` if the record is still at `generation`; `false` when
/// another write came first.
fn put(
    store: &dyn Store,
    name: &str,
    journal: &Journal,
    generation: u64,
) -> Result<bool, StoreError> {
    let value = serde_json::to_vec(journal).expect("a journal serializes");
    match store.put(&journal_key(name), &value, generation) {
        Ok(_) => Ok(true),
        Err(StoreError::Conflict(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

impl Journal {
    /// Turns the record into the `down` of the next seq.
    fn down(&mut self) {
        self.result.seq += 1;
        self.result.status = Status::Converging;
        self.result.error = None;
        self.result.phases.clear();
        self.op = Op::Down;
    }

    /// Past its `expires_at`, terminal, not destroyed, and its create has not
    /// had its automatic `down` yet. A converging staging waits until it is
    /// terminal.
    fn expired_at(&self, now: Duration) -> bool {
        now >= self.expires
            && !self.expired
            && matches!(self.result.status, Status::Ready | Status::Failed)
    }
}

fn secs(d: Duration) -> u64 {
    d.as_secs()
}

fn millis(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// What `serve` does: admit commands and read the records.
pub struct Ops {
    pub config: Arc<Config>,
    pub store: Arc<dyn Store>,
    pub github: Arc<dyn GitHub>,
    pub executor: Arc<dyn Executor>,
    pub clock: Arc<dyn Clock>,
}

impl Ops {
    /// Resolves every ref to a SHA once, records the staging (seq 1, or the
    /// next seq of a destroyed one) and starts its one execution. A refusal
    /// writes nothing and starts nothing.
    pub async fn create(
        &self,
        name: &str,
        overrides: &BTreeMap<String, String>,
    ) -> Result<Handle, OpError> {
        if !valid_name(name) {
            return Err(err(
                "invalid_name",
                format!("{name:?} is not [a-z][a-z0-9-]*, 2-29 characters"),
            ));
        }
        if let Some(svc) = overrides
            .keys()
            .find(|svc| !self.config.services.contains_key(*svc))
        {
            return Err(err(
                "unknown_service",
                format!("no service {svc} in the config"),
            ));
        }
        let exists = || err("already_exists", format!("staging {name} exists"));
        let (generation, seq) = match read(&*self.store, name)? {
            None => (0, 1),
            Some((g, j)) if j.result.status == Status::Destroyed => (g, j.result.seq + 1),
            Some(_) => return Err(exists()),
        };

        let started = self.clock.now();
        let mut composition = BTreeMap::new();
        for (svc, service) in &self.config.services {
            let requested = match overrides.get(svc) {
                Some(reference) => reference.clone(),
                None => self.default_branch(&service.repo).await?,
            };
            let sha = self.resolve(&service.repo, &requested).await?;
            composition.insert(svc.clone(), Pinned { requested, sha });
        }
        let stack = &self.config.stack;
        let branch = self.default_branch(&stack.repo).await?;
        let stack = StackPin {
            repo: stack.repo.clone(),
            path: stack.path.clone(),
            sha: self.resolve(&stack.repo, &branch).await?,
        };

        let created = self.clock.now();
        let expires = created + self.config.limits.ttl;
        let journal = Journal {
            result: ResultBlock {
                version: RESULT_VERSION.into(),
                name: name.into(),
                seq,
                status: Status::Converging,
                composition,
                urls: BTreeMap::new(),
                phases: BTreeMap::from([("resolve".into(), secs(created - started))]),
                error: None,
                expires_at: rfc3339(expires),
            },
            op: Op::Up,
            stack,
            expires,
            expired: false,
            applied: None,
        };
        if !put(&*self.store, name, &journal, generation)? {
            return Err(exists());
        }
        let step = || "resolve".to_owned();
        events::append(
            &*self.store,
            name,
            seq,
            &[
                Event {
                    at: rfc3339(started),
                    what: What::Started {
                        step: step(),
                        job: None,
                    },
                },
                Event {
                    at: rfc3339(created),
                    what: What::Ended {
                        step: step(),
                        job: None,
                        duration_ms: millis(created - started),
                        links: Vec::new(),
                    },
                },
            ],
        )?;
        self.start(name, seq).await?;
        Ok(Handle {
            name: name.into(),
            seq,
        })
    }

    /// One start, no retry: a launch that fails ends the seq at `start`.
    /// Its attempt is a `start` step in the events log only when it fails:
    /// a started execution logs its own steps.
    async fn start(&self, name: &str, seq: u64) -> Result<(), OpError> {
        let started = self.clock.now();
        if let Err(e) = self.executor.start(name, seq).await {
            let ended = self.clock.now();
            let step = || "start".to_owned();
            events::append(
                &*self.store,
                name,
                seq,
                &[
                    Event {
                        at: rfc3339(started),
                        what: What::Started {
                            step: step(),
                            job: None,
                        },
                    },
                    Event {
                        at: rfc3339(ended),
                        what: What::Ended {
                            step: step(),
                            job: None,
                            duration_ms: millis(ended - started),
                            links: Vec::new(),
                        },
                    },
                ],
            )?;
            let error = StagingError {
                step: "start".into(),
                message: format!("{e:#}"),
                excerpt: String::new(),
                links: Vec::new(),
            };
            fail(&*self.store, &*self.clock, name, seq, error)?;
        }
        Ok(())
    }

    /// Admits a `down` at the next seq of a ready or failed staging and starts
    /// its execution. A converging staging is refused (`busy`) and a destroyed
    /// one answered as it is; neither writes nor starts anything.
    pub async fn destroy(&self, name: &str) -> Result<DestroyHandle, OpError> {
        loop {
            let Some((generation, mut journal)) = read(&*self.store, name)? else {
                return Err(err("not_found", format!("no staging {name}")));
            };
            let handle = |journal: &Journal| DestroyHandle {
                name: name.into(),
                seq: journal.result.seq,
                status: journal.result.status,
            };
            match journal.result.status {
                Status::Converging => {
                    return Err(err(
                        "busy",
                        format!(
                            "staging {name} seq {} is converging; destroy it once it is ready or failed",
                            journal.result.seq
                        ),
                    ));
                }
                Status::Destroyed => return Ok(handle(&journal)),
                Status::Ready | Status::Failed => {}
            }
            journal.down();
            if put(&*self.store, name, &journal, generation)? {
                self.start(name, journal.result.seq).await?;
                return Ok(handle(&journal));
            }
        }
    }

    /// The live stagings: every one not destroyed.
    pub fn list(&self) -> Result<Vec<Live>, OpError> {
        let mut live = Vec::new();
        for key in self.store.list(JOURNALS)? {
            let Some((_, journal)) = read(&*self.store, &key[JOURNALS.len()..])? else {
                continue;
            };
            let r = journal.result;
            if r.status != Status::Destroyed {
                live.push(Live {
                    name: r.name,
                    seq: r.seq,
                    status: r.status,
                    expires_at: r.expires_at,
                });
            }
        }
        Ok(live)
    }

    /// The expiry check `serve` runs (PRD §7.5): every `limits.expiry_interval`
    /// on the clock, one automatic `down` per create past its `expires_at`.
    pub async fn expire_periodically(&self) {
        loop {
            self.clock.sleep(self.config.limits.expiry_interval).await;
            if let Err(e) = self.expire().await {
                eprintln!("expiry check: {e}");
            }
        }
    }

    async fn expire(&self) -> Result<(), OpError> {
        let now = self.clock.now();
        let mut due = Vec::new();
        for key in self.store.list(JOURNALS)? {
            let name = &key[JOURNALS.len()..];
            if let Some((generation, journal)) = read(&*self.store, name)?
                && journal.expired_at(now)
            {
                due.push((name.to_owned(), generation, journal));
            }
        }
        for (name, mut generation, mut journal) in due {
            // The write is conditional on the generation read: on a conflict
            // the record is read and judged again, never destroyed by name.
            while journal.expired_at(now) {
                journal.expired = true;
                journal.down();
                if put(&*self.store, &name, &journal, generation)? {
                    self.start(&name, journal.result.seq).await?;
                    break;
                }
                let Some(again) = read(&*self.store, &name)? else {
                    break;
                };
                (generation, journal) = again;
            }
        }
        Ok(())
    }

    async fn default_branch(&self, repo: &str) -> Result<String, OpError> {
        self.github
            .default_branch(repo)
            .await
            .map_err(|e| err("github", format!("{repo}: {e:#}")))
    }

    async fn resolve(&self, repo: &str, reference: &str) -> Result<String, OpError> {
        match self.github.resolve(repo, reference).await {
            Ok(Some(sha)) => Ok(sha),
            Ok(None) => Err(err(
                "unresolved_ref",
                format!("{reference} is no branch or commit of {repo}"),
            )),
            Err(e) => Err(err("github", format!("{repo}@{reference}: {e:#}"))),
        }
    }

    /// The result block of the staging's latest seq.
    pub fn get(&self, name: &str) -> Result<ResultBlock, OpError> {
        match read(&*self.store, name)? {
            Some((_, journal)) => Ok(journal.result),
            None => Err(err("not_found", format!("no staging {name}"))),
        }
    }

    /// The events log of a seq of the staging, as far as its run has got.
    pub fn logs(&self, name: &str, seq: u64) -> Result<StagingLogs, OpError> {
        let Some((_, journal)) = read(&*self.store, name)? else {
            return Err(err("not_found", format!("no staging {name}")));
        };
        let last = journal.result.seq;
        if seq == 0 || seq > last {
            return Err(err(
                "not_found",
                format!("staging {name} has no seq {seq}; its seqs are 1 to {last}"),
            ));
        }
        let events = events::read(&*self.store, name, seq)?.map_or_else(Vec::new, |l| l.events);
        Ok(StagingLogs {
            name: name.into(),
            seq,
            events,
        })
    }

    /// The full output a link's path names (`/logs/<name>/<seq>/<id>`), or
    /// `None` for a path no record has.
    pub fn output(&self, name: &str, seq: &str, id: &str) -> Result<Option<Vec<u8>>, OpError> {
        let Some(key) = logs::key_of(name, seq, id) else {
            return Ok(None);
        };
        Ok(self.store.get(&key)?.map(|r| r.value))
    }

    /// The result block once the seq is terminal, or the current one when
    /// `timeout_seconds` pass on the clock.
    pub async fn wait(
        &self,
        name: &str,
        seq: u64,
        timeout_seconds: u64,
    ) -> Result<ResultBlock, OpError> {
        if timeout_seconds > MAX_WAIT_SECONDS {
            return Err(err(
                "invalid_timeout",
                format!("{timeout_seconds}s is above {MAX_WAIT_SECONDS}s"),
            ));
        }
        let deadline = self.clock.now() + Duration::from_secs(timeout_seconds);
        loop {
            let result = self
                .get(name)
                .ok()
                .filter(|result| result.seq == seq)
                .ok_or_else(|| err("not_found", format!("no staging {name} with seq {seq}")))?;
            let now = self.clock.now();
            if result.status.is_terminal() || now >= deadline {
                return Ok(result);
            }
            self.clock.sleep(POLL.min(deadline - now)).await;
        }
    }
}

/// Ends a seq as failed: the failure and the end of the run in its events
/// log, then the journal.
fn fail(
    store: &dyn Store,
    clock: &dyn Clock,
    name: &str,
    seq: u64,
    error: StagingError,
) -> Result<Journal, StoreError> {
    let at = rfc3339(clock.now());
    events::append(
        store,
        name,
        seq,
        &[
            Event {
                at: at.clone(),
                what: What::Failed(error.clone()),
            },
            Event {
                at,
                what: What::Finished {
                    status: Status::Failed,
                },
            },
        ],
    )?;
    update(store, name, |journal| {
        journal.result.status = Status::Failed;
        journal.result.error = Some(error.clone());
    })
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
    pub config: Arc<Config>,
    pub store: Arc<dyn Store>,
    pub github: Arc<dyn GitHub>,
    pub builder: Arc<dyn Builder>,
    pub iac: Arc<dyn IacRunner>,
    pub jobs: Arc<dyn Jobs>,
    pub remnants: Arc<dyn Remnants>,
    pub prober: Arc<dyn Prober>,
    pub clock: Arc<dyn Clock>,
    /// Scratch space for the fetched sources: `<work>/<name>/<seq>/`.
    pub work: PathBuf,
}

impl Converge {
    pub async fn run(&self, name: &str, seq: u64) -> anyhow::Result<ResultBlock> {
        let Some((_, journal)) = read(&*self.store, name)? else {
            anyhow::bail!("no staging {name}");
        };
        if journal.result.seq != seq || journal.result.status.is_terminal() {
            anyhow::bail!(
                "staging {name} seq {seq} is not converging (seq {}, {:?})",
                journal.result.seq,
                journal.result.status
            );
        }
        let run = Run {
            c: self,
            work: self.work.join(name).join(seq.to_string()),
            journal,
            links: Mutex::default(),
            firsts: Mutex::default(),
        };
        let outcome = match run.journal.op {
            Op::Up => run.up().await.map(|()| Status::Ready),
            Op::Down => run
                .step("destroy", None, run.destroy())
                .await
                .map(|()| Status::Destroyed),
        };
        let journal = match outcome {
            Ok(status) => {
                run.event(What::Finished { status })?;
                update(&*self.store, name, |j| {
                    j.result.status = status;
                    if status == Status::Destroyed {
                        j.result.urls.clear();
                    }
                })?
            }
            Err(error) => fail(&*self.store, &*self.clock, name, seq, error)?,
        };
        Ok(journal.result)
    }
}

/// One run of a seq: the journal it started from and what its steps share.
struct Run<'a> {
    c: &'a Converge,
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
        let links = std::mem::take(&mut *self.links.lock().unwrap());
        let recorded = update(&*self.c.store, self.name(), |j| {
            j.result.phases.insert(step.into(), secs(now - first));
        })
        .and_then(|_| {
            self.event(What::Ended {
                step: step.into(),
                job,
                duration_ms: millis(now - started),
                links,
            })
        });
        match (outcome, recorded) {
            (Err(failure), _) => Err(failure),
            (Ok(_), Err(e)) => Err(self.failure(step, &e.into())),
            (Ok(value), Ok(())) => Ok(value),
        }
    }

    async fn up(&self) -> Result<(), StagingError> {
        let images = self.step("build", None, self.build()).await?;
        let output = self.step("apply", None, self.apply(images)).await?;
        for job in &output.migrate {
            self.step("migrate", Some(job), self.migrate(job)).await?;
        }
        self.step("probe", None, self.probe_all(&output.probes))
            .await
    }

    async fn fetch(&self, repo: &str, sha: &str, dest: &Path) -> anyhow::Result<()> {
        if dest.exists() {
            std::fs::remove_dir_all(dest)?;
        }
        std::fs::create_dir_all(dest)?;
        self.c.github.fetch(repo, sha, dest).await
    }

    async fn build(&self) -> anyhow::Result<BTreeMap<String, String>> {
        let journal = &self.journal;
        let mut images = BTreeMap::new();
        for (svc, pinned) in &journal.result.composition {
            let service = self
                .c
                .config
                .services
                .get(svc)
                .ok_or_else(|| anyhow::anyhow!("service {svc} is no longer in the config"))?;
            let context = self.work.join("src").join(svc);
            self.fetch(&service.repo, &pinned.sha, &context).await?;
            let request = BuildRequest {
                name: journal.result.name.clone(),
                seq: journal.result.seq,
                service: svc.clone(),
                context,
                dockerfile: service.build.dockerfile.clone(),
                args: BTreeMap::new(),
            };
            let built = self.c.builder.build(&request).await?;
            self.keep(&built.output)?;
            images.insert(svc.clone(), built.value);
        }
        Ok(images)
    }

    /// Applies the stack and records its URLs, which stay when a later step
    /// fails.
    async fn apply(&self, images: BTreeMap<String, String>) -> anyhow::Result<StackOutput> {
        let journal = &self.journal;
        let stack = &journal.stack;
        let root = self.work.join("stack");
        self.fetch(&stack.repo, &stack.sha, &root).await?;
        let refs = journal
            .result
            .composition
            .iter()
            .map(|(svc, pinned)| (svc.clone(), pinned.sha.clone()))
            .collect();
        let request = ApplyRequest {
            dir: root.join(&stack.path),
            inputs: StackInputs {
                name: journal.result.name.clone(),
                images,
                assets: BTreeMap::new(),
                refs,
            },
            env: self.c.config.env.clone(),
        };
        let applied = AppliedFrom {
            stack: stack.clone(),
            inputs: request.inputs.clone(),
            env: request.env.clone(),
        };
        // Recorded before the apply runs, so that a partly applied staging
        // can be destroyed.
        update(&*self.c.store, self.name(), |j| {
            j.applied = Some(applied.clone());
        })?;
        let applied = self.c.iac.apply(&request).await?;
        self.keep(&applied.output)?;
        let output = applied.value;
        update(&*self.c.store, self.name(), |j| {
            j.result.urls = output.urls.clone();
        })?;
        Ok(output)
    }

    async fn migrate(&self, job: &str) -> anyhow::Result<()> {
        let run = self.c.jobs.run(self.name(), job).await?;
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
                        attempts.push_str(&format!(
                            "{at} GET {}: status {}\n{}\n",
                            probe.url, r.status, r.body
                        ));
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
            attempts.push_str(&format!("{at} GET {}: {last}\n", probe.url));
            if !body.is_empty() {
                attempts.push_str(&body);
                attempts.push('\n');
            }
            let now = clock.now();
            if now < deadline {
                clock.sleep(POLL.min(deadline - now)).await;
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

    /// Destroys what the staging was applied from (the stack at its recorded
    /// SHA, with the recorded inputs), then verifies that its state holds no
    /// resource and that no container labelled for it remains. Only then it
    /// removes its working directories, sources and state. The run history
    /// (events and full outputs) stays.
    async fn destroy(&self) -> anyhow::Result<()> {
        let journal = &self.journal;
        let name = self.name();
        let iac = &self.c.iac;
        // The IaC destroy runs only for what its state manages: an apply that
        // failed before writing state (at init, say) left nothing to destroy,
        // and a destroy would fail the same way.
        let (mut output, mut attempt) = (None, None);
        if let Some(applied) = &journal.applied
            && !iac.state(name).await?.is_empty()
        {
            let root = self.work.join("stack");
            let request = ApplyRequest {
                dir: root.join(&applied.stack.path),
                inputs: applied.inputs.clone(),
                env: applied.env.clone(),
            };
            let run = async {
                self.fetch(&applied.stack.repo, &applied.stack.sha, &root)
                    .await?;
                iac.destroy(&request).await
            };
            // A failed attempt is reported with what remains after it.
            match run.await {
                Ok(o) => output = Some(o),
                Err(e) => {
                    output = e.downcast_ref::<ToolFailed>().map(|t| t.output.clone());
                    attempt = Some(format!("{e:#}"));
                }
            }
        }
        // Kept before the checks: a check that errors must not lose the
        // destroy's output, and a failure links this same record.
        let kept = output
            .as_deref()
            .or(attempt.as_deref())
            .map(|o| self.keep(o))
            .transpose()?;
        let mut remains = Vec::new();
        let state = iac.state(name).await?;
        if !state.is_empty() {
            remains.push(format!("in the IaC state: {}", state.join(", ")));
        }
        let containers = self.c.remnants.containers(name).await?;
        if !containers.is_empty() {
            remains.push(format!(
                "containers labelled sandcastle={name}: {}",
                containers.join(", ")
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
        match std::fs::remove_dir_all(self.c.work.join(name)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }
}
