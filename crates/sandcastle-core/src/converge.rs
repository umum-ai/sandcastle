//! One converge execution for one staging (PRD §7.3, steps of this
//! milestone): build → apply → probe for `up`; destroy → verify for `down`.
//! It holds the staging's lease, re-reads the journal between steps and
//! restarts from the top on a newer desired seq; the latest command wins.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use sandcastle_github::GitHub;
use sandcastle_iac::Tofu;
use serde_json::{Value, json};

use crate::config::Config;
use crate::fault;
use crate::model::{Desired, Failure, Handle, Journal, Observed, Op, ResultBlock, Status};
use crate::ops;
use crate::provider::{BuildRequest, Builder, Inventory, StateBackend, Store};

const PROBE_DEADLINE: Duration = Duration::from_secs(120);

pub struct Converge<'a> {
    pub store: &'a dyn Store,
    pub builder: &'a dyn Builder,
    pub state: &'a dyn StateBackend,
    pub inventory: &'a dyn Inventory,
    pub config: &'a Config,
    pub github: &'a GitHub,
    pub tofu: &'a Tofu,
    /// Scratch space; `<work>/<name>` holds what destroy needs later.
    pub work: PathBuf,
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
/// seq the first time it takes it for that seq; the journal then. `None`:
/// the lease is not `me`'s (its reservation was replaced, or it never was),
/// or nothing is left to do (the lease is then released).
pub(crate) fn take(store: &dyn Store, name: &str, me: &str) -> Result<Option<Journal>> {
    let journal = ops::update(store, name, |current| {
        let Some(mut journal) =
            current.filter(|j| j.lease.as_ref().is_some_and(|l| l.execution == me))
        else {
            return Ok(None);
        };
        let seq = journal.desired.seq;
        if !journal.needs_work() {
            journal.lease = None;
        } else if let Some(lease) = journal.lease.as_mut().filter(|l| l.counted != Some(seq)) {
            lease.counted = Some(seq);
            journal.observed.starts += 1;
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
                    result: block.clone(),
                    step: step.map(String::from),
                    starts: journal.observed.starts,
                },
                lease: if finished {
                    None
                } else {
                    journal.lease.clone()
                },
                ..journal
            }))
    })?;
    Ok(written.is_some())
}

