//! The local Executor, Builder, migration jobs, Prober, remnant check and
//! state backend.

use std::{path::PathBuf, sync::Arc};

use async_trait::async_trait;
use sandcastle_core::{
    process::{Cmd, Launcher},
    providers::{
        BuildRequest, Builder, Executor, JobRun, Jobs, Logged, ProbeResponse, Prober, Remnants,
        StateBackend, StateLock,
    },
};

use crate::process;

/// Starts `sandcastle converge` as a child process of `serve` (or of
/// `sandcastle reconcile`), which it outlives; an execution's id is its
/// process id with its start time ([`process::identity`]). Each launch is
/// recorded under `<logs>/launches/<key>` with that id, so a launch is found
/// by its key also once its execution is dead; its key is in its argv
/// (`--launch`) too, where [`process::launched`] finds a live one launched
/// just before its record was written.
pub struct LocalExecutor {
    pub launcher: Arc<dyn Launcher>,
    /// The running binary (`std::env::current_exe()`): stack-down finds
    /// every process of the instance by its path.
    pub exe: PathBuf,
    pub config: PathBuf,
    /// Each execution logs to `<logs>/<name>-<seq>.log`.
    pub logs: PathBuf,
}

impl LocalExecutor {
    pub fn command(&self, name: &str, seq: u64, key: &str) -> Cmd {
        Cmd::new(&self.exe).args([
            "converge".into(),
            "--config".into(),
            self.config.display().to_string(),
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
        let log = self.logs.join(format!("{name}-{seq}.log"));
        let pid = self
            .launcher
            .spawn(&self.command(name, seq, key), &log)
            .await?;
        // A child that died at once is still a zombie here: its stat is there.
        let id = process::identity(pid)?;
        let launches = self.logs.join("launches");
        std::fs::create_dir_all(&launches)?;
        // Published whole by a rename: a launcher killed mid-write leaves
        // only the `.tmp`, never a record without its id.
        let tmp = launches.join(format!("{key}.tmp"));
        std::fs::write(&tmp, &id)?;
        std::fs::rename(&tmp, launches.join(key))?;
        Ok(id)
    }

    async fn alive(&self, id: &str) -> anyhow::Result<bool> {
        process::alive(id)
    }

    async fn launched(&self, key: &str) -> anyhow::Result<Option<String>> {
        // shortcut: a launcher killed between the spawn and this record,
        // its execution dead too before anyone recorded it, leaves no trace:
        // that start is not counted. A double fault in a window of a write.
        match std::fs::read_to_string(self.logs.join("launches").join(key)) {
            // A record that holds no execution id is none.
            Ok(id) if process::alive(&id).is_ok() => Ok(Some(id)),
            Ok(_) => process::launched(key),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => process::launched(key),
            Err(e) => Err(e.into()),
        }
    }
}

/// Builds with standalone `buildx` against the local Docker daemon and loads
/// the image there. Parallel executions build on the same (default) builder
/// at once: BuildKit runs concurrent builds and shares its cache between
/// them, and each build loads its own tag (see [`Buildx::tag`]).
pub struct Buildx {
    pub launcher: Arc<dyn Launcher>,
    pub binary: String,
    /// The instance key (`EPIC_ID`).
    pub instance: String,
}

impl Buildx {
    /// One tag per instance, staging, service and seq, so no two meet
    /// (`/` is in none of them). The fixed `-i` and `-s` suffixes keep a
    /// component valid when the instance or name ends in `-`, which Docker
    /// refuses at the end of a path component.
    pub fn tag(&self, request: &BuildRequest) -> String {
        format!(
            "sandcastle/{}-i/{}-s/{}:{}",
            self.instance, request.name, request.service, request.seq
        )
    }

    pub fn command(&self, request: &BuildRequest) -> Cmd {
        let mut cmd = Cmd::new(&self.binary).args([
            "build".into(),
            "--load".into(),
            "--tag".into(),
            self.tag(request),
            "--label".into(),
            format!("sandcastle={}", request.name),
            "--label".into(),
            format!("sandcastle-instance={}", self.instance),
            "--file".into(),
            request
                .context
                .join(&request.dockerfile)
                .display()
                .to_string(),
        ]);
        for (key, value) in &request.args {
            cmd = cmd.args(["--build-arg".into(), format!("{key}={value}")]);
        }
        cmd.args([request.context.display().to_string()])
    }
}

#[async_trait]
impl Builder for Buildx {
    async fn build(&self, request: &BuildRequest) -> anyhow::Result<Logged<String>> {
        let out = self
            .launcher
            .run(&self.command(request))
            .await?
            .check("buildx build")?;
        Ok(Logged {
            value: self.tag(request),
            output: out.combined(),
        })
    }
}

/// Lists the containers of the local Docker daemon, running or not, that
/// carry both `sandcastle=<name>` and `sandcastle-instance=<instance>`. Images
/// carry the same labels and are not remnants: `docker ps` lists none.
pub struct DockerRemnants {
    pub launcher: Arc<dyn Launcher>,
    pub binary: String,
    pub instance: String,
}

impl DockerRemnants {
    pub fn command(&self, name: &str) -> Cmd {
        // Docker matches a container only when every `label` filter holds.
        Cmd::new(&self.binary).args([
            "ps".into(),
            "--all".into(),
            "--filter".into(),
            format!("label=sandcastle={name}"),
            "--filter".into(),
            format!("label=sandcastle-instance={}", self.instance),
            "--format".into(),
            "{{.Names}}".into(),
        ])
    }
}

#[async_trait]
impl Remnants for DockerRemnants {
    async fn containers(&self, name: &str) -> anyhow::Result<Vec<String>> {
        let out = self
            .launcher
            .run(&self.command(name))
            .await?
            .check("docker ps")?;
        Ok(out
            .stdout
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_owned)
            .collect())
    }
}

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

