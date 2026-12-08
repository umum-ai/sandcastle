//! The Docker adapters: the remnant check, the migration jobs and the
//! image store.

use std::sync::Arc;

use async_trait::async_trait;
use sandcastle_core::{
    process::{Cmd, Launcher},
    providers::{Image, Images, JobRun, Jobs, Labelled, Remnants},
    staging::parse_rfc3339,
};

/// Lists and untags the images of the local Docker daemon labelled with the instance.
///
/// The images of the local Docker daemon labelled with the instance, which
/// the sweeper untags: by tag, never by ID and never forced, so Docker
/// deletes an image only with its last tag and while no container uses it.
pub struct DockerImages {
    pub launcher: Arc<dyn Launcher>,
    pub binary: String,
    pub instance: String,
}

impl DockerImages {
    /// One line per tag (`<none>:<none>` for an image without one).
    #[must_use]
    pub fn list_command(&self) -> Cmd {
        Cmd::new(&self.binary).args([
            "image".into(),
            "ls".into(),
            "--no-trunc".into(),
            "--filter".into(),
            format!("label=sandcastle-instance={}", self.instance),
            "--format".into(),
            "{{.ID}} {{.Repository}}:{{.Tag}}".into(),
        ])
    }

    #[must_use]
    pub fn untag_command(&self, tag: &str) -> Cmd {
        Cmd::new(&self.binary).args(["image", "rm", tag])
    }
}

#[async_trait]
impl Images for DockerImages {
    async fn list(&self) -> anyhow::Result<Vec<Image>> {
        let out = self
            .launcher
            .run(&self.list_command())
            .await?
            .check("docker image ls")?;
        let mut images: Vec<Image> = Vec::new();
        for line in out.stdout.lines() {
            let Some((id, tag)) = line.trim().split_once(' ') else {
                continue;
            };
            let i = images.iter().position(|i| i.id == id).unwrap_or_else(|| {
                images.push(Image {
                    id: id.into(),
                    tags: Vec::new(),
                });
                images.len() - 1
            });
            if !tag.contains("<none>") {
                images[i].tags.push(tag.into());
            }
        }
        Ok(images)
    }

    async fn untag(&self, tag: &str) -> anyhow::Result<bool> {
        let out = self.launcher.run(&self.untag_command(tag)).await?;
        if !out.success() && out.stderr.contains("No such image") {
            return Ok(false);
        }
        out.check("docker image rm")?;
        Ok(true)
    }
}

/// Lists the labelled containers of the local Docker daemon, running or not.
///
/// Lists the containers of the local Docker daemon, running or not, that
/// carry both `sandcastle=<name>` and `sandcastle-instance=<instance>`, each
/// by its full id (`--no-trunc`, as `docker inspect` gives it), its creation
/// time and its name. `{{.CreatedAt}}` prints the creation time to the
/// second as Go's `Time.String` does, `2026-12-07 10:00:00 +0100 CET`.
/// Docker records no creator: each is the instance's. Images carry the same
/// labels and are not remnants: `docker ps` lists none. A remnant is removed
/// by its full id (`docker rm --force <id>`), which no other container has,
/// so a container that took its name meanwhile stays.
pub struct DockerRemnants {
    pub launcher: Arc<dyn Launcher>,
    pub binary: String,
    pub instance: String,
}

impl DockerRemnants {
    #[must_use]
    pub fn command(&self, name: &str) -> Cmd {
        // Docker matches a container only when every `label` filter holds.
        Cmd::new(&self.binary).args([
            "ps".into(),
            "--all".into(),
            "--no-trunc".into(),
            "--filter".into(),
            format!("label=sandcastle={name}"),
            "--filter".into(),
            format!("label=sandcastle-instance={}", self.instance),
            "--format".into(),
            "{{.ID}} {{.CreatedAt}} {{.Names}}".into(),
        ])
    }
}

#[async_trait]
impl Remnants for DockerRemnants {
    async fn containers(&self, name: &str) -> anyhow::Result<Vec<Labelled>> {
        let out = self
            .launcher
            .run(&self.command(name))
            .await?
            .check("docker ps")?;
        out.stdout
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(|l| match l.split_whitespace().collect::<Vec<_>>()[..] {
                [id, date, time, offset, _zone, name] => Ok(Labelled {
                    name: name.into(),
                    id: id.into(),
                    created: created(date, time, offset),
                    by_instance: true,
                }),
                _ => Err(anyhow::anyhow!(
                    "docker ps printed {l:?}, not an id, a creation time and a name"
                )),
            })
            .collect()
    }

    async fn remove(&self, found: &Labelled) -> anyhow::Result<bool> {
        let rm = Cmd::new(&self.binary).args(["rm", "--force", &found.id]);
        let out = self.launcher.run(&rm).await?;
        if !out.success() && out.stderr.contains("No such container") {
            return Ok(false);
        }
        out.check("docker rm")?;
        Ok(true)
    }
}

/// The time `docker ps` prints as `2026-12-07 10:00:00 +0100`.
fn created(date: &str, time: &str, offset: &str) -> Option<std::time::Duration> {
    let (hours, minutes) = offset.split_at_checked(3)?;
    parse_rfc3339(&format!("{date}T{time}{hours}:{minutes}"))
}

/// Runs a migration job by starting the container the stack created for it.
///
/// Runs a migration job: the container the stack created stopped under the
/// job's name, carrying both labels of the staging, is started and awaited
/// (`docker start --attach` exits with the container's status and prints
/// what this run of it wrote). A run a killed execution left running is
/// stopped first (`docker stop` of a stopped container does nothing), so the
/// job runs again to its end and this run's output is its own.
pub struct DockerJobs {
    pub launcher: Arc<dyn Launcher>,
    pub binary: String,
    pub instance: String,
}

impl DockerJobs {
    fn remnants(&self) -> DockerRemnants {
        DockerRemnants {
            launcher: self.launcher.clone(),
            binary: self.binary.clone(),
            instance: self.instance.clone(),
        }
    }

    #[must_use]
    pub fn command(&self, job: &str) -> Cmd {
        Cmd::new(&self.binary).args(["start", "--attach", job])
    }

    /// Stops the job's container at once: a migration is replay-safe.
    #[must_use]
    pub fn stop(&self, job: &str) -> Cmd {
        Cmd::new(&self.binary).args(["stop", "--time", "0", job])
    }
}

#[async_trait]
impl Jobs for DockerJobs {
    async fn run(&self, name: &str, job: &str) -> anyhow::Result<JobRun> {
        // Only a container of this staging and instance: a stack cannot make
        // a job of another staging's container.
        if !self
            .remnants()
            .containers(name)
            .await?
            .iter()
            .any(|c| c.name == job)
        {
            anyhow::bail!(
                "migration job {job}: no container of that name labelled sandcastle={name}, sandcastle-instance={}",
                self.instance
            );
        }
        self.launcher
            .run(&self.stop(job))
            .await?
            .check("docker stop")?;
        let out = self.launcher.run(&self.command(job)).await?;
        Ok(JobRun {
            code: out.code,
            output: out.combined(),
        })
    }
}