impl Converge<'_> {
    /// Runs as execution `me`, whose start was reserved in the journal.
    pub fn run(&self, name: &str, me: &str) -> Result<()> {
        loop {
            let Some(journal) = take(self.store, name, me)? else {
                eprintln!("converge {name}: the lease is not {me}'s, or nothing is left to do");
                return Ok(());
            };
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
            let outcome = match desired.op {
                Op::Up => self.up(name, me, &desired, &mut block),
                Op::Down => self.down(name, me, &mut block),
            };
            if let Err(Stop::Failed(failure)) = outcome {
                block.status = Status::Failed;
                block.error = Some(failure);
            }
            let receipt = desired.receipt.as_deref().unwrap_or_default();
            if block.status.is_terminal() && record(self.store, me, &block, None, true)? {
                return ops::mark_done(self.store, receipt, &handle);
            }
            let now = ops::load(self.store, name)?.context("the journal vanished")?;
            if now.desired.seq > desired.seq {
                eprintln!("converge {name}: seq {} was superseded", desired.seq);
                ops::mark_superseded(self.store, receipt, &handle, desired.seq + 1)?;
            }
        }
    }

    /// Records that `step` runs (unless a newer seq is desired), runs it and
    /// notes its duration.
    fn step<T>(
        &self,
        me: &str,
        block: &mut ResultBlock,
        step: &str,
        body: impl FnOnce(&mut ResultBlock) -> Result<T, Failure>,
    ) -> Result<T, Stop> {
        match record(self.store, me, block, Some(step), false) {
            Ok(true) => {}
            Ok(false) => return Err(Stop::Superseded),
            Err(e) => return Err(fail(step, format!("cannot record progress: {e:#}"), None).into()),
        }
        let started = Instant::now();
        let outcome = body(block);
        let seconds = (started.elapsed().as_secs_f64() * 10.0).round() / 10.0;
        block.phases.insert(step.into(), Some(seconds));
        outcome.map_err(Stop::Failed)
    }

    fn staging_dir(&self, name: &str) -> PathBuf {
        self.work.join(name)
    }

    fn stack_dir(&self, name: &str) -> PathBuf {
        self.staging_dir(name)
            .join("infra")
            .join(&self.config.stack.path)
    }

    /// Builds, applies and probes the composition pinned at admission.
    fn up(
        &self,
        name: &str,
        me: &str,
        desired: &Desired,
        block: &mut ResultBlock,
    ) -> Result<(), Stop> {
        let config = self.config;
        let refs: BTreeMap<String, String> = desired
            .composition
            .iter()
            .map(|(service, pin)| (service.clone(), pin.sha.clone().unwrap_or_default()))
            .collect();
        let stack_sha = desired.stack.clone().unwrap_or_default();

        let src = self.staging_dir(name).join("src");
        let images = self.step(me, block, "build", |_| {
            let mut images = BTreeMap::new();
            for (service, spec) in &config.services {
                let context = src.join(service);
                checkout(self.github, &spec.repo, &refs[service], &context)
                    .map_err(|e| fail("build", format!("{service}: {e:#}"), None))?;
                let image = self
                    .builder
                    .build(&BuildRequest {
                        context,
                        dockerfile: spec.build.dockerfile.clone(),
                        target: spec.build.target.clone(),
                    })
                    .map_err(|f| {
                        fail(
                            "build",
                            format!("{service}: {}", f.message),
                            Some(f.excerpt),
                        )
                    })?;
                images.insert(service.clone(), image);
            }
            Ok(images)
        })?;

        let dir = self.stack_dir(name);
        let output = self.step(me, block, "apply", |_| {
            checkout(
                self.github,
                &config.stack.repo,
                &stack_sha,
                &self.staging_dir(name).join("infra"),
            )
            .map_err(|e| fail("apply", format!("stack: {e:#}"), None))?;
            let (backend, settings) = self
                .state
                .backend(name)
                .map_err(|e| fail("apply", format!("{e:#}"), None))?;
            let tfvars = json!({ "name": name, "images": images, "refs": refs });
            Tofu::prepare(&dir, &backend, &settings, &tfvars)
                .map_err(|e| fail("apply", format!("prepare {}: {e}", dir.display()), None))?;
            self.tofu
                .apply(&dir, &config.env)
                .map_err(|f| fail("apply", f.message, Some(f.excerpt)))
        })?;
        block.urls = serde_json::from_value(output["urls"].clone()).unwrap_or_default();

        self.step(me, block, "probe", |_| {
            fault::point("probe", None);
            for probe in output["probes"].as_array().into_iter().flatten() {
                probe_until_healthy(probe)?;
            }
            Ok(())
        })?;
        block.status = Status::Ready;
        Ok(())
    }

    fn down(&self, name: &str, me: &str, block: &mut ResultBlock) -> Result<(), Stop> {
        let dir = self.stack_dir(name);
        self.step(me, block, "destroy", |_| {
            if dir.exists() {
                self.tofu
                    .destroy(&dir, &self.config.env)
                    .map_err(|f| fail("destroy", f.message, Some(f.excerpt)))?;
            }
            let left = self
                .inventory
                .labelled(name)
                .map_err(|e| fail("destroy", format!("{e:#}"), None))?;
            if !left.is_empty() {
                return Err(fail(
                    "destroy",
                    format!(
                        "resources labelled sandcastle={name} remain: {}",
                        left.join(", ")
                    ),
                    None,
                ));
            }
            std::fs::remove_dir_all(self.staging_dir(name))
                .or_else(|e| match e.kind() {
                    std::io::ErrorKind::NotFound => Ok(()),
                    _ => Err(e),
                })
                .map_err(|e| fail("destroy", format!("remove working files: {e}"), None))
        })?;
        block.urls.clear();
        block.status = Status::Destroyed;
        Ok(())
    }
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

/// Polls one probe (`{url, status, timeout}`) until it answers an accepted
/// status or the deadline passes.
fn probe_until_healthy(probe: &Value) -> Result<(), Failure> {
    let url = probe["url"].as_str().unwrap_or_default();
    let accepted: Vec<u16> = serde_json::from_value(probe["status"].clone()).unwrap_or(vec![200]);
    let client = reqwest::blocking::Client::builder()
        .timeout(parse_timeout(&probe["timeout"]))
        .build()
        .map_err(|e| fail("probe", e, None))?;
    let deadline = Instant::now() + PROBE_DEADLINE;
    loop {
        let last = match client.get(url).send() {
            Ok(response) if accepted.contains(&response.status().as_u16()) => return Ok(()),
            Ok(response) => format!("answered {}", response.status()),
            Err(e) => e.to_string(),
        };
        if Instant::now() > deadline {
            return Err(fail(
                "probe",
                format!("{url} never became healthy: {last}"),
                None,
            ));
        }
        std::thread::sleep(Duration::from_secs(1));
    }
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
