//! The local Executor, Builder, migration jobs, Prober, remnant check, image
//! store and state backend ([`crate::state`]).

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use async_trait::async_trait;
use sandcastle_core::{
    config::Output,
    process::{Cmd, Launcher},
    providers::{
        Attempt, BuildRequest, Builder, Executor, Fetch, Image, Images, JobRun, Jobs, Labelled,
        Launch, Logged, ProbeResponse, Prober, Remnants,
    },
};

use crate::process;

/// Starts `sandcastle converge` as a child process that outlives its parent.
///
/// Starts `sandcastle converge` as a child process of `serve` (or of
/// `sandcastle reconcile`), which it outlives; an execution's id is its
/// process id with its start time ([`process::identity`]). Each launch is
/// recorded under `<logs>/launches/<key>`: first, before the spawn, as an
/// empty file synced to disk with its directory entries, `launches` and
/// any directory created for it included (the mark: the launch has begun, see
/// [`Executor::start`]); after the spawn, the id is written to `<key>.tmp`
/// and renamed over the mark. So a launch is found by its key also once its
/// execution is dead; its key is in its argv (`--launch`) too, where
/// [`process::launched`] finds a live one whose id is not on disk yet. A
/// launcher killed anywhere between the mark and the rename, its child dead
/// or never spawned, leaves the mark: the launch is lost and its start used.
pub struct LocalExecutor {
    pub launcher: Arc<dyn Launcher>,
    /// The running binary (`std::env::current_exe()`): stack-down finds
    /// every process of the instance by its path.
    pub exe: PathBuf,
    /// The instance settings file the execution starts from.
    pub settings: PathBuf,
    /// Each execution logs to `<logs>/<name>-<seq>.log`.
    pub logs: PathBuf,
}

impl LocalExecutor {
    #[must_use]
    pub fn command(&self, name: &str, seq: u64, key: &str) -> Cmd {
        Cmd::new(&self.exe).args([
            "converge".into(),
            "--settings".into(),
            self.settings.display().to_string(),
            "--name".into(),
            name.into(),
            "--seq".into(),
            seq.to_string(),
            "--launch".into(),
            key.into(),
        ])
    }
}

#[async_trait]
impl Executor for LocalExecutor {
    async fn start(&self, name: &str, seq: u64, key: &str) -> anyhow::Result<String> {
        let launches = self.logs.join("launches");
        create_dir_synced(&launches)?;
        std::fs::File::create(launches.join(key))?.sync_all()?;
        // The mark's entry: only once it is on disk has the launch begun.
        sync_dir(&launches)?;
        let log = self.logs.join(format!("{name}-{seq}.log"));
        let id = self
            .launcher
            .spawn(&self.command(name, seq, key), &log)
            .await?;
        // Published whole by a rename: a launcher killed mid-write leaves
        // the mark and a `.tmp`, never a record with part of an id.
        let tmp = launches.join(format!("{key}.tmp"));
        let mut file = std::fs::File::create(&tmp)?;
        std::io::Write::write_all(&mut file, id.as_bytes())?;
        file.sync_all()?;
        // The rename swaps one entry for another: a host crash leaves the
        // mark or the record, and either counts the start.
        std::fs::rename(&tmp, launches.join(key))?;
        sync_dir(&launches)?;
        Ok(id)
    }

    async fn alive(&self, id: &str) -> anyhow::Result<bool> {
        process::alive(id)
    }

    async fn launched(&self, key: &str) -> anyhow::Result<Launch> {
        let marked = match std::fs::read_to_string(self.logs.join("launches").join(key)) {
            Ok(id) if process::alive(&id).is_ok() => return Ok(Launch::Execution(id)),
            // The mark, its id not written over it yet.
            Ok(_) => true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => return Err(e.into()),
        };
        Ok(match process::launched(key)? {
            Some(id) => Launch::Execution(id),
            None if marked => Launch::Lost,
            None => Launch::NotBegun,
        })
    }
}

/// Creates `dir` and its missing ancestors, each entry synced in its parent
/// (a synced file alone does not make its new directory entry durable).
fn create_dir_synced(dir: &Path) -> std::io::Result<()> {
    let parent = match dir.parent() {
        None => return Ok(()),
        Some(p) if p.as_os_str().is_empty() => Path::new("."),
        Some(p) => p,
    };
    if !dir.is_dir() {
        create_dir_synced(parent)?;
        match std::fs::create_dir(dir) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e),
            _ => {}
        }
    }
    // Also when it exists: its creator may have died before this sync.
    sync_dir(parent)
}

fn sync_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::File::open(dir)?.sync_all()
}

/// Builds with standalone `buildx` against the local Docker daemon.
///
/// Builds with standalone `buildx` against the local Docker daemon and loads
/// the image there. Parallel executions build on the same (default) builder
/// at once: `BuildKit` runs concurrent builds and shares its cache between
/// them. A build is tagged with its attempt alone and labelled with the
/// instance (which `stack-down` removes images by), never with a staging.
/// An `assets` build exports its target stage's files into a directory instead.
/// A local build runs as a tool of its execution and dies with it (PRD §10):
/// an attempt is found only finished (its image under its tag) or absent.
pub struct Buildx {
    pub launcher: Arc<dyn Launcher>,
    pub binary: String,
    /// `docker`, which finds an attempt's image by its tag.
    pub docker: String,
    /// The instance key (`EPIC_ID`).
    pub instance: String,
}

