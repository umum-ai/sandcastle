//! `buildx` and `docker image inspect` as the local `Buildx` runs them, on
//! the builder double: the real adapter's commands, parsed back into the
//! build the double makes.

use std::{
    fmt::Write as _,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use sandcastle_core::{
    config::Output as Kind,
    process::{Cmd, Launcher, Output, ToolFailed},
    providers::{BuildLog, BuildRequest, Builder},
};

use sandcastle_core::providers::Secrets;
use sandcastle_local::adapters::Buildx;

use super::FakeBuilder;

/// The launcher of the local `Buildx`: `buildx build` builds on
/// [`FakeBuilder`] what its arguments ask (its context, Dockerfile, target,
/// build arguments, output and attempt) and writes the image's ID to its
/// `--iidfile`; `docker image inspect` answers the ID of the image the
/// Docker double holds under the tag, else `No such image`; `buildx version` the double's
/// version. Every command is recorded with its environment. With `prints`,
/// a build prints each value of its environment into its output, as a
/// careless `RUN` that echoes a mounted secret does.
pub struct BuildxCli {
    pub fake: Arc<FakeBuilder>,
    pub cmds: Mutex<Vec<Cmd>>,
    pub prints: Mutex<bool>,
}

impl BuildxCli {
    pub fn new(fake: Arc<FakeBuilder>) -> Self {
        Self {
            fake,
            cmds: Mutex::default(),
            prints: Mutex::default(),
        }
    }

    /// The `buildx build` commands run so far.
    #[allow(
        dead_code,
        reason = "only the server's tests read it; the CLI's, which include this file, do not"
    )]
    pub fn builds(&self) -> Vec<Cmd> {
        let cmds = self.cmds.lock().unwrap();
        cmds.iter()
            .filter(|c| c.args.first().is_some_and(|a| a == "build"))
            .cloned()
            .collect()
    }

    /// The build `args` ask for.
    fn request(args: &[String]) -> BuildRequest {
        let value = |flag: &str| {
            let at = args.iter().position(|a| a == flag);
            at.map(|i| args[i + 1].clone())
        };
        let values = |flag: &str| -> Vec<String> {
            let pairs = args.windows(2).filter(|w| w[0] == flag);
            pairs.map(|w| w[1].clone()).collect()
        };
        let context = PathBuf::from(args.last().unwrap());
        let file = PathBuf::from(value("--file").unwrap());
        let dockerfile = file.strip_prefix(&context).unwrap().display().to_string();
        // an asset build's attempt names its export directory, an image's its tag
        let (output, attempt) = value("--output").map_or_else(
            || {
                let tag = value("--tag").unwrap();
                (Kind::Image, tag.rsplit(':').next().unwrap().to_owned())
            },
            |output| {
                let dest = output.strip_prefix("type=local,dest=").unwrap();
                let name = PathBuf::from(dest).file_name().unwrap().to_owned();
                let name = name.to_string_lossy();
                (
                    Kind::Assets,
                    name.strip_suffix(".assets").unwrap().to_owned(),
                )
            },
        );
        let pair = |v: &String, sep: &str| {
            let (k, v) = v.split_once(sep).unwrap();
            (k.to_owned(), v.to_owned())
        };
        let secrets = values("--secret");
        let secrets = secrets.iter().map(|s| {
            let (id, env) = s.split_once(',').unwrap();
            (id.strip_prefix("id=").unwrap().into(), env.into())
        });
        BuildRequest {
            source: None,
            context,
            dockerfile,
            target: value("--target"),
            args: values("--build-arg").iter().map(|v| pair(v, "=")).collect(),
            output,
            attempt,
            inc: String::new(),
            destination: None,
            secrets: secrets.collect(),
        }
    }

    async fn build(&self, cmd: &Cmd) -> anyhow::Result<Output> {
        let args = &cmd.args;
        let request = Self::request(args);
        let mut printed = String::new();
        if *self.prints.lock().unwrap() {
            for value in cmd.env.values() {
                writeln!(printed, "#4 echo {value}").unwrap();
            }
        }
        match self.fake.build(&request).await {
            Ok((digest, log)) => {
                let BuildLog::Output(log) = log else {
                    unreachable!("a local build gives its output")
                };
                let iidfile = args.iter().position(|a| a == "--iidfile");
                if let Some(i) = iidfile {
                    std::fs::write(&args[i + 1], format!("{digest}\n"))?;
                }
                Ok(ran(0, format!("{log}{printed}")))
            }
            Err(e) => match e.downcast::<ToolFailed>() {
                Ok(failed) => Ok(ran(1, format!("{}{printed}", failed.output))),
                Err(e) => Err(e),
            },
        }
    }
}

const fn ran(code: i32, stdout: String) -> Output {
    Output {
        code: Some(code),
        stdout,
        stderr: String::new(),
    }
}

#[async_trait]
impl Launcher for BuildxCli {
    async fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
        self.cmds.lock().unwrap().push(cmd.clone());
        let args: Vec<&str> = cmd.args.iter().map(String::as_str).collect();
        match args[..] {
            ["version"] => Ok(ran(0, self.fake.version().await? + "\n")),
            ["image", "inspect", "--format", "{{.Id}}", tag] => {
                let images = self.fake.docker.image_ls(&self.fake.instance);
                match images.into_iter().find(|i| i.tags.iter().any(|t| t == tag)) {
                    Some(image) => Ok(ran(0, image.id + "\n")),
                    None => Ok(Output {
                        code: Some(1),
                        stdout: String::new(),
                        stderr: format!("Error response from daemon: No such image: {tag}\n"),
                    }),
                }
            }
            ["build", ..] => self.build(cmd).await,
            _ => anyhow::bail!("no such command here: {:?}", cmd.args),
        }
    }

    async fn spawn(&self, cmd: &Cmd, _: &std::path::Path) -> anyhow::Result<String> {
        anyhow::bail!("nothing is spawned here: {:?}", cmd.args)
    }
}

/// The launcher of the local `Buildx` on `fake`, and what the harness
/// builds with: that `Buildx` (reading the env file `secrets`) with
/// `buildx`, else `fake` itself.
pub fn build_with(
    fake: &Arc<FakeBuilder>,
    instance: &str,
    secrets: Arc<dyn Secrets>,
    buildx: bool,
) -> (Arc<BuildxCli>, Arc<dyn Builder>) {
    let cli = Arc::new(BuildxCli::new(fake.clone()));
    if !buildx {
        return (cli, fake.clone());
    }
    let builder = Buildx {
        launcher: cli.clone(),
        binary: "buildx".into(),
        docker: "docker".into(),
        instance: instance.into(),
        secrets,
    };
    (cli, Arc::new(builder))
}