    pub fn command(&self, job: &str) -> Cmd {
        Cmd::new(&self.binary).args(["start", "--attach", job])
    }

    /// Stops the job's container at once: a migration is replay-safe.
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
            .any(|c| c == job)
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

/// The `local` tofu backend's state files, `<state_dir>/<name>.tfstate`. Its
/// lock is an OS lock (`fcntl`) on the state file, which dies with the
/// process that took it; the lock info file a killed `tofu` leaves behind is
/// no obstacle to the next run. So no lock of a dead execution is ever
/// reported; a lock a live process holds is, and is never released here.
pub struct LocalState {
    pub state_dir: PathBuf,
}

#[async_trait]
impl StateBackend for LocalState {
    async fn lock(&self, name: &str) -> anyhow::Result<Option<StateLock>> {
        let file = self.state_dir.join(format!("{name}.tfstate"));
        let Some(pid) = process::locker(&file)? else {
            return Ok(None);
        };
        Ok(Some(StateLock {
            id: file.display().to_string(),
            generation: 0,
            holder: format!("process {pid}"),
        }))
    }

    async fn release(&self, _: &str, _: u64) -> anyhow::Result<bool> {
        Ok(false)
    }
}

/// GETs a probe's URL. It has no timer of its own: the core bounds each
/// attempt on the injected clock and drops it at the bound.
pub struct HttpProber(reqwest::Client);

impl HttpProber {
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use sandcastle_core::process::{Output, ToolFailed};

    struct Never;