impl Buildx {
    /// Where `buildx` writes the image ID (`--iidfile`): beside the context,
    /// in the run's own directory.
    #[must_use]
    pub fn iidfile(request: &BuildRequest) -> std::path::PathBuf {
        let dir = request.context.parent().unwrap_or(&request.context);
        dir.join(format!("{}.iid", request.attempt))
    }

    /// An image is loaded into Docker under the attempt's tag; an asset
    /// bundle's files are exported into [`BuildRequest::exported`] with
    /// `--output type=local`, and no image is made.
    #[must_use]
    pub fn command(&self, request: &BuildRequest) -> Cmd {
        let output = match request.output {
            Output::Image => vec![
                "--load".into(),
                "--tag".into(),
                self.tag(&request.attempt),
                "--label".into(),
                format!("sandcastle-instance={}", self.instance),
                "--iidfile".into(),
                Self::iidfile(request).display().to_string(),
            ],
            Output::Assets => vec![
                "--output".into(),
                format!("type=local,dest={}", request.exported().display()),
            ],
        };
        let mut cmd = Cmd::new(&self.binary).args(["build"]).args(output).args([
            "--file".into(),
            request
                .context
                .join(&request.dockerfile)
                .display()
                .to_string(),
        ]);
        if let Some(target) = &request.target {
            cmd = cmd.args(["--target".into(), target.clone()]);
        }
        for (key, value) in &request.args {
            cmd = cmd.args(["--build-arg".into(), format!("{key}={value}")]);
        }
        cmd.args([request.context.display().to_string()])
    }

    /// `docker image inspect`: the ID of the image under the attempt's tag.
    #[must_use]
    pub fn find_command(&self, attempt: &str) -> Cmd {
        Cmd::new(&self.docker).args([
            "image".into(),
            "inspect".into(),
            "--format".into(),
            "{{.Id}}".into(),
            self.tag(attempt),
        ])
    }

    #[must_use]
    pub fn version_command(&self) -> Cmd {
        Cmd::new(&self.binary).args(["version"])
    }
}

#[async_trait]
impl Builder for Buildx {
    async fn build(&self, request: &BuildRequest) -> anyhow::Result<Logged<String>> {
        let iidfile = Self::iidfile(request);
        let out = self
            .launcher
            .run(&self.command(request))
            .await?
            .check("buildx build")?;
        if request.output == Output::Assets {
            return Ok(Logged {
                value: request.exported().display().to_string(),
                output: out.combined(),
            });
        }
        let id = std::fs::read_to_string(&iidfile).map_err(|e| {
            anyhow::anyhow!("buildx wrote no image ID to {}: {e}", iidfile.display())
        })?;
        let id = id.trim();
        anyhow::ensure!(
            id.starts_with("sha256:"),
            "buildx wrote no image ID to {}: {id:?}",
            iidfile.display()
        );
        Ok(Logged {
            value: id.into(),
            output: out.combined(),
        })
    }

    async fn find(&self, attempt: &str) -> anyhow::Result<Attempt> {
        let out = self.launcher.run(&self.find_command(attempt)).await?;
        if !out.success() && out.stderr.contains("No such image") {
            return Ok(Attempt::Absent);
        }
        let out = out.check("docker image inspect")?;
        Ok(Attempt::Finished {
            digest: out.stdout.trim().into(),
            output: None,
        })
    }

    async fn version(&self) -> anyhow::Result<String> {
        let out = self
            .launcher
            .run(&self.version_command())
            .await?
            .check("buildx version")?;
        Ok(out.stdout.trim().into())
    }

    /// The attempt's tag. The fixed `-i` suffix keeps the component valid
    /// when the instance ends in `-`, which Docker refuses at the end of a
    /// path component.
    fn tag(&self, attempt: &str) -> String {
        format!("sandcastle/{}-i/build:{attempt}", self.instance)
    }
}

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
/// by its full id (`--no-trunc`, as `docker inspect` gives it) and name.
/// Images carry the same labels and are not remnants: `docker ps` lists
/// none.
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
            "{{.ID}} {{.Names}}".into(),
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
            .map(|l| match l.split_once(' ') {
                Some((id, name)) => Ok(Labelled {
                    name: name.into(),
                    id: id.into(),
                }),
                None => Err(anyhow::anyhow!(
                    "docker ps printed {l:?}, not an id and a name"
                )),
            })
            .collect()
    }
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

pub use crate::state::LocalState;

/// GETs a probe's URL. It has no timer of its own: the core bounds each
/// attempt on the injected clock and drops it at the bound.
pub struct HttpProber(reqwest::Client);

impl HttpProber {
    /// A prober on a default HTTP client.
    ///
    /// # Errors
    ///
    /// When the HTTP client cannot be built.
    pub fn new() -> anyhow::Result<Self> {
        Ok(Self(reqwest::Client::builder().build()?))
    }
}

#[async_trait]
impl Prober for HttpProber {
    async fn get(&self, url: &str) -> anyhow::Result<ProbeResponse> {
        let response = self.0.get(url).send().await?;
        let status = response.status().as_u16();
        let body = response.text().await?;
        Ok(ProbeResponse { status, body })
    }
}

/// GETs a URL of the `IaC` release source, following redirects.
///
/// GETs a URL of the `IaC` release source, following redirects (GitHub's
/// release assets redirect to their storage); a status other than success
/// is an error naming it. No timer of its own: the core bounds each fetch on
/// the injected clock.
pub struct HttpFetch(reqwest::Client);

