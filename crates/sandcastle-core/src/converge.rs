//! One converge execution for one staging (PRD §7.3, steps of this
//! milestone): build (through the build index; an `assets` output is pushed
//! to the Registry) → pull the assets → bundle → apply → migrate (the
//! stack's jobs, in order) → probe for `up`; destroy (from the bundle, its
//! assets pulled again) → verify → clean up for `down`. Each seq's run
//! appends its events to the Store, and keeps the whole output of a tool
//! that failed there, linked from its failure ([`crate::events`]).
//! It holds the staging's lease, re-reads the journal between steps and
//! restarts from the top on a newer desired seq; the latest command wins.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use sandcastle_github::GitHub;
use sandcastle_iac::Tofu;
use sandcastle_iac::release::{Resolved, TOFU};
use serde_json::{Value, json};

use crate::build::{self, Index};
use crate::bundle::{self, Iac, Meta};
use crate::config::{Config, Output};
use crate::events;
use crate::fault;
use crate::model::{Bundles, Desired, Failure, Handle, Journal, Observed, Op, ResultBlock, Status};
use crate::ops;
use crate::provider::{
    BuildFailure, BuildRequest, Builder, Conflict, Executor, Inventory, Jobs, Registry,
    StateBackend, Store,
};

const PROBE_DEADLINE: Duration = Duration::from_secs(120);
/// The lines of a migration job's output, or of a probe's last answer, a
/// failure's excerpt keeps.
const EXCERPT_LINES: usize = 20;

pub struct Converge<'a> {
    pub store: &'a dyn Store,
    pub executor: &'a dyn Executor,
    pub builder: &'a dyn Builder,
    pub state: &'a dyn StateBackend,
    pub inventory: &'a dyn Inventory,
    pub config: &'a Config,
    pub github: &'a GitHub,
    /// The default binary.
    pub tofu: &'a Tofu,
    /// The `iac` of the config now (read where an up command is applied, so
    /// a carry-on to a newer seq reads it again), or its error.
    pub iac: &'a dyn Fn() -> Result<Option<Iac>>,
    /// The instance's release source (base URL) now, looked up at each use.
    pub iac_releases: &'a dyn Fn() -> String,
    /// The instance's OCI registry of asset artifacts (PRD §8), used only
    /// by a step that pushes or pulls one.
    pub registry: &'a dyn Registry,
    /// The migration jobs the stack creates inside a staging.
    pub jobs: &'a dyn Jobs,
    /// The IaC cache: `<version>/` per verified release.
    pub iac_cache: PathBuf,
    /// Scratch space: `<work>/<name>` holds a staging's checkouts and the
    /// directory its stack is applied from.
    pub work: PathBuf,
    /// Where build logs go.
    pub logs: PathBuf,
}

fn fail(step: &str, message: impl ToString, excerpt: Option<String>) -> Failure {
    Failure {
        step: step.into(),
        message: message.to_string(),
        excerpt,
        links: None,
    }
}

/// Why a run ended before recording its terminal status.
enum Stop {
    Failed(Failure),
    /// It cannot go on without a person; a new command can address the cause.
    NeedsAttention(Failure),
    /// A newer seq is desired: the run is abandoned after its current step.
    Superseded,
}

impl From<Failure> for Stop {
    fn from(failure: Failure) -> Stop {
        Stop::Failed(failure)
    }
}

/// Takes the lease reserved for `me` (re-entrant) while the desired seq has
/// no terminal status yet, counting this execution as a start of the desired
/// seq unless it was counted for that seq (by its launcher, or before); the
/// journal then. `None`:
/// the lease is not `me`'s (its reservation was replaced, or it never was),
/// or nothing is left to do (the lease is then released).
pub(crate) fn take(store: &dyn Store, name: &str, me: &str) -> Result<Option<Journal>> {
    let journal = ops::update(store, name, |current| {
        let Some(mut journal) =
            current.filter(|j| j.lease.as_ref().is_some_and(|l| l.execution == me))
        else {
            return Ok(None);
        };
        if !journal.needs_work() {
            journal.lease = None;
        } else {
            crate::reconcile::count(&mut journal);
        }
        Ok(Some(journal))
    })?;
    Ok(journal.filter(|j| j.lease.is_some()))
}

