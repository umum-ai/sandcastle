//! The local Executor, Builder, Prober and remnant check.

use std::{path::PathBuf, sync::Arc};

use async_trait::async_trait;
use sandcastle_core::{
    process::{Cmd, Launcher},
    providers::{BuildRequest, Builder, Executor, ProbeResponse, Prober, Remnants},
};

/// Starts `sandcastle converge` as a child process of `serve`.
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
    pub fn command(&self, name: &str, seq: u64) -> Cmd {
        Cmd::new(&self.exe).args([
            "converge".into(),
            "--config".into(),
            self.config.display().to_string(),
            "--name".into(),
            name.into(),
            "--seq".into(),
            seq.to_string(),
        ])
    }
}

#[async_trait]
impl Executor for LocalExecutor {
    async fn start(&self, name: &str, seq: u64) -> anyhow::Result<()> {
        let log = self.logs.join(format!("{name}-{seq}.log"));
        self.launcher.spawn(&self.command(name, seq), &log).await
    }
}

/// Builds with standalone `buildx` against the local Docker daemon and loads
/// the image there.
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
    async fn build(&self, request: &BuildRequest) -> anyhow::Result<String> {
        self.launcher
            .run(&self.command(request))
            .await?
            .check("buildx build")?;
        Ok(self.tag(request))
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
    use sandcastle_core::process::Output;

    struct Never;

    #[async_trait]
    impl Launcher for Never {
        async fn run(&self, _: &Cmd) -> anyhow::Result<Output> {
            unreachable!()
        }
        async fn spawn(&self, _: &Cmd, _: &std::path::Path) -> anyhow::Result<()> {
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
                success: true,
                stdout: "sandcastle_epic-a_demo_web\nsandcastle_epic-a_demo_hello\n".into(),
                stderr: String::new(),
            })
        }
        async fn spawn(&self, _: &Cmd, _: &std::path::Path) -> anyhow::Result<()> {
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
        let cmd = executor.command("demo", 1);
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
                "1"
            ]
        );
    }
}
