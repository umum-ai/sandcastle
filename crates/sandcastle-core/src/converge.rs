//! One converge execution for one staging and seq (PRD §7.3, skeleton steps):
//! resolve → build → apply → probe for `up`; destroy → verify for `down`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::Result;
use sandcastle_github::GitHub;
use sandcastle_iac::Tofu;
use serde_json::{Value, json};

use crate::config::Config;
use crate::model::{Failure, Journal, Op, Pin, ResultBlock, Status};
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

impl Converge<'_> {
    pub fn run(&self, name: &str, seq: u64) -> Result<()> {
        let Some((journal, _)) = ops::load(self.store, name)? else {
            anyhow::bail!("no staging named {name}");
        };
        if journal.desired.seq != seq {
            // A newer command owns the staging now.
            return Ok(());
        }
        let mut block = journal.result.clone();
        let outcome = match journal.desired.op {
            Op::Up => self.up(name, &journal, &mut block),
            Op::Down => self.down(name, &mut block),
        };
        if let Err(failure) = outcome {
            block.status = Status::Failed;
            block.error = Some(failure);
        }
        self.record(&block)
    }

    /// Writes the block unless a newer command has replaced it.
    fn record(&self, block: &ResultBlock) -> Result<()> {
        ops::update(self.store, &block.name, |current| {
            Ok(current
                .filter(|journal| journal.result.seq == block.seq)
                .map(|journal| Journal {
                    result: block.clone(),
                    ..journal
                }))
        })?;
        Ok(())
    }

    /// Runs one step, recording its duration and then the block.
    fn step<T>(
        &self,
        block: &mut ResultBlock,
        step: &str,
        body: impl FnOnce(&mut ResultBlock) -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        let started = Instant::now();
        let outcome = body(block);
        let seconds = (started.elapsed().as_secs_f64() * 10.0).round() / 10.0;
        block.phases.insert(step.into(), Some(seconds));
        self.record(block)
            .map_err(|e| fail(step, format!("cannot record progress: {e:#}"), None))?;
        outcome
    }

    fn staging_dir(&self, name: &str) -> PathBuf {
        self.work.join(name)
    }

    fn stack_dir(&self, name: &str) -> PathBuf {
        self.staging_dir(name)
            .join("infra")
            .join(&self.config.stack.path)
    }

    fn up(&self, name: &str, journal: &Journal, block: &mut ResultBlock) -> Result<(), Failure> {
        let config = self.config;
        let stack_sha = self.step(block, "resolve", |block| {
            for (service, spec) in &config.services {
                let requested = match journal.desired.overrides.get(service) {
                    Some(git_ref) => git_ref.clone(),
                    None => self
                        .github
                        .default_branch(&spec.repo)
                        .map_err(|e| fail("resolve", format!("{e:#}"), None))?,
                };
                let sha = self
                    .github
                    .resolve(&spec.repo, &requested)
                    .map_err(|e| fail("resolve", format!("{service}: {e:#}"), None))?;
                block.composition.insert(
                    service.clone(),
                    Pin {
                        requested,
                        sha: Some(sha),
                    },
                );
            }
            let repo = &config.stack.repo;
            self.github
                .default_branch(repo)
                .and_then(|branch| self.github.resolve(repo, &branch))
                .map_err(|e| fail("resolve", format!("stack: {e:#}"), None))
        })?;
        let refs: BTreeMap<String, String> = block
            .composition
            .iter()
            .map(|(service, pin)| (service.clone(), pin.sha.clone().unwrap_or_default()))
            .collect();

        let src = self.staging_dir(name).join("src");
        let images = self.step(block, "build", |_| {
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
        let output = self.step(block, "apply", |_| {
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

        self.step(block, "probe", |_| {
            for probe in output["probes"].as_array().into_iter().flatten() {
                probe_until_healthy(probe)?;
            }
            Ok(())
        })?;
        block.status = Status::Ready;
        Ok(())
    }

    fn down(&self, name: &str, block: &mut ResultBlock) -> Result<(), Failure> {
        let dir = self.stack_dir(name);
        self.step(block, "destroy", |_| {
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