/// Writes `block` as observed, with the running step, while its seq is still
/// desired and `me` holds the lease; `finished` also releases the lease in
/// the same write. False when a newer seq replaced it or the lease is lost.
pub(crate) fn record(
    store: &dyn Store,
    me: &str,
    block: &ResultBlock,
    step: Option<&str>,
    finished: bool,
) -> Result<bool> {
    let written = ops::update(store, &block.name, |current| {
        Ok(current
            .filter(|journal| {
                journal.desired.seq == block.seq
                    && journal.lease.as_ref().is_some_and(|l| l.execution == me)
            })
            .map(|journal| Journal {
                observed: Observed {
                    result: ResultBlock {
                        expires_at: expires_at(block.status, &journal),
                        ..block.clone()
                    },
                    step: step.map(String::from),
                    starts: journal.observed.starts,
                },
                lease: if finished {
                    None
                } else {
                    journal.lease.clone()
                },
                // A destroyed staging has no bundle left to name, and no
                // expiry; the life it ended has no logs from now on.
                bundles: match block.status {
                    Status::Destroyed => None,
                    _ => journal.bundles.clone(),
                },
                expires_at: expires_at(block.status, &journal),
                jobs: match block.status {
                    Status::Destroyed => Vec::new(),
                    _ => journal.jobs.clone(),
                },
                destroyed_seq: match block.status {
                    Status::Destroyed => Some(block.seq),
                    _ => journal.destroyed_seq,
                },
                settles: match block.status.is_terminal() {
                    true => Some(block.seq),
                    false => journal.settles,
                },
                ..journal
            }))
    })?;
    Ok(written.is_some())
}

/// The journal's expiry, kept unless the staging is now destroyed.
fn expires_at(status: Status, journal: &Journal) -> Option<String> {
    match status {
        Status::Destroyed => None,
        _ => journal.expires_at.clone(),
    }
}

/// Changes the journal's bundle names while `me` holds the lease, whatever
/// seq is desired (what is applied must be named); false if it does not.
fn set_bundles(
    store: &dyn Store,
    me: &str,
    name: &str,
    change: impl Fn(&mut Bundles),
) -> Result<bool> {
    let written = ops::update(store, name, |current| {
        Ok(current
            .filter(|journal| journal.lease.as_ref().is_some_and(|l| l.execution == me))
            .map(|mut journal| {
                change(journal.bundles.get_or_insert_with(Bundles::default));
                journal
            }))
    })?;
    Ok(written.is_some())
}