impl HttpFetch {
    /// A fetch on a default HTTP client.
    ///
    /// # Errors
    ///
    /// When the HTTP client cannot be built.
    pub fn new() -> anyhow::Result<Self> {
        Ok(Self(reqwest::Client::builder().build()?))
    }
}

#[async_trait]
impl Fetch for HttpFetch {
    async fn get(&self, url: &str) -> anyhow::Result<Vec<u8>> {
        let response = self.0.get(url).send().await?.error_for_status()?;
        Ok(response.bytes().await?.to_vec())
    }
}

/// The executable `name` the instance finds in a directory of `PATH`.
///
/// The executable `name` the instance finds: the first executable file of
/// that name in a directory of `PATH`, as a launcher finds it (one without
/// the execute permission is passed over), made absolute so that it still
/// runs from the directory a command changes to.
#[must_use]
pub fn on_path(name: &str) -> Option<PathBuf> {
    find_in(&std::env::var_os("PATH")?, name)
}

fn find_in(path: &std::ffi::OsStr, name: &str) -> Option<PathBuf> {
    std::env::split_paths(path)
        .map(|dir| dir.join(name))
        .find(|file| executable(file))
        .and_then(|file| std::path::absolute(file).ok())
}

#[cfg(unix)]
fn executable(file: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(file).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn executable(file: &std::path::Path) -> bool {
    file.is_file()
}

#[cfg(test)]
mod tests {
    use std::{
        collections::{BTreeMap, BTreeSet},
        fmt::Write as _,
        sync::Mutex,
    };

    use super::*;
    use sandcastle_core::process::{Output, ToolFailed};

    #[cfg(unix)]
    #[test]
    fn the_shipped_tofu_is_the_first_executable_on_path_made_absolute() {
        use std::os::unix::fs::PermissionsExt;
        let (plain, exe) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::write(plain.path().join("tofu"), "not executable").unwrap();
        let tofu = exe.path().join("tofu");
        std::fs::write(&tofu, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&tofu, std::fs::Permissions::from_mode(0o755)).unwrap();
        // the executable's directory as a relative entry, as `PATH` may hold
        let up: PathBuf = std::env::current_dir()
            .unwrap()
            .components()
            .skip(1)
            .map(|_| "..")
            .collect();
        let relative = up.join(exe.path().strip_prefix("/").unwrap());
        let path = std::env::join_paths([plain.path(), relative.as_path()]).unwrap();
        let found = find_in(&path, "tofu").unwrap();
        assert!(found.is_absolute(), "{}", found.display());
        assert_eq!(found.canonicalize().unwrap(), tofu.canonicalize().unwrap());
        assert_eq!(
            find_in(&std::env::join_paths([plain.path()]).unwrap(), "tofu"),
            None
        );
    }

    struct Never;

    #[async_trait]
    impl Launcher for Never {
        async fn run(&self, _: &Cmd) -> anyhow::Result<Output> {
            unreachable!()
        }
        async fn spawn(&self, _: &Cmd, _: &std::path::Path) -> anyhow::Result<String> {
            unreachable!()
        }
    }

    /// Answers every command with `docker ps`'s output for two containers.
    struct Ps(std::sync::Mutex<Vec<Cmd>>);

    #[async_trait]
    impl Launcher for Ps {
        async fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
            self.0.lock().unwrap().push(cmd.clone());
            Ok(Output {
                code: Some(0),
                stdout: format!(
                    "{} sandcastle_epic-a_demo_web\n{} sandcastle_epic-a_demo_hello\n",
                    "a".repeat(64),
                    "b".repeat(64)
                ),
                stderr: String::new(),
            })
        }
        async fn spawn(&self, _: &Cmd, _: &std::path::Path) -> anyhow::Result<String> {
            unreachable!()
        }
    }

    #[tokio::test]
    async fn the_remnant_check_lists_containers_by_both_labels_with_their_full_ids() {
        let launcher = Arc::new(Ps(Mutex::default()));
        let remnants = DockerRemnants {
            launcher: launcher.clone(),
            binary: "docker".into(),
            instance: "epic-a".into(),
        };
        let listed = remnants.containers("demo").await.unwrap();
        let listed: Vec<_> = listed.iter().map(|c| (&*c.id, &*c.name)).collect();
        assert_eq!(
            listed,
            [
                ("a".repeat(64).as_str(), "sandcastle_epic-a_demo_web"),
                ("b".repeat(64).as_str(), "sandcastle_epic-a_demo_hello")
            ]
        );
        let cmds = launcher.0.lock().unwrap();
        assert_eq!(cmds[0].program, PathBuf::from("docker"));
        assert_eq!(
            cmds[0].args,
            [
                "ps",
                "--all",
                "--no-trunc",
                "--filter",
                "label=sandcastle=demo",
                "--filter",
                "label=sandcastle-instance=epic-a",
                "--format",
                "{{.ID}} {{.Names}}"
            ]
        );
    }

    /// Answers `docker ps` with the job's container, `docker stop` with its
    /// name, and `docker start` with output on both streams and the exit
    /// code given; a build likewise. A `docker start --attach` of a
    /// container a `stop` has not ended since the last start attaches to
    /// that run, as Docker does with a running container: its output is the
    /// old run's, not a new one's.
    struct Scripted(std::sync::Mutex<Vec<Cmd>>, i32);

    #[async_trait]
    impl Launcher for Scripted {
        async fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
            self.0.lock().unwrap().push(cmd.clone());
            if cmd.args[0] == "ps" {
                return Ok(Output {
                    code: Some(0),
                    stdout: format!(
                        "{} sandcastle_epic-a_demo_hello_migrate\n{} sandcastle_epic-a_demo_web\n",
                        "a".repeat(64),
                        "b".repeat(64)
                    ),
                    stderr: String::new(),
                });
            }
            if cmd.args[0] == "stop" {
                return Ok(Output {
                    code: Some(0),
                    stdout: format!("{}\n", cmd.args.last().unwrap()),
                    stderr: String::new(),
                });
            }
            let cmds = self.0.lock().unwrap();
            let before = &cmds[..cmds.len() - 1];
            let starts = before.iter().filter(|c| c.args[0] == "start").count();
            let stops = before.iter().filter(|c| c.args[0] == "stop").count();
            drop(cmds);
            if cmd.args[0] == "start" && stops < starts {
                return Ok(Output {
                    code: Some(0),
                    stdout: "attached to the old run\n".into(),
                    stderr: String::new(),
                });
            }
            Ok(Output {
                code: Some(self.1),
                stdout: format!("EARLY-STDOUT\n{}", "step\n".repeat(50)),
                stderr: "LATE-STDERR\n".into(),
            })
        }
        async fn spawn(&self, _: &Cmd, _: &std::path::Path) -> anyhow::Result<String> {
            unreachable!()
        }
    }

    fn jobs(code: i32) -> (Arc<Scripted>, DockerJobs) {
        let launcher = Arc::new(Scripted(Mutex::default(), code));
        let jobs = DockerJobs {
            launcher: launcher.clone(),
            binary: "docker".into(),
            instance: "epic-a".into(),
        };
        (launcher, jobs)
    }

    const JOB: &str = "sandcastle_epic-a_demo_hello_migrate";

    #[tokio::test]
    async fn a_job_is_its_labelled_container_started_and_awaited() {
        let (launcher, jobs) = jobs(0);
        let JobRun { code, output } = jobs.run("demo", JOB).await.unwrap();
        assert_eq!(code, Some(0));
        assert!(output.starts_with("EARLY-STDOUT\n") && output.ends_with("step\nLATE-STDERR\n"));
        let cmds = launcher.0.lock().unwrap();
        assert_eq!(cmds.len(), 3);
        assert_eq!(
            cmds[0].args,
            DockerRemnants {
                launcher: launcher.clone(),
                binary: "docker".into(),
                instance: "epic-a".into(),
            }
            .command("demo")
            .args
        );
        assert_eq!(cmds[1].args, ["stop", "--time", "0", JOB]);
        assert_eq!(cmds[2].program, PathBuf::from("docker"));
        assert_eq!(cmds[2].args, ["start", "--attach", JOB]);
    }

    #[tokio::test]
    async fn a_job_a_killed_execution_left_running_is_stopped_and_run_again_to_its_end() {
        let (launcher, jobs) = jobs(0);
        // The killed execution's run: its container started, never awaited.
        launcher.0.lock().unwrap().push(jobs.command(JOB));
        let JobRun { code, output } = jobs.run("demo", JOB).await.unwrap();
        assert_eq!(code, Some(0));
        assert!(output.starts_with("EARLY-STDOUT\n"), "{output}");
        let cmds = launcher.0.lock().unwrap();
        let verbs: Vec<_> = cmds.iter().map(|c| c.args[0].as_str()).collect();
        assert_eq!(verbs, ["start", "ps", "stop", "start"]);
        assert_eq!(cmds[2].args, ["stop", "--time", "0", JOB]);
    }

    #[tokio::test]
    async fn a_job_that_exits_non_zero_returns_its_code_and_whole_output() {
        for code in [1, 42] {
            let (_, jobs) = jobs(code);
            let run = jobs.run("demo", JOB).await.unwrap();
            assert_eq!(run.code, Some(code));
            assert!(run.output.starts_with("EARLY-STDOUT\n"));
            assert!(run.output.ends_with("step\nLATE-STDERR\n"));
            assert_eq!(run.output.matches("step").count(), 50);
        }
    }

    #[tokio::test]
    async fn a_job_without_its_labelled_container_is_not_started() {
        let (launcher, jobs) = jobs(0);
        let e = jobs
            .run("demo", "sandcastle_epic-b_demo_hello_migrate")
            .await
            .unwrap_err();
        assert!(e.to_string().contains("no container"), "{e}");
        assert_eq!(launcher.0.lock().unwrap().len(), 1);
    }

    /// Records whether each command ran to its end (`run`, under the
    /// child-lifetime policy of [`crate::process::tool`]) or was spawned.
    #[derive(Default)]
    struct Ways(std::sync::Mutex<Vec<(&'static str, String)>>);

    #[async_trait]
    impl Launcher for Ways {
        async fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
            let program = cmd.program.display().to_string();
            self.0.lock().unwrap().push(("run", program));
            let stdout = match cmd.args[0].as_str() {
                "ps" => format!("{} {JOB}\n", "a".repeat(64)),
                _ => String::new(),
            };
            write_iidfile(cmd);
            Ok(Output {
                code: Some(0),
                stdout,
                stderr: String::new(),
            })
        }
        async fn spawn(&self, cmd: &Cmd, _: &std::path::Path) -> anyhow::Result<String> {
            let program = cmd.program.display().to_string();
            self.0.lock().unwrap().push(("spawn", program));
            process::identity(std::process::id())
        }
    }

    #[tokio::test]
    async fn buildx_and_docker_run_as_tools_that_die_with_the_execution_and_converge_outlives_serve()
     {
        let ways = Arc::new(Ways::default());
        let buildx = Buildx {
            launcher: ways.clone(),
            binary: "buildx".into(),
            docker: "docker".into(),
            instance: "epic-a".into(),
        };
        let dir = tempfile::tempdir().unwrap();
        buildx.build(&request(dir.path())).await.unwrap();
        let jobs = DockerJobs {
            launcher: ways.clone(),
            binary: "docker".into(),
            instance: "epic-a".into(),
        };
        jobs.run("demo", JOB).await.unwrap();
        // `tofu` runs through the same `Launcher::run` (sandcastle-iac's tests).
        let logs = tempfile::tempdir().unwrap();
        let executor = LocalExecutor {
            launcher: ways.clone(),
            exe: "/state/epic-a/bin/sandcastle".into(),
            settings: "/state/epic-a/settings.yaml".into(),
            logs: logs.path().into(),
        };
        let id = executor.start("demo", 1, "demo.1.1.k").await.unwrap();
        assert!(executor.alive(&id).await.unwrap());
        // the launch is recorded: found by its key, also once it is dead
        let found = executor.launched("demo.1.1.k").await.unwrap();
        assert_eq!(found, Launch::Execution(id));
        let ran: Vec<_> = ways.0.lock().unwrap().clone();
        let ran: Vec<_> = ran.iter().map(|(w, p)| (*w, p.as_str())).collect();
        assert_eq!(
            ran,
            [
                ("run", "buildx"),
                ("run", "docker"),
                ("run", "docker"),
                ("run", "docker"),
                ("spawn", "/state/epic-a/bin/sandcastle"),
            ]
        );
    }

    /// Writes the image ID a `buildx build` writes to its `--iidfile`.
    fn write_iidfile(cmd: &Cmd) {
        if let Some(i) = cmd.args.iter().position(|a| a == "--iidfile") {
            std::fs::write(&cmd.args[i + 1], format!("{IMAGE}\n")).unwrap();
        }
    }

    const IMAGE: &str = "sha256:5d0da3dc976460b72c77d94c8a1ad043720b0416bfc16c52c45d4847e53fadb6";

    /// A build of the context `<dir>/src/hello`, as an execution asks it.
    fn request(dir: &std::path::Path) -> BuildRequest {
        std::fs::create_dir_all(dir.join("src")).unwrap();
        BuildRequest {
            context: dir.join("src/hello"),
            dockerfile: "Dockerfile".into(),
            target: None,
            args: BTreeMap::new(),
            output: sandcastle_core::config::Output::Image,
            attempt: "0123456789abcdef0123456789abcdef".into(),
        }
    }

    #[tokio::test]
    async fn a_failed_build_returns_its_whole_output_stdout_then_stderr() {
        let dir = tempfile::tempdir().unwrap();
        let request = request(dir.path());
        for code in [0, 1] {
            let launcher = Arc::new(Scripted(Mutex::default(), code));
            let buildx = Buildx {
                launcher: launcher.clone(),
                binary: "buildx".into(),
                docker: "docker".into(),
                instance: "epic-a".into(),
            };
            std::fs::write(Buildx::iidfile(&request), format!("{IMAGE}\n")).unwrap();
            let output = match buildx.build(&request).await {
                Ok(built) => {
                    assert_eq!(built.value, IMAGE);
                    built.output
                }
                Err(e) => {
                    let failed = e.downcast_ref::<ToolFailed>().unwrap();
                    assert_eq!(failed.message, "buildx build failed");
                    failed.output.clone()
                }
            };
            assert!(output.starts_with("EARLY-STDOUT\n"), "{output}");
            assert!(output.ends_with("LATE-STDERR\n"));
            assert_eq!(output.matches("step").count(), 50);
        }
    }

    const SHA: &str = "3f9c2a6d0e1b4c5f8a7d6e5c4b3a29180716f5e4";

    /// Records each command; a build writes [`IMAGE`] to its `--iidfile`,
    /// `docker image inspect` answers the image of the tags in `images`
    /// (else Docker's "No such image"), `buildx version` its version line.
    #[derive(Default)]
    struct Recording {
        cmds: std::sync::Mutex<Vec<Cmd>>,
        images: std::sync::Mutex<BTreeMap<String, String>>,
    }

    #[async_trait]
    impl Launcher for Recording {
        async fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
            self.cmds.lock().unwrap().push(cmd.clone());
            let ok = |stdout: String| Output {
                code: Some(0),
                stdout,
                stderr: String::new(),
            };
            Ok(match cmd.args[0].as_str() {
                "build" => {
                    write_iidfile(cmd);
                    ok("#1 [internal] load build definition\n#5 DONE 0.1s\n".into())
                }
                "version" => ok("github.com/docker/buildx v0.39.1 4a5ba2a\n".into()),
                "image" => {
                    let tag = cmd.args.last().unwrap();
                    self.images.lock().unwrap().get(tag).map_or_else(
                        || Output {
                            code: Some(1),
                            stdout: "\n".into(),
                            stderr: format!("Error response from daemon: No such image: {tag}\n"),
                        },
                        |id| ok(format!("{id}\n")),
                    )
                }
                other => unreachable!("{other}"),
            })
        }
        async fn spawn(&self, _: &Cmd, _: &std::path::Path) -> anyhow::Result<String> {
            unreachable!()
        }
    }

    #[tokio::test]
    async fn buildx_builds_by_attempt_tag_with_the_configured_inputs_and_nothing_of_a_staging() {
        let launcher = Arc::new(Recording::default());
        let buildx = Buildx {
            launcher: launcher.clone(),
            binary: "/tools/buildx".into(),
            docker: "/tools/docker".into(),
            instance: "epic-a".into(),
        };
        // An execution of staging `demo` at seq 7 fetched the context into
        // its run's directory: the command names no staging all the same.
        let dir = tempfile::tempdir().unwrap();
        let run = dir.path().join("work/demo/7/run");
        let request = BuildRequest {
            dockerfile: "docker/App.Dockerfile".into(),
            target: Some("runtime".into()),
            args: BTreeMap::from([
                ("PUBLIC_URL".into(), "https://demo.staging.test".into()),
                ("MODE".into(), "staging".into()),
            ]),
            ..request(&run)
        };
        let built = buildx.build(&request).await.unwrap();
        // the digest is the image ID buildx reported, never a tag's
        assert_eq!(built.value, IMAGE);
        assert!(built.output.contains("#5 DONE"));
        let context = request.context.display().to_string();
        let iidfile = run.join("src/0123456789abcdef0123456789abcdef.iid");
        let cmd = launcher.cmds.lock().unwrap()[0].clone();
        assert_eq!(cmd.program, PathBuf::from("/tools/buildx"));
        assert_eq!(
            cmd.args,
            [
                "build",
                "--load",
                "--tag",
                "sandcastle/epic-a-i/build:0123456789abcdef0123456789abcdef",
                "--label",
                "sandcastle-instance=epic-a",
                "--iidfile",
                iidfile.to_str().unwrap(),
                "--file",
                &format!("{context}/docker/App.Dockerfile"),
                "--target",
                "runtime",
                "--build-arg",
                "MODE=staging",
                "--build-arg",
                "PUBLIC_URL=https://demo.staging.test",
                &context,
            ]
        );
        // nothing of the staging in its tag, its labels or its arguments
        // other than the context's path
        let named: Vec<_> = cmd.args.iter().filter(|a| a.contains("demo/7")).collect();
        assert_eq!(
            named,
            [
                &iidfile.display().to_string(),
                &format!("{context}/docker/App.Dockerfile"),
                &context
            ]
        );
        assert!(cmd.args.iter().all(|a| !a.contains(SHA)));
        assert!(cmd.env.is_empty());

        // An attempt is found by its tag: finished (its image ID, no
        // output: the daemon keeps none) or absent.
        let tag = buildx.tag("0123456789abcdef0123456789abcdef");
        launcher
            .images
            .lock()
            .unwrap()
            .insert(tag.clone(), IMAGE.into());
        assert_eq!(
            buildx
                .find("0123456789abcdef0123456789abcdef")
                .await
                .unwrap(),
            Attempt::Finished {
                digest: IMAGE.into(),
                output: None
            }
        );
        assert_eq!(buildx.find("ffff").await.unwrap(), Attempt::Absent);
        assert_eq!(
            buildx.version().await.unwrap(),
            "github.com/docker/buildx v0.39.1 4a5ba2a"
        );
        let cmds = launcher.cmds.lock().unwrap();
        assert_eq!(cmds[1].program, PathBuf::from("/tools/docker"));
        assert_eq!(
            cmds[1].args,
            ["image", "inspect", "--format", "{{.Id}}", &tag]
        );
        assert_eq!(cmds[3].program, PathBuf::from("/tools/buildx"));
        assert_eq!(cmds[3].args, ["version"]);

        // An instance ending in `-` still gives a valid tag.
        let buildx = Buildx {
            instance: "review-".into(),
            ..buildx
        };
        let tag = buildx.tag("ab12");
        assert_eq!(tag, "sandcastle/review--i/build:ab12");
        let path = tag.split(':').next().unwrap();
        assert!(
            path.split('/')
                .all(|c| c.ends_with(|c: char| c.is_ascii_alphanumeric())),
            "{tag}"
        );
    }

    /// `serve` and every execution build their HTTP clients at start: with
    /// the TLS backend oci-client brings into the workspace, each still
    /// builds (a missing crypto provider panics there).
    #[test]
    fn the_http_clients_build() {
        HttpProber::new().unwrap();
        let _ = crate::registry::OciRegistry::new(Some("127.0.0.1:1".into()), "epic-a");
    }

    #[tokio::test]
    async fn an_asset_build_exports_its_target_stage_into_a_directory_and_makes_no_image() {
        let launcher = Arc::new(Recording::default());
        let buildx = Buildx {
            launcher: launcher.clone(),
            binary: "/tools/buildx".into(),
            docker: "/tools/docker".into(),
            instance: "epic-a".into(),
        };
        let dir = tempfile::tempdir().unwrap();
        let run = dir.path().join("work/demo/7/run");
        let request = BuildRequest {
            target: Some("assets".into()),
            args: BTreeMap::from([("STAGING".into(), "demo".into())]),
            output: sandcastle_core::config::Output::Assets,
            ..request(&run)
        };
        let built = buildx.build(&request).await.unwrap();
        // the files are in the attempt's own directory, beside the context
        let exported = run.join("src/0123456789abcdef0123456789abcdef.assets");
        assert_eq!(built.value, exported.display().to_string());
        assert!(built.output.contains("#5 DONE"));
        let context = request.context.display().to_string();
        let cmd = launcher.cmds.lock().unwrap()[0].clone();
        assert_eq!(cmd.program, PathBuf::from("/tools/buildx"));
        // no --load, tag, label or iidfile: no image is made
        assert_eq!(
            cmd.args,
            [
                "build",
                "--output",
                &format!("type=local,dest={}", exported.display()),
                "--file",
                &format!("{context}/Dockerfile"),
                "--target",
                "assets",
                "--build-arg",
                "STAGING=demo",
                &context,
            ]
        );
    }

    #[tokio::test]
    async fn a_find_fails_when_docker_does_not_answer() {
        let buildx = Buildx {
            launcher: Arc::new(Scripted(Mutex::default(), 1)),
            binary: "buildx".into(),
            docker: "docker".into(),
            instance: "epic-a".into(),
        };
        let e = buildx.find("ab12").await.unwrap_err();
        assert!(e.to_string().contains("docker image inspect failed"), "{e}");
    }

    /// A Docker daemon's image store, as documented: `image ls` lists one
    /// line per tag of the images its label filter matches; `image rm <tag>`
    /// removes that tag, the image with its last one, and refuses a tag in
    /// `refused`; a missing tag is "No such image".
    #[derive(Default)]
    struct Daemon {
        cmds: std::sync::Mutex<Vec<Cmd>>,
        /// ID, instance label, tags.
        images: std::sync::Mutex<Vec<(String, String, Vec<String>)>>,
        refused: std::sync::Mutex<BTreeSet<String>>,
    }

    #[async_trait]
    impl Launcher for Daemon {
        async fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
            self.cmds.lock().unwrap().push(cmd.clone());
            let args: Vec<_> = cmd.args.iter().map(String::as_str).collect();
            let mut images = self.images.lock().unwrap();
            let (code, stdout, stderr) = match args[..] {
                [
                    "image",
                    "ls",
                    "--no-trunc",
                    "--filter",
                    filter,
                    "--format",
                    "{{.ID}} {{.Repository}}:{{.Tag}}",
                ] => {
                    let mut out = String::new();
                    for (id, instance, tags) in images.iter() {
                        if filter != format!("label=sandcastle-instance={instance}") {
                            continue;
                        }
                        for tag in tags {
                            writeln!(out, "{id} {tag}").unwrap();
                        }
                        if tags.is_empty() {
                            writeln!(out, "{id} <none>:<none>").unwrap();
                        }
                    }
                    (0, out, String::new())
                }
                ["image", "rm", tag] => {
                    assert!(!tag.starts_with("sha256:"), "removed by ID: {tag}");
                    let found = images
                        .iter()
                        .position(|(_, _, tags)| tags.iter().any(|t| t == tag));
                    match found {
                        None => (
                            1,
                            String::new(),
                            format!("Error response from daemon: No such image: {tag}\n"),
                        ),
                        Some(_) if self.refused.lock().unwrap().contains(tag) => (
                            1,
                            String::new(),
                            format!(
                                "Error response from daemon: conflict: unable to remove repository reference \"{tag}\" (must force)\n"
                            ),
                        ),
                        Some(i) => {
                            images[i].2.retain(|t| t != tag);
                            if images[i].2.is_empty() {
                                images.remove(i);
                            }
                            (0, format!("Untagged: {tag}\n"), String::new())
                        }
                    }
                }
                _ => panic!("not a documented use of the image store: {args:?}"),
            };
            drop(images);
            Ok(Output {
                code: Some(code),
                stdout,
                stderr,
            })
        }
        async fn spawn(&self, _: &Cmd, _: &std::path::Path) -> anyhow::Result<String> {
            unreachable!()
        }
    }

    #[tokio::test]
    async fn the_image_store_lists_this_instances_images_and_untags_only_the_tags_asked() {
        let issued = |a: &str| format!("sandcastle/epic-a-i/build:{a}");
        let daemon = Arc::new(Daemon::default());
        *daemon.images.lock().unwrap() = vec![
            (
                "sha256:aa".into(),
                "epic-a".into(),
                vec![issued("1"), issued("mine")],
            ),
            ("sha256:bb".into(), "epic-a".into(), vec![issued("2")]),
            (
                "sha256:cc".into(),
                "epic-b".into(),
                vec!["sandcastle/epic-b-i/build:3".into()],
            ),
            ("sha256:dd".into(), "epic-a".into(), vec![]),
            ("sha256:ee".into(), "epic-a".into(), vec![issued("5")]),
        ];
        daemon.refused.lock().unwrap().insert(issued("2"));
        let images = DockerImages {
            launcher: daemon.clone(),
            binary: "docker".into(),
            instance: "epic-a".into(),
        };
        let listed = images.list().await.unwrap();
        let ids: Vec<_> = listed.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["sha256:aa", "sha256:bb", "sha256:dd", "sha256:ee"]);
        assert_eq!(listed[0].tags, [issued("1"), issued("mine")]);
        assert_eq!(listed[2].tags, Vec::<String>::new());

        // The issued tag goes, the hand tag in the same repository stays.
        assert!(images.untag(&issued("1")).await.unwrap());
        // A refusal is that image's error; the next untag goes on.
        let e = images.untag(&issued("2")).await.unwrap_err();
        assert!(e.to_string().contains("docker image rm failed"), "{e}");
        assert!(images.untag(&issued("5")).await.unwrap());
        // A tag already gone is no error.
        assert!(!images.untag(&issued("5")).await.unwrap());

        let listed = images.list().await.unwrap();
        let left: Vec<_> = listed
            .iter()
            .map(|i| (i.id.as_str(), i.tags.clone()))
            .collect();
        assert_eq!(
            left,
            [
                ("sha256:aa", vec![issued("mine")]),
                ("sha256:bb", vec![issued("2")]),
                ("sha256:dd", vec![])
            ]
        );
        let cmds = daemon.cmds.lock().unwrap();
        let removals: Vec<_> = cmds.iter().filter(|c| c.args[1] == "rm").collect();
        assert_eq!(removals.len(), 4);
        for cmd in removals {
            assert_eq!(cmd.program, PathBuf::from("docker"));
            assert_eq!(
                cmd.args.len(),
                3,
                "by one tag, never forced: {:?}",
                cmd.args
            );
        }
        assert_eq!(cmds[1].args, ["image", "rm", &issued("1")]);
    }

    #[test]
    fn the_converge_argv_names_the_settings_and_the_staging() {
        let executor = LocalExecutor {
            launcher: Arc::new(Never),
            exe: "/state/epic-a/bin/sandcastle".into(),
            settings: "/state/epic-a/settings.yaml".into(),
            logs: "/state/epic-a/data/logs".into(),
        };
        let cmd = executor.command("demo", 1, "demo.1.1.k");
        assert_eq!(cmd.program, PathBuf::from("/state/epic-a/bin/sandcastle"));
        assert_eq!(
            cmd.args,
            [
                "converge",
                "--settings",
                "/state/epic-a/settings.yaml",
                "--name",
                "demo",
                "--seq",
                "1",
                "--launch",
                "demo.1.1.k"
            ]
        );
    }

    /// A launcher killed on entry to its spawn: it sees what a pass would
    /// find of the launch then (the mark already on disk), and the spawn
    /// never happens (it fails).
    struct KilledAtSpawn {
        logs: PathBuf,
        seen: std::sync::Mutex<Option<Launch>>,
    }

    #[async_trait]
    impl Launcher for KilledAtSpawn {
        async fn run(&self, _: &Cmd) -> anyhow::Result<Output> {
            unreachable!()
        }
        async fn spawn(&self, cmd: &Cmd, _: &std::path::Path) -> anyhow::Result<String> {
            let key = cmd.args.last().unwrap();
            let found = executor(Arc::new(Never), &self.logs).launched(key).await?;
            *self.seen.lock().unwrap() = Some(found);
            anyhow::bail!("the launcher was killed before the spawn")
        }
    }

    fn executor(launcher: Arc<dyn Launcher>, logs: &std::path::Path) -> LocalExecutor {
        LocalExecutor {
            launcher,
            exe: "/state/epic-a/bin/sandcastle".into(),
            settings: "/state/epic-a/settings.yaml".into(),
            logs: logs.into(),
        }
    }

    #[tokio::test]
    async fn a_launch_is_marked_before_its_spawn_and_costs_its_start_from_then_on() {
        let data = tempfile::tempdir().unwrap();
        // not there yet: the first start creates it with `launches`
        let logs = &data.path().join("data/logs");
        // nothing in `launches` for the key: killed before the mark
        let never = executor(Arc::new(Never), logs);
        assert_eq!(
            never.launched("demo.1.1.k").await.unwrap(),
            Launch::NotBegun
        );
        let killed = Arc::new(KilledAtSpawn {
            logs: logs.clone(),
            seen: Mutex::default(),
        });
        let e = executor(killed.clone(), logs)
            .start("demo", 1, "demo.1.1.k")
            .await
            .unwrap_err();
        assert!(e.to_string().contains("killed"), "{e}");
        // the mark was on disk when the spawn began; with the spawn failed
        // after it, the start is still used
        assert_eq!(*killed.seen.lock().unwrap(), Some(Launch::Lost));
        assert_eq!(never.launched("demo.1.1.k").await.unwrap(), Launch::Lost);
        assert_eq!(
            never.launched("demo.1.1.other").await.unwrap(),
            Launch::NotBegun
        );
    }

    #[tokio::test]
    async fn a_launch_cut_short_after_its_spawn_is_its_live_child_or_lost() {
        let logs = tempfile::tempdir().unwrap();
        let launches = logs.path().join("launches");
        std::fs::create_dir_all(&launches).unwrap();
        let executor = executor(Arc::new(Never), logs.path());
        // the windows after the spawn: the mark alone (killed before the
        // id record), the mark and its `.tmp` (killed before the rename)
        for tmp in [false, true] {
            for child in ["live", "killed", "absent"] {
                let key = format!("demo.1.{tmp}-{child}.{}", std::process::id());
                std::fs::write(launches.join(&key), "").unwrap();
                let mut spawned = (child != "absent").then(|| {
                    std::process::Command::new("sh")
                        .args(["-c", "read _", "sh", "--launch", &key])
                        .stdin(std::process::Stdio::piped())
                        .spawn()
                        .unwrap()
                });
                let id = spawned.as_ref().map(|c| process::identity(c.id()).unwrap());
                if tmp {
                    let id = id.clone().unwrap_or_else(|| "4194304@1".into());
                    std::fs::write(launches.join(format!("{key}.tmp")), id).unwrap();
                }
                if child == "killed" {
                    let c = spawned.as_mut().unwrap();
                    c.kill().unwrap();
                    c.wait().unwrap();
                }
                let expected = match child {
                    "live" => Launch::Execution(id.unwrap()),
                    _ => Launch::Lost,
                };
                let found = executor.launched(&key).await.unwrap();
                assert_eq!(found, expected, "{key}");
                if let Some(mut c) = spawned.filter(|_| child == "live") {
                    drop(c.stdin.take());
                    c.wait().unwrap();
                }
            }
        }
    }
}
