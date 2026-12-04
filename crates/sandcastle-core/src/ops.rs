//! The core operations (PRD §6.1) the surfaces call, and the converge run
//! (PRD §7.3) of one staging, in the part this milestone needs.

use std::{collections::BTreeMap, fmt, path::PathBuf, sync::Arc, time::Duration};

use crate::{
    clock::Clock,
    config::Config,
    providers::{
        ApplyRequest, BuildRequest, Builder, Executor, GitHub, IacRunner, Probe, Prober, Remnants,
        StackInputs,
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
        self.start(name, seq).await?;
        Ok(Handle {
            name: name.into(),
            seq,
        })
    }

    /// One start, no retry: a launch that fails ends the seq at `start`.
    async fn start(&self, name: &str, seq: u64) -> Result<(), OpError> {
        if let Err(e) = self.executor.start(name, seq).await {
            fail(&*self.store, name, "start", &e)?;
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

fn fail(
    store: &dyn Store,
    name: &str,
    step: &str,
    error: &anyhow::Error,
) -> Result<Journal, StoreError> {
    update(store, name, |journal| {
        journal.result.status = Status::Failed;
        journal.result.error = Some(StagingError {
            step: step.into(),
            message: format!("{error:#}"),
        });
    })
}

/// What one `converge` execution does for a staging: build, apply, probe,
/// record the terminal status. It never resolves a ref: it works from the
/// SHAs recorded at admission.
pub struct Converge {
    pub config: Arc<Config>,
    pub store: Arc<dyn Store>,
    pub github: Arc<dyn GitHub>,
    pub builder: Arc<dyn Builder>,
    pub iac: Arc<dyn IacRunner>,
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
        let work = self.work.join(name).join(seq.to_string());
        let outcome = match journal.op {
            Op::Up => self
                .steps(&journal, &work)
                .await
                .map(|urls| (Status::Ready, urls)),
            Op::Down => self
                .phase(name, "destroy", self.destroy(&journal, &work))
                .await
                .map(|()| (Status::Destroyed, BTreeMap::new())),
        };
        let result = match outcome {
            Ok((status, urls)) => update(&*self.store, name, |j| {
                j.result.status = status;
                j.result.urls = urls.clone();
            })?,
            Err((step, e)) => fail(&*self.store, name, step, &e)?,
        };
        Ok(result.result)
    }

    /// Destroys what the staging was applied from (the stack at its recorded
    /// SHA, with the recorded inputs), then verifies that its state holds no
    /// resource and that no container labelled for it remains. Only then it
    /// removes its working directories, sources and state.
    async fn destroy(&self, journal: &Journal, work: &std::path::Path) -> anyhow::Result<()> {
        let name = &journal.result.name;
        // The IaC destroy runs only for what its state manages: an apply that
        // failed before writing state (at init, say) left nothing to destroy,
        // and a destroy would fail the same way.
        let mut attempt = None;
        if let Some(applied) = &journal.applied
            && !self.iac.state(name).await?.is_empty()
        {
            let root = work.join("stack");
            let request = ApplyRequest {
                dir: root.join(&applied.stack.path),
                inputs: applied.inputs.clone(),
                env: applied.env.clone(),
            };
            let run = async {
                self.fetch(&applied.stack.repo, &applied.stack.sha, &root)
                    .await?;
                self.iac.destroy(&request).await
            };
            // A failed attempt is reported with what remains after it.
            attempt = run.await.err();
        }
        let mut remains = Vec::new();
        let state = self.iac.state(name).await?;
        if !state.is_empty() {
            remains.push(format!("in the IaC state: {}", state.join(", ")));
        }
        let containers = self.remnants.containers(name).await?;
        if !containers.is_empty() {
            remains.push(format!(
                "containers labelled sandcastle={name}: {}",
                containers.join(", ")
            ));
        }
        // Both checks decide: an attempt that failed yet left nothing
        // behind still destroyed the staging.
        if !remains.is_empty() {
            let failed = attempt.map_or(String::new(), |e| {
                format!("; the IaC destroy failed: {e:#}")
            });
            anyhow::bail!(
                "{name} is not destroyed; remaining {}{failed}",
                remains.join("; ")
            );
        }
        self.iac.remove_state(name).await?;
        match std::fs::remove_dir_all(self.work.join(name)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    async fn steps(
        &self,
        journal: &Journal,
        work: &std::path::Path,
    ) -> Result<BTreeMap<String, String>, (&'static str, anyhow::Error)> {
        let name = &journal.result.name;
        let images = self.phase(name, "build", self.build(journal, work)).await?;
        let output = self
            .phase(name, "apply", self.apply(journal, work, images))
            .await?;
        self.phase(name, "probe", self.probe_all(&output.probes))
            .await?;
        Ok(output.urls)
    }

    /// Runs one phase and records how long it took; its error carries the step.
    async fn phase<T>(
        &self,
        name: &str,
        step: &'static str,
        run: impl Future<Output = anyhow::Result<T>>,
    ) -> Result<T, (&'static str, anyhow::Error)> {
        let started = self.clock.now();
        let outcome = run.await;
        let took = secs(self.clock.now() - started);
        update(&*self.store, name, |j| {
            j.result.phases.insert(step.into(), took);
        })
        .map_err(|e| (step, e.into()))?;
        outcome.map_err(|e| (step, e))
    }

    async fn fetch(&self, repo: &str, sha: &str, dest: &std::path::Path) -> anyhow::Result<()> {
        if dest.exists() {
            std::fs::remove_dir_all(dest)?;
        }
        std::fs::create_dir_all(dest)?;
        self.github.fetch(repo, sha, dest).await
    }

    async fn build(
        &self,
        journal: &Journal,
        work: &std::path::Path,
    ) -> anyhow::Result<BTreeMap<String, String>> {
        let mut images = BTreeMap::new();
        for (svc, pinned) in &journal.result.composition {
            let service = self
                .config
                .services
                .get(svc)
                .ok_or_else(|| anyhow::anyhow!("service {svc} is no longer in the config"))?;
            let context = work.join("src").join(svc);
            self.fetch(&service.repo, &pinned.sha, &context).await?;
            let request = BuildRequest {
                name: journal.result.name.clone(),
                seq: journal.result.seq,
                service: svc.clone(),
                context,
                dockerfile: service.build.dockerfile.clone(),
                args: BTreeMap::new(),
            };
            images.insert(svc.clone(), self.builder.build(&request).await?);
        }
        Ok(images)
    }

    async fn apply(
        &self,
        journal: &Journal,
        work: &std::path::Path,
        images: BTreeMap<String, String>,
    ) -> anyhow::Result<crate::providers::StackOutput> {
        let stack = &journal.stack;
        let root = work.join("stack");
        self.fetch(&stack.repo, &stack.sha, &root).await?;
        let dir = root.join(&stack.path);
        let refs = journal
            .result
            .composition
            .iter()
            .map(|(svc, pinned)| (svc.clone(), pinned.sha.clone()))
            .collect();
        let request = ApplyRequest {
            dir,
            inputs: StackInputs {
                name: journal.result.name.clone(),
                images,
                assets: BTreeMap::new(),
                refs,
            },
            env: self.config.env.clone(),
        };
        let applied = AppliedFrom {
            stack: stack.clone(),
            inputs: request.inputs.clone(),
            env: request.env.clone(),
        };
        // Recorded before the apply runs, so that a partly applied staging
        // can be destroyed.
        update(&*self.store, &journal.result.name, |j| {
            j.applied = Some(applied.clone());
        })?;
        self.iac.apply(&request).await
    }

    async fn probe_all(&self, probes: &[Probe]) -> anyhow::Result<()> {
        for probe in probes {
            self.probe(probe).await?;
        }
        Ok(())
    }

    /// Tries the probe until its condition holds or its timeout passes. Each
    /// attempt is bounded on the clock too, so a pending request cannot carry
    /// the probe past its deadline.
    async fn probe(&self, probe: &Probe) -> anyhow::Result<()> {
        let deadline = self.clock.now() + probe.timeout;
        loop {
            let bound = PROBE_ATTEMPT.min(deadline.saturating_sub(self.clock.now()));
            let attempt = tokio::select! {
                biased;
                () = self.clock.sleep(bound) => None,
                answer = self.prober.get(&probe.url) => Some(answer),
            };
            let last = match attempt {
                None => format!("no answer within {}s", bound.as_secs()),
                Some(Ok(r)) if !probe.status.contains(&r.status) => format!("status {}", r.status),
                Some(Ok(r)) => match &probe.contains {
                    Some(needle) if !r.body.contains(needle.as_str()) => {
                        format!("status {}, body without {needle:?}", r.status)
                    }
                    // an answer that arrives at or after the deadline is too late
                    _ if self.clock.now() < deadline => return Ok(()),
                    _ => "a matching answer after the deadline".into(),
                },
                Some(Err(e)) => format!("{e:#}"),
            };
            let now = self.clock.now();
            if now < deadline {
                self.clock.sleep(POLL.min(deadline - now)).await;
            }
            // at the deadline the last attempt's failure stands: no new attempt could still count
            if self.clock.now() >= deadline {
                anyhow::bail!(
                    "{} did not answer {:?}{} within {}s; last: {last}",
                    probe.url,
                    probe.status,
                    probe
                        .contains
                        .as_ref()
                        .map_or(String::new(), |c| format!(" containing {c:?}")),
                    probe.timeout.as_secs()
                );
            }
        }
    }
}
