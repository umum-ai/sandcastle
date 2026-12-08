//! The doubles that read the Docker double: the migration jobs, the remnant
//! check, the probes' targets and the image store.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use sandcastle_core::{
    clock::ManualClock,
    providers::{Image, Images, JobRun, Jobs, Labelled, ProbeResponse, Prober, Remnants},
};

use super::{FakeDocker, Gates};

/// `docker start --attach` of a job's container on the daemon double: only a
/// container of the staging and instance; it prints `outputs[job]` (by
/// default a line saying what it migrated) and exits as given there. A run
/// takes 2s on the clock and records how many probe requests came before it.
pub struct FakeJobs {
    pub(super) clock: Arc<ManualClock>,
    pub(super) gates: Arc<Gates>,
    pub(super) docker: Arc<FakeDocker>,
    pub(super) targets: Arc<FakeTargets>,
    pub(super) instance: String,
    pub runs: Mutex<Vec<(String, usize)>>,
    pub outputs: Mutex<BTreeMap<String, (i32, String)>>,
}

impl FakeJobs {}

#[async_trait]
impl Jobs for FakeJobs {
    async fn run(&self, name: &str, job: &str) -> anyhow::Result<JobRun> {
        self.gates.pass("migrate", name).await;
        anyhow::ensure!(
            self.docker.has(job, name, &self.instance),
            "migration job {job}: no container of that name labelled sandcastle={name}"
        );
        let probes = self.targets.calls.lock().unwrap().len();
        self.runs.lock().unwrap().push((job.into(), probes));
        // The job runs: an execution killed now is killed mid-migration.
        tokio::task::yield_now().await;
        self.clock.advance(Duration::from_secs(2));
        let (code, output) = self
            .outputs
            .lock()
            .unwrap()
            .get(job)
            .cloned()
            .unwrap_or_else(|| (0, format!("migrated {job}: 1 applied\n")));
        Ok(JobRun {
            code: Some(code),
            output,
        })
    }
}

/// `docker ps -a` on the daemon double, filtered on both labels.
pub struct FakeRemnants {
    pub(super) docker: Arc<FakeDocker>,
    pub(super) instance: String,
}

#[async_trait]
impl Remnants for FakeRemnants {
    async fn containers(&self, name: &str) -> anyhow::Result<Vec<Labelled>> {
        anyhow::ensure!(
            !*self.docker.down.lock().unwrap(),
            "docker ps failed: Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?"
        );
        Ok(self.docker.listed(name, &self.instance))
    }

    /// `docker rm --force <id>`: "No such container" once it is gone.
    async fn remove(&self, found: &Labelled) -> anyhow::Result<bool> {
        Ok(self.docker.remove_id(&found.id))
    }
}

/// The probes' targets: a URL the test set answers that; else the Docker
/// double's container publishing its port answers its page; else the
/// connection is refused. An answer takes `takes` on the clock; with `hang`
/// no answer ever comes.
pub struct FakeTargets {
    pub clock: Arc<ManualClock>,
    pub(super) docker: Arc<FakeDocker>,
    pub answers: Mutex<BTreeMap<String, (u16, String)>>,
    pub calls: Mutex<Vec<String>>,
    pub takes: Mutex<Duration>,
    pub hang: Mutex<bool>,
}

impl FakeTargets {}

#[async_trait]
impl Prober for FakeTargets {
    async fn get(&self, url: &str) -> anyhow::Result<ProbeResponse> {
        self.calls.lock().unwrap().push(url.into());
        if *self.hang.lock().unwrap() {
            std::future::pending::<()>().await;
        }
        self.clock.advance(*self.takes.lock().unwrap());
        let answer = self.answers.lock().unwrap().get(url).cloned();
        if let Some((status, body)) = answer {
            return Ok(ProbeResponse { status, body });
        }
        match self.docker.page(url) {
            Some(body) => Ok(ProbeResponse { status: 200, body }),
            None => anyhow::bail!("connection refused: {url}"),
        }
    }
}

/// The image store of the Docker double, as this instance sees it. An
/// untag can be held (step `untag`, the tag) by `gates`.
pub struct FakeImages {
    pub docker: Arc<FakeDocker>,
    pub instance: String,
    pub gates: Arc<Gates>,
    /// Every tag asked to be removed.
    pub untagged: Mutex<Vec<String>>,
}

#[async_trait]
impl Images for FakeImages {
    async fn list(&self) -> anyhow::Result<Vec<Image>> {
        Ok(self.docker.image_ls(&self.instance))
    }

    async fn untag(&self, tag: &str) -> anyhow::Result<bool> {
        self.gates.pass("untag", tag).await;
        self.untagged.lock().unwrap().push(tag.into());
        self.docker.image_rm(tag)
    }
}