    #[async_trait]
    impl Launcher for Never {
        async fn run(&self, _: &Cmd) -> anyhow::Result<Output> {
            unreachable!()
        }
        async fn spawn(&self, _: &Cmd, _: &std::path::Path) -> anyhow::Result<u32> {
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
                stdout: "sandcastle_epic-a_demo_web\nsandcastle_epic-a_demo_hello\n".into(),
                stderr: String::new(),
            })
        }
        async fn spawn(&self, _: &Cmd, _: &std::path::Path) -> anyhow::Result<u32> {
            unreachable!()
        }
    }

    #[tokio::test]
    async fn the_remnant_check_lists_containers_by_both_labels() {
        let launcher = Arc::new(Ps(Default::default()));
        let remnants = DockerRemnants {
            launcher: launcher.clone(),
            binary: "docker".into(),
            instance: "epic-a".into(),
        };
        assert_eq!(
            remnants.containers("demo").await.unwrap(),
            ["sandcastle_epic-a_demo_web", "sandcastle_epic-a_demo_hello"]
        );
        let cmds = launcher.0.lock().unwrap();
        assert_eq!(cmds[0].program, PathBuf::from("docker"));
        assert_eq!(
            cmds[0].args,
            [
                "ps",
                "--all",
                "--filter",
                "label=sandcastle=demo",
                "--filter",
                "label=sandcastle-instance=epic-a",
                "--format",
                "{{.Names}}"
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
                    stdout: "sandcastle_epic-a_demo_hello_migrate\nsandcastle_epic-a_demo_web\n"
                        .into(),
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
        async fn spawn(&self, _: &Cmd, _: &std::path::Path) -> anyhow::Result<u32> {
            unreachable!()
        }
    }

    fn jobs(code: i32) -> (Arc<Scripted>, DockerJobs) {
        let launcher = Arc::new(Scripted(Default::default(), code));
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
                "ps" => format!("{JOB}\n"),
                _ => String::new(),
            };
            Ok(Output {
                code: Some(0),
                stdout,
                stderr: String::new(),
            })
        }
        async fn spawn(&self, cmd: &Cmd, _: &std::path::Path) -> anyhow::Result<u32> {
            let program = cmd.program.display().to_string();
            self.0.lock().unwrap().push(("spawn", program));
            Ok(std::process::id())
        }
    }

    #[tokio::test]
    async fn buildx_and_docker_run_as_tools_that_die_with_the_execution_and_converge_outlives_serve()
     {
        let ways = Arc::new(Ways::default());
        let buildx = Buildx {
            launcher: ways.clone(),
            binary: "buildx".into(),
            instance: "epic-a".into(),
        };
        let request = BuildRequest {
            name: "demo".into(),
            seq: 1,
            service: "hello".into(),
            context: "/ctx".into(),
            dockerfile: "Dockerfile".into(),
            args: BTreeMap::new(),
        };
        buildx.build(&request).await.unwrap();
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
            config: "/state/epic-a/config.yaml".into(),
            logs: logs.path().into(),
        };
        let id = executor.start("demo", 1, "demo.1.1.k").await.unwrap();
        assert!(executor.alive(&id).await.unwrap());
        // the launch is recorded: found by its key, also once it is dead
        let found = executor.launched("demo.1.1.k").await.unwrap();
        assert_eq!(found.as_ref(), Some(&id));
        assert_eq!(executor.launched("demo.1.1.other").await.unwrap(), None);
        // a publication cut short leaves its `.tmp` (or, written in place, an
        // empty record): no malformed id, the launch is not found
        let launches = logs.path().join("launches");
        std::fs::write(launches.join("demo.1.2.k.tmp"), "").unwrap();
        assert_eq!(executor.launched("demo.1.2.k").await.unwrap(), None);
        std::fs::write(launches.join("demo.1.2.k"), "").unwrap();
        assert_eq!(executor.launched("demo.1.2.k").await.unwrap(), None);
        let ways = ways.0.lock().unwrap();
        let ran: Vec<_> = ways.iter().map(|(w, p)| (*w, p.as_str())).collect();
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

    #[tokio::test]
    async fn a_failed_build_returns_its_whole_output_stdout_then_stderr() {
        let request = BuildRequest {
            name: "demo".into(),
            seq: 1,
            service: "hello".into(),
            context: "/ctx".into(),
            dockerfile: "Dockerfile".into(),
            args: BTreeMap::new(),
        };
        for code in [0, 1] {
            let buildx = Buildx {
                launcher: Arc::new(Scripted(Default::default(), code)),
                binary: "buildx".into(),
                instance: "epic-a".into(),
            };
            let output = match buildx.build(&request).await {
                Ok(built) => {
                    assert_eq!(built.value, buildx.tag(&request));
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

    #[test]
    fn the_buildx_invocation_carries_no_sha_and_labels_the_image() {
        let buildx = Buildx {
            launcher: Arc::new(Never),
            binary: "buildx".into(),
            instance: "epic-a".into(),
        };
        let request = BuildRequest {
            name: "demo".into(),
            seq: 1,
            service: "hello".into(),
            context: format!("/data/work/demo/1/src/hello-{SHA}").into(),
            dockerfile: "Dockerfile".into(),
            args: BTreeMap::from([("MODE".into(), "staging".into())]),
        };
        let cmd = buildx.command(&request);
        let context = request.context.display().to_string();
        assert_eq!(
            cmd.args,
            [
                "build",
                "--load",
                "--tag",
                "sandcastle/epic-a-i/demo-s/hello:1",
                "--label",
                "sandcastle=demo",
                "--label",
                "sandcastle-instance=epic-a",
                "--file",
                &format!("{context}/Dockerfile"),
                "--build-arg",
                "MODE=staging",
                &context,
            ]
        );
        let build_args: Vec<_> = cmd
            .args
            .windows(2)
            .filter(|w| w[0] == "--build-arg")
            .collect();
        assert!(build_args.iter().all(|w| !w[1].contains(SHA)));
        assert!(cmd.env.is_empty());

        // An instance or a name ending in `-` still gives a valid tag: no path
        // component ends in a separator.
        let buildx = Buildx {
            instance: "review-".into(),
            ..buildx
        };
        let request = BuildRequest {
            name: "a-".into(),
            ..request
        };
        let tag = buildx.tag(&request);
        assert_eq!(tag, "sandcastle/review--i/a--s/hello:1");
        let path = tag.split(':').next().unwrap();
        assert!(
            path.split('/')
                .all(|c| c.ends_with(|c: char| c.is_ascii_alphanumeric())),
            "{tag}"
        );
    }

    #[test]
    fn the_converge_argv_names_the_config_and_the_staging() {
        let executor = LocalExecutor {
            launcher: Arc::new(Never),
            exe: "/state/epic-a/bin/sandcastle".into(),
            config: "/state/epic-a/config.yaml".into(),
            logs: "/state/epic-a/data/logs".into(),
        };
        let cmd = executor.command("demo", 1, "demo.1.1.k");
        assert_eq!(cmd.program, PathBuf::from("/state/epic-a/bin/sandcastle"));
        assert_eq!(
            cmd.args,
            [
                "converge",
                "--config",
                "/state/epic-a/config.yaml",
                "--name",
                "demo",
                "--seq",
                "1",
                "--launch",
                "demo.1.1.k"
            ]
        );
    }
}
