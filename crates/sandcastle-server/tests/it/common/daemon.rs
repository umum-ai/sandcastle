//! The doubles that read the Docker double: the migration jobs, the remnant
//! check, the probes' targets and the image store.

use std::{
    collections::BTreeMap,
    fmt::Write as _,
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use sandcastle_core::{
    clock::ManualClock,
    process::{Cmd, Launcher, Output},
    providers::{Exit, Image, Images, JobRun, Jobs, ProbeResponse, Prober},
    staging::rfc3339,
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
            exit: Exit::Code(code),
            output,
        })
    }
}

/// The `docker` CLI on the daemon double, as Docker documents it, for the
/// remnant check (the real `DockerRemnants` runs on it): `ps --all
/// --no-trunc` filtered on both labels prints each container's `{{.ID}}`
/// and `{{.Names}}`; `container inspect` prints, for each full id it still
/// has, `{{.Id}}` and `{{.Created}}` (RFC 3339 to the nanosecond), and
/// fails naming each one gone; `rm --force <id>` is "No such container"
/// once it is gone. With `down` the daemon answers nothing.
pub struct DockerCli {
    pub(super) docker: Arc<FakeDocker>,
}

#[async_trait]
impl Launcher for DockerCli {
    async fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
        let args: Vec<_> = cmd.args.iter().map(String::as_str).collect();
        let mut out = Output {
            code: Some(0),
            stdout: String::new(),
            stderr: String::new(),
        };
        let gone = |out: &mut Output, id: &str| {
            out.code = Some(1);
            writeln!(
                out.stderr,
                "Error response from daemon: No such container: {id}"
            )
            .unwrap();
        };
        if *self.docker.down.lock().unwrap() {
            out.code = Some(1);
            out.stderr = "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?\n".into();
            return Ok(out);
        }
        let containers = self.docker.all();
        match args[..] {
            [
                "ps",
                "--all",
                "--no-trunc",
                "--filter",
                staging,
                "--filter",
                instance,
                "--format",
                "{{.ID}} {{.Names}}",
            ] => {
                let staging = staging.strip_prefix("label=sandcastle=").unwrap();
                let instance = instance.strip_prefix("label=sandcastle-instance=").unwrap();
                for c in containers
                    .iter()
                    .filter(|c| c.staging == staging && c.instance == instance)
                {
                    writeln!(out.stdout, "{} {}", c.id, c.name).unwrap();
                }
            }
            [
                "container",
                "inspect",
                "--format",
                "{{.Id}} {{.Created}}",
                ref ids @ ..,
            ] => {
                for id in ids {
                    match containers.iter().find(|c| c.id == *id) {
                        Some(c) => writeln!(out.stdout, "{id} {}", rfc3339(c.created)).unwrap(),
                        None => gone(&mut out, id),
                    }
                }
            }
            ["rm", "--force", id] => {
                if self.docker.remove_id(id) {
                    writeln!(out.stdout, "{id}").unwrap();
                } else {
                    gone(&mut out, id);
                }
            }
            _ => panic!("the docker double has no {args:?}"),
        }
        Ok(out)
    }

    async fn spawn(&self, _: &Cmd, _: &std::path::Path) -> anyhow::Result<String> {
        unreachable!("the remnant check spawns nothing")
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