impl Converge<'_> {
    /// Runs as execution `me`, whose start was reserved in the journal.
    pub fn run(&self, name: &str, me: &str) -> Result<()> {
        let mut purged = false;
        loop {
            let Some(journal) = take(self.store, name, me)? else {
                eprintln!("converge {name}: the lease is not {me}'s, or nothing is left to do");
                return Ok(());
            };
            // Finishes the removal of the logs of an ended life cut short.
            if !purged {
                events::purge(self.store, name, journal.life_ended())?;
                purged = true;
            }
            // The result this run replaces keeps its terminal events.
            events::settle(self.store, &journal)?;
            let desired = journal.desired.clone();
            let handle = Handle {
                name: name.into(),
                seq: desired.seq,
            };
            eprintln!(
                "converge {name}: seq {} start {}",
                desired.seq, journal.observed.starts
            );
            let mut block = journal.observed.result.clone();
            // Named again once this command's IaC runs (result `iac`).
            block.iac = None;
            self.event(
                &block,
                "start",
                json!({ "start": journal.observed.starts, "execution": me, "op": desired.op }),
            );
            let outcome = match desired.op {
                Op::Up => self.up(name, me, &desired, &journal.jobs, &mut block),
                Op::Down => self.down(name, me, &mut block),
            };
            let failure = match outcome {
                Err(Stop::Failed(failure)) => Some((Status::Failed, failure)),
                Err(Stop::NeedsAttention(failure)) => Some((Status::NeedsAttention, failure)),
                _ => None,
            };
            if let Some((status, mut failure)) = failure {
                failure.excerpt = failure.excerpt.as_deref().map(events::bounded);
                // A caller cannot use a local path: its links lead to the logs.
                failure.message = crate::model::without_paths(&failure.message);
                self.event(&block, "failed", serde_json::to_value(&failure)?);
                block.status = status;
                block.error = Some(failure);
            }
            let receipt = desired.receipt.as_deref().unwrap_or_default();
            if block.status.is_terminal() && record(self.store, me, &block, None, true)? {
                if block.status != Status::Destroyed {
                    // Once, also when a reconciler pass settled it first.
                    fault::point("finished", None);
                    if let Some(journal) = ops::load(self.store, name)?
                        && let Err(e) = events::settle(self.store, &journal)
                    {
                        eprintln!("converge {name}: cannot append the event finished: {e:#}");
                    }
                    return ops::mark_done(self.store, receipt, &handle);
                }
                ops::mark_done(self.store, receipt, &handle)?;
                // The life is ended: its seqs have no logs from now on (a
                // removal cut short is finished by the next execution or pass).
                fault::point("purge", None);
                return events::purge(self.store, name, block.seq);
            }
            let now = ops::load(self.store, name)?.context("the journal vanished")?;
            if now.desired.seq > desired.seq {
                eprintln!("converge {name}: seq {} was superseded", desired.seq);
                self.event(&block, "superseded", json!({ "by": now.desired.seq }));
                ops::mark_superseded(self.store, receipt, &handle, desired.seq + 1)?;
            }
        }
    }

    /// Records that `step` runs (unless a newer seq is desired), runs it and
    /// notes its duration.
    fn step<T, E: Into<Stop>>(
        &self,
        me: &str,
        block: &mut ResultBlock,
        step: &str,
        body: impl FnOnce(&mut ResultBlock) -> Result<T, E>,
    ) -> Result<T, Stop> {
        match record(self.store, me, block, Some(step), false) {
            Ok(true) => {}
            Ok(false) => return Err(Stop::Superseded),
            Err(e) => return Err(fail(step, format!("cannot record progress: {e:#}"), None).into()),
        }
        self.event(block, "step-started", json!({ "step": step }));
        let started = Instant::now();
        let outcome = body(block);
        let seconds = (started.elapsed().as_secs_f64() * 10.0).round() / 10.0;
        block.phases.insert(step.into(), Some(seconds));
        let result = if outcome.is_ok() { "ok" } else { "failed" };
        self.event(
            block,
            "step-finished",
            json!({ "step": step, "seconds": seconds, "outcome": result }),
        );
        outcome.map_err(Into::into)
    }

    /// Appends an event to the seq of `block`; a failure to is logged, not
    /// fatal (the run itself goes on).
    fn event(&self, block: &ResultBlock, kind: &str, fields: Value) {
        if let Err(e) = events::append(self.store, &block.name, block.seq, kind, fields) {
            eprintln!(
                "converge {}: seq {}: cannot append the event {kind}: {e:#}",
                block.name, block.seq
            );
        }
    }

    /// The failure of a tool at `step`, its whole `output` kept as the log
    /// `log` of the seq of `block` and linked.
    fn tool_failure(
        &self,
        block: &ResultBlock,
        step: &str,
        log: &str,
        message: impl ToString,
        excerpt: Option<String>,
        output: &str,
    ) -> Failure {
        let mut failure = fail(step, message, excerpt);
        if output.is_empty() {
            return failure;
        }
        match events::put_log(self.store, &block.name, block.seq, log, output) {
            Ok(link) => failure.links = Some(vec![link]),
            Err(e) => eprintln!("converge {}: cannot keep the log {log}: {e:#}", block.name),
        }
        failure
    }

    fn staging_dir(&self, name: &str) -> PathBuf {
        self.work.join(name)
    }

    fn stack_dir(&self, name: &str) -> PathBuf {
        self.staging_dir(name)
            .join("infra")
            .join(&self.config.stack.path)
    }

    /// Where the service modules are laid out: `svc/` beside the stack.
    fn svc_dir(&self, name: &str) -> PathBuf {
        let stack = self.stack_dir(name);
        stack.parent().unwrap_or(&stack).join("svc")
    }

    /// Builds what the build index lacks, applies, runs the stack's
    /// migration jobs and probes the composition pinned at admission.
    /// `running`: the jobs of the stack last applied, which an execution
    /// killed may have left running: waited for before the apply.
    fn up(
        &self,
        name: &str,
        me: &str,
        desired: &Desired,
        running: &[String],
        block: &mut ResultBlock,
    ) -> Result<(), Stop> {
        let config = self.config;
        let refs: BTreeMap<String, String> = desired
            .composition
            .iter()
            .map(|(service, pin)| (service.clone(), pin.sha.clone().unwrap_or_default()))
            .collect();
        let stack_sha = desired.stack.clone().unwrap_or_default();

        let (images, assets) = self.step(me, block, "build", |block| {
            self.build(name, me, desired.seq, &refs, block)
        })?;

        let dir = self.stack_dir(name);
        let output = self.step(me, block, "apply", |block| -> Result<_, Failure> {
            let failed = |e: anyhow::Error| fail("apply", format!("{e:#}"), None);
            // A re-apply never replaces or stops a job that still runs.
            self.wait_running(block, "apply", name, running)?;
            let wanted = (self.iac)().map_err(failed)?;
            let run = self.resolve(name, "apply", wanted.as_ref())?;
            checkout(
                self.github,
                &config.stack.repo,
                &stack_sha,
                &self.staging_dir(name).join("infra"),
            )
            .map_err(|e| fail("apply", format!("stack: {e:#}"), None))?;
            self.lay_out_modules(name, &refs)
                .map_err(|e| fail("apply", format!("modules: {e:#}"), None))?;
            let paths =
                self.pull_assets("apply", &assets, &self.staging_dir(name).join("assets"))?;
            let (backend, settings) = self.state.backend(name).map_err(failed)?;
            let tfvars = json!({ "name": name, "images": images, "refs": refs });
            let prepare = |tfvars: &Value| {
                Tofu::prepare(&dir, &backend, &settings, tfvars)
                    .map_err(|e| fail("apply", format!("prepare the stack directory: {e}"), None))
            };
            // The bundle holds no local asset path: they are given after it.
            prepare(&tfvars)?;
            let digest = self
                .record_bundle(name, me, identity(&run), tfvars.clone(), assets.clone())
                .map_err(failed)?;
            if !paths.is_empty() {
                prepare(&with_assets(tfvars, paths))?;
            }
            let mut ran = false;
            let output = run.tofu.apply(&dir, &config.env, &mut ran);
            self.ran_with(block, &run, ran);
            let output = output.map_err(|f| {
                self.tool_failure(
                    block,
                    "apply",
                    "apply",
                    f.message,
                    Some(f.excerpt),
                    &f.output,
                )
            })?;
            set_bundles(self.store, me, name, |bundles| {
                if bundles.pending.as_deref() == Some(digest.as_str()) {
                    bundles.last_good = bundles.pending.take();
                }
            })
            .map_err(failed)?;
            Ok(output)
        })?;
        block.urls = serde_json::from_value(output["urls"].clone()).unwrap_or_default();

        let jobs: Vec<String> = match &output["migrate"] {
            Value::Null => Vec::new(),
            listed => serde_json::from_value(listed.clone()).map_err(|e| {
                fail(
                    "migrate",
                    format!("the stack's sandcastle.migrate is not a list of job names: {e}"),
                    None,
                )
            })?,
        };
        // Recorded before any job runs: what a later execution waits for.
        let recorded = ops::update(self.store, name, |current| {
            Ok(current
                .filter(|j| j.lease.as_ref().is_some_and(|l| l.execution == me))
                .filter(|j| j.jobs != jobs)
                .map(|j| Journal {
                    jobs: jobs.clone(),
                    ..j
                }))
        });
        if let Err(e) = recorded {
            return Err(fail("migrate", format!("cannot record the jobs: {e:#}"), None).into());
        }
        if !jobs.is_empty() {
            self.step(me, block, "migrate", |block| {
                self.migrate(name, &jobs, block)
            })?;
        }

        self.step(me, block, "probe", |block| -> Result<_, Failure> {
            fault::point("probe", None);
            for (n, probe) in output["probes"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
            {
                self.probe(block, n + 1, probe)?;
            }
            Ok(())
        })?;
        block.status = Status::Ready;
        Ok(())
    }

    /// Waits for every job of `jobs` found running (started by an execution
    /// that died, which the job outlives).
    fn wait_running(
        &self,
        block: &ResultBlock,
        step: &str,
        name: &str,
        jobs: &[String],
    ) -> Result<(), Failure> {
        for job in jobs {
            let failed = |e: anyhow::Error| fail(step, format!("migration job {job}: {e:#}"), None);
            if !self.jobs.running(name, job).map_err(failed)? {
                continue;
            }
            eprintln!("converge {name}: waiting for the migration job {job}, found running");
            self.event(block, "job-running", json!({ "job": job }));
            let exit = self.jobs.wait(name, job).map_err(failed)?;
            self.event(block, "job-waited", json!({ "job": job, "exit": exit }));
        }
        Ok(())
    }

    /// Runs the stack's migration jobs in order, each waited for, once none
    /// of them runs; the first that fails ends the step (the next ones do
    /// not run).
    fn migrate(&self, name: &str, jobs: &[String], block: &mut ResultBlock) -> Result<(), Failure> {
        self.wait_running(block, "migrate", name, jobs)?;
        for (n, job) in jobs.iter().enumerate() {
            let failed =
                |e: anyhow::Error| fail("migrate", format!("migration job {job}: {e:#}"), None);
            self.event(block, "job-started", json!({ "job": job }));
            self.jobs.start(name, job).map_err(failed)?;
            eprintln!("converge {name}: started the migration job {job}");
            fault::point("migrate", None);
            let exit = self.jobs.wait(name, job).map_err(failed)?;
            let log = self.jobs.log(name, job).map_err(failed)?;
            let outcome = if exit == 0 { "ok" } else { "failed" };
            self.event(
                block,
                "job-finished",
                json!({ "job": job, "exit": exit, "outcome": outcome }),
            );
            if exit != 0 {
                return Err(self.tool_failure(
                    block,
                    "migrate",
                    &format!("migrate-{}", n + 1),
                    format!("migration job {job} failed (exit {exit})"),
                    Some(sandcastle_iac::tail(&log, EXCERPT_LINES)),
                    &log,
                ));
            }
        }
        Ok(())
    }

    /// Polls one probe (`{url, status, contains, timeout}`) until it answers
    /// an accepted status with a body holding `contains` (when given), or
    /// the deadline passes: then it fails with the last status and the end
    /// of the last answer, its attempts and that answer kept as the log
    /// `probe-<n>`.
    fn probe(&self, block: &ResultBlock, n: usize, probe: &Value) -> Result<(), Failure> {
        let url = probe["url"].as_str().unwrap_or_default();
        let accepted: Vec<u16> =
            serde_json::from_value(probe["status"].clone()).unwrap_or(vec![200]);
        let contains = probe["contains"].as_str().filter(|c| !c.is_empty());
        let client = reqwest::blocking::Client::builder()
            .timeout(parse_timeout(&probe["timeout"]))
            .build()
            .map_err(|e| fail("probe", e, None))?;
        let deadline = Instant::now() + PROBE_DEADLINE;
        let mut attempts = String::new();
        loop {
            let (status, body, seen) = match client.get(url).send() {
                Ok(response) => {
                    let status = response.status().as_u16();
                    let body = response.text().unwrap_or_default();
                    (Some(status), body, format!("answered {status}"))
                }
                Err(e) => (None, String::new(), e.to_string()),
            };
            let healthy = status.is_some_and(|s| accepted.contains(&s))
                && contains.is_none_or(|c| body.contains(c));
            let lacks = match (status, contains) {
                (Some(_), Some(c)) if !body.contains(c) => format!(", lacking {c:?}"),
                _ => String::new(),
            };
            attempts.push_str(&format!(
                "{} GET {url}: {seen}{lacks}\n",
                ops::timestamp(chrono::Utc::now())
            ));
            if healthy {
                self.event(
                    block,
                    "probe",
                    json!({ "url": url, "outcome": "ok", "status": status }),
                );
                return Ok(());
            }
            if Instant::now() > deadline {
                self.event(
                    block,
                    "probe",
                    json!({ "url": url, "outcome": "failed", "status": status }),
                );
                let waited = match contains {
                    Some(c) => format!("a status in {accepted:?} with a body containing {c:?}"),
                    None => format!("a status in {accepted:?}"),
                };
                let message = match status {
                    Some(s) => {
                        format!("{url} never became healthy: last status {s}, waiting for {waited}")
                    }
                    None => format!("{url} never became healthy: {seen}, waiting for {waited}"),
                };
                let excerpt =
                    (!body.is_empty()).then(|| sandcastle_iac::tail(&body, EXCERPT_LINES));
                let last = match status {
                    Some(s) => format!("\nThe last answer (status {s}):\n{body}"),
                    None => format!("\nNo answer: {seen}\n"),
                };
                return Err(self.tool_failure(
                    block,
                    "probe",
                    &format!("probe-{n}"),
                    message,
                    excerpt,
                    &format!("{attempts}{last}"),
                ));
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    }

    /// The image of every `image` service and the artifact digest of every
    /// `assets` one: from the build index, or built (and pushed) under a
    /// claim; notes in `block.builds` what this seq built and reused.
    #[allow(clippy::type_complexity)]
    fn build(
        &self,
        name: &str,
        me: &str,
        seq: u64,
        refs: &BTreeMap<String, String>,
        block: &mut ResultBlock,
    ) -> Result<(BTreeMap<String, String>, BTreeMap<String, String>), Failure> {
        let version = self
            .builder
            .version()
            .map_err(|e| fail("build", format!("builder version: {e:#}"), None))?;
        let index = Index {
            store: self.store,
            executor: self.executor,
            logs: &self.logs,
            me,
            name,
            seq,
        };
        let src = self.staging_dir(name).join("src");
        let mut images = BTreeMap::new();
        let mut assets = BTreeMap::new();
        let mut builds = serde_json::Map::new();
        for (service, spec) in &self.config.services {
            let sha = &refs[service];
            let tree = self
                .github
                .tree(&spec.repo, sha)
                .map_err(|e| fail("build", format!("{service}: {e:#}"), None))?;
            let output = spec.build.output;
            let key = build::key(
                &tree,
                &spec.build.dockerfile,
                spec.build.target.as_deref(),
                output,
                &version,
            );
            let context = src.join(service);
            let export = (output == Output::Assets)
                .then(|| self.staging_dir(name).join("export").join(service));
            // A tag is never trusted: a hit's artifact is looked up by its digest.
            let gone = |digest: &str| match output {
                Output::Assets => self.registry.exists(digest).map(|exists| !exists),
                Output::Image => Ok(false),
            };
            let image = index
                .image(&key, gone, |attempt, log| {
                    let failed = |what: &str, e: anyhow::Error| BuildFailure {
                        message: format!("{what}: {e:#}"),
                        excerpt: String::new(),
                        output: String::new(),
                    };
                    checkout(self.github, &spec.repo, sha, &context)
                        .map_err(|e| failed("fetch the context", e))?;
                    if let Some(dir) = &export {
                        fresh(dir).map_err(|e| failed("prepare the export", e))?;
                    }
                    let built = self.builder.build(&BuildRequest {
                        context: context.clone(),
                        dockerfile: spec.build.dockerfile.clone(),
                        target: spec.build.target.clone(),
                        attempt: attempt.into(),
                        log: log.into(),
                        export: export.clone(),
                    })?;
                    let Some(dir) = &export else {
                        return Ok(built);
                    };
                    fault::point("exported", None);
                    let digest = self
                        .registry
                        .push(dir)
                        .map_err(|e| failed("push the assets", e))?;
                    eprintln!("converge {name}: pushed the assets of {service}: {digest}");
                    fault::point("pushed", None);
                    Ok(digest)
                })
                .map_err(|f| {
                    self.tool_failure(
                        block,
                        "build",
                        &events::build_log(service),
                        format!("{service}: {}", f.message),
                        Some(f.excerpt),
                        &f.output,
                    )
                })?;
            let report = image.report();
            self.event(
                block,
                "build",
                json!({ "service": service, "status": report["status"], "digest": image.digest }),
            );
            builds.insert(service.clone(), report);
            match output {
                Output::Image => images.insert(service.clone(), image.digest),
                Output::Assets => assets.insert(service.clone(), image.digest),
            };
        }
        block.builds = Some(Value::Object(builds));
        Ok((images, assets))
    }

    /// Pulls each asset artifact by its digest into `<dir>/<service>`
    /// (fresh); the local path of each. A digest the registry lacks fails
    /// `step` naming it: nothing is built or pulled in its place.
    fn pull_assets(
        &self,
        step: &str,
        assets: &BTreeMap<String, String>,
        dir: &Path,
    ) -> Result<BTreeMap<String, String>, Failure> {
        let mut paths = BTreeMap::new();
        for (service, digest) in assets {
            let failed = |e: anyhow::Error| {
                fail(
                    step,
                    format!("{service}: pull the asset artifact {digest}: {e:#}"),
                    None,
                )
            };
            if !self.registry.exists(digest).map_err(failed)? {
                return Err(fail(
                    step,
                    format!("{service}: the asset artifact {digest} is missing from the registry"),
                    None,
                ));
            }
            let dest = dir.join(service);
            fresh(&dest).map_err(failed)?;
            self.registry.pull(digest, &dest).map_err(failed)?;
            eprintln!(
                "converge: {step}: pulled the assets of {service}, {digest}, into {}",
                dest.display()
            );
            paths.insert(service.clone(), dest.to_string_lossy().into_owned());
        }
        Ok(paths)
    }

    /// Lays out each service's module, from its repository at its pinned
    /// SHA, at `svc/<service>` beside the stack.
    fn lay_out_modules(&self, name: &str, refs: &BTreeMap<String, String>) -> Result<()> {
        let svc = self.svc_dir(name);
        for (service, spec) in &self.config.services {
            let Some(module) = &spec.module else {
                continue;
            };
            let fetched = self.staging_dir(name).join("modules").join(service);
            checkout(self.github, &spec.repo, &refs[service], &fetched)?;
            let from = fetched.join(module);
            anyhow::ensure!(
                from.is_dir(),
                "{service}: {} has no module directory {module}",
                spec.repo
            );
            let to = svc.join(service);
            if to.exists() {
                std::fs::remove_dir_all(&to)?;
            }
            std::fs::create_dir_all(&svc)?;
            std::fs::rename(&from, &to)?;
        }
        Ok(())
    }

    /// Writes the bundle of the prepared stack to the Store and names it
    /// pending in the journal, before apply; its digest.
    fn record_bundle(
        &self,
        name: &str,
        me: &str,
        iac: Iac,
        tfvars: Value,
        assets: BTreeMap<String, String>,
    ) -> Result<String> {
        let meta = Meta {
            iac,
            tfvars,
            assets,
        };
        let (bytes, digest) = bundle::pack(&self.stack_dir(name), &self.svc_dir(name), &meta)?;
        match self.store.put(&bundle::key(name, &digest), &bytes, 0) {
            Ok(_) => {}
            // The same files were bundled before.
            Err(e) if e.is::<Conflict>() => {}
            Err(e) => return Err(e),
        }
        let pending = Some(digest.clone());
        anyhow::ensure!(
            set_bundles(self.store, me, name, |b| b.pending = pending.clone())?,
            "the lease was lost"
        );
        Ok(digest)
    }

    /// Destroys from the pending bundle, else the last good one; without a
    /// bundle, from the stack directory a staging of milestones 1–4 was
    /// applied from; with neither (nothing was applied, or a destroy cut
    /// short in its cleanup already deleted the bundle) it only verifies.
    /// Then it verifies that the state is empty and nothing labelled
    /// remains, and removes the work directory, every bundle and the state.
    fn down(&self, name: &str, me: &str, block: &mut ResultBlock) -> Result<(), Stop> {
        self.step(me, block, "destroy", |block| -> Result<(), Stop> {
            let failed = |e: anyhow::Error| fail("destroy", format!("{e:#}"), None);
            let journal = ops::load(self.store, name).map_err(failed)?;
            let source = journal
                .and_then(|j| j.bundles)
                .and_then(|b| b.source().map(String::from));
            let legacy = self.stack_dir(name);
            match source {
                Some(digest) => match self
                    .store
                    .get(&bundle::key(name, &digest))
                    .map_err(failed)?
                {
                    Some((bytes, _)) => self.destroy_bundle(name, &bytes, block)?,
                    None => eprintln!("converge {name}: bundle {digest} is gone: verifying only"),
                },
                // A staging of milestones 1–4: the default binary.
                None if legacy.join(sandcastle_iac::BACKEND_FILE).exists() => {
                    let run = self.resolve(name, "destroy", None)?;
                    let mut ran = false;
                    let outcome = run.tofu.destroy(&legacy, &self.config.env, &mut ran);
                    self.ran_with(block, &run, ran);
                    outcome.map_err(|f| {
                        let excerpt = Some(f.excerpt);
                        self.tool_failure(
                            block, "destroy", "destroy", f.message, excerpt, &f.output,
                        )
                    })?
                }
                None => eprintln!("converge {name}: nothing was applied: verifying only"),
            }
            if !self.state.empty(name).map_err(failed)? {
                return Err(fail(
                    "destroy",
                    format!("the state of {name} still holds resources"),
                    None,
                )
                .into());
            }
            let left = self.inventory.labelled(name).map_err(failed)?;
            if !left.is_empty() {
                return Err(fail(
                    "destroy",
                    format!(
                        "resources labelled sandcastle={name} remain: {}",
                        left.join(", ")
                    ),
                    None,
                )
                .into());
            }
            std::fs::remove_dir_all(self.staging_dir(name))
                .or_else(|e| match e.kind() {
                    std::io::ErrorKind::NotFound => Ok(()),
                    _ => Err(e),
                })
                .map_err(|e| fail("destroy", format!("remove working files: {e}"), None))?;
            self.store.delete(&bundle::dir(name)).map_err(failed)?;
            Ok(self.state.remove(name).map_err(failed)?)
        })?;
        block.urls.clear();
        block.status = Status::Destroyed;
        Ok(())
    }

    /// Unpacks a bundle into a fresh directory and destroys from it against
    /// the staging's state, with the IaC binary and version it was applied
    /// with (obtained like an apply's), never another one. An asset artifact
    /// it needs that is gone from the registry ends it `needs_attention`
    /// ([`missing_assets`]): a destroy cannot build it again.
    fn destroy_bundle(
        &self,
        name: &str,
        bytes: &[u8],
        block: &mut ResultBlock,
    ) -> Result<(), Stop> {
        let failed = |e: anyhow::Error| fail("destroy", format!("bundle: {e:#}"), None);
        let dir = self.staging_dir(name).join("destroy");
        if dir.exists() {
            std::fs::remove_dir_all(&dir).map_err(|e| failed(e.into()))?;
        }
        let mut meta = bundle::unpack(bytes, &dir).map_err(failed)?;
        let mut missing = BTreeMap::new();
        for (service, digest) in &meta.assets {
            let exists = self.registry.exists(digest).map_err(|e| {
                fail(
                    "destroy",
                    format!("{service}: look up the asset artifact {digest}: {e:#}"),
                    None,
                )
            })?;
            if !exists {
                missing.insert(service.as_str(), digest.as_str());
            }
        }
        if !missing.is_empty() {
            let message = missing_assets(name, &meta.tfvars, &missing);
            return Err(Stop::NeedsAttention(fail("destroy", message, None)));
        }
        // Milestone 6 recorded the default binary by its file name.
        if meta.iac.binary == self.tofu.name() {
            meta.iac.binary = TOFU.into();
        }
        let run = self.resolve(name, "destroy", Some(&meta.iac))?;
        let paths = self.pull_assets("destroy", &meta.assets, &dir.join("assets"))?;
        let stack = dir.join("stack");
        let (backend, settings) = self.state.backend(name).map_err(failed)?;
        let tfvars = match paths.is_empty() {
            true => meta.tfvars,
            false => with_assets(meta.tfvars, paths),
        };
        Tofu::prepare(&stack, &backend, &settings, &tfvars).map_err(|e| failed(e.into()))?;
        let mut ran = false;
        let outcome = run.tofu.destroy(&stack, &self.config.env, &mut ran);
        self.ran_with(block, &run, ran);
        Ok(outcome.map_err(|f| {
            self.tool_failure(
                block,
                "destroy",
                "destroy",
                f.message,
                Some(f.excerpt),
                &f.output,
            )
        })?)
    }

    /// Names the run's binary and version in the result (and the events)
    /// once a tofu child of it was spawned (result `iac`: absent where no
    /// IaC ran).
    fn ran_with(&self, block: &mut ResultBlock, run: &Resolved, ran: bool) {
        if ran {
            let iac = identity(run);
            self.event(
                block,
                "iac",
                json!({ "binary": iac.binary, "version": iac.version }),
            );
            block.iac = Some(iac);
        }
    }
}

/// The binary and version a run used, as a bundle and a result record them.
fn identity(run: &Resolved) -> Iac {
    Iac {
        binary: TOFU.into(),
        version: run.version.clone(),
    }
}

impl Converge<'_> {
    /// The binary of `wanted` (`None`: the default one) for `step`, logged
    /// with its version and origin; a binary or version sandcastle cannot
    /// obtain fails the step with the cause.
    fn resolve(&self, name: &str, step: &str, wanted: Option<&Iac>) -> Result<Resolved, Failure> {
        if let Some(iac) = wanted {
            sandcastle_iac::release::check_binary(&iac.binary)
                .map_err(|e| fail(step, format!("{} {}: {e}", iac.binary, iac.version), None))?;
        }
        let run = self
            .tofu
            .resolve(
                wanted.map(|iac| iac.version.as_str()),
                &self.iac_cache,
                self.iac_releases,
            )
            .map_err(|f| fail(step, f.message, Some(f.excerpt).filter(|e| !e.is_empty())))?;
        eprintln!("converge {name}: {step} with {}", run.describe());
        Ok(run)
    }
}

/// The error of a destroy whose bundle needs the asset artifacts `missing`
/// (service → digest), gone from the registry: each service and digest, and
/// what to do: create the staging again with those services pinned to the
/// commits the bundle records (`refs`), which pushes the same artifacts
/// (one build key, one digest), then destroy it.
fn missing_assets(name: &str, tfvars: &Value, missing: &BTreeMap<&str, &str>) -> String {
    let gone = missing
        .iter()
        .map(|(service, digest)| {
            format!("{service}: the asset artifact {digest} is missing from the registry")
        })
        .collect::<Vec<_>>()
        .join("; ");
    let pins = missing
        .keys()
        .map(|service| {
            let sha = tfvars["refs"][*service].as_str().unwrap_or("<its commit>");
            format!("{service}={sha}")
        })
        .collect::<Vec<_>>();
    format!(
        "{gone}, and a destroy cannot build it again. To destroy {name}: create it again with \
         {} (the commit its bundle records), which pushes the same artifact, then destroy it",
        pins.join(" ")
    )
}

/// `tfvars` with the stack's `assets` input: a local path per service.
fn with_assets(mut tfvars: Value, paths: BTreeMap<String, String>) -> Value {
    tfvars["assets"] = json!(paths);
    tfvars
}

/// An empty directory at `dir`, whatever was there.
fn fresh(dir: &Path) -> Result<()> {
    if dir.exists() {
        std::fs::remove_dir_all(dir)?;
    }
    Ok(std::fs::create_dir_all(dir)?)
}

/// A fresh checkout of `repo@sha` at `dest`.
fn checkout(github: &GitHub, repo: &str, sha: &str, dest: &Path) -> Result<()> {
    if dest.exists() {
        std::fs::remove_dir_all(dest)?;
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    github.fetch(repo, sha, dest)
}

/// `"10s"` → 10 seconds; anything else falls back to 10 seconds.
fn parse_timeout(value: &Value) -> Duration {
    let seconds = value
        .as_str()
        .and_then(|s| s.strip_suffix('s'))
        .and_then(|s| s.parse().ok())
        .unwrap_or(10);
    Duration::from_secs(seconds)
}

#[cfg(test)]
mod tests {
    #[test]
    fn timeouts() {
        use serde_json::json;
        assert_eq!(super::parse_timeout(&json!("3s")).as_secs(), 3);
        assert_eq!(super::parse_timeout(&json!(null)).as_secs(), 10);
    }
}
