//! The Builder: images and asset bundles built with `docker buildx`.

use std::sync::Arc;

use async_trait::async_trait;
use sandcastle_core::{
    config::Output,
    process::{self, Cmd, Launcher},
    providers::{Attempt, BuildLog, BuildRequest, Builder, EnvSecret, Secrets},
};

/// Builds with standalone `buildx` against the local Docker daemon.
///
/// Builds with standalone `buildx` against the local Docker daemon and loads
/// the image there. Parallel executions build on the same (default) builder
/// at once: `BuildKit` runs concurrent builds and shares its cache between
/// them. A build is tagged with its attempt alone and labelled with the
/// instance (which `stack-down` removes images by), never with a staging.
/// An `assets` build exports its target stage's files into a directory instead.
/// A local build dies with its execution. A successor either finds the
/// finished image under its attempt tag or has to build again.
/// Each build secret is read from the instance's env file when the build
/// runs and given to `buildx` in its environment alone (`--secret
/// id=<id>,env=<var>`); every value read is replaced in the output kept.
pub struct Buildx {
    pub launcher: Arc<dyn Launcher>,
    pub binary: String,
    /// `docker`, which finds an attempt's image by its tag.
    pub docker: String,
    /// The instance key (`EPIC_ID`).
    pub instance: String,
    /// The instance's env file, where each build secret's source is a name.
    pub secrets: Arc<dyn Secrets>,
}

/// What stands in the kept output for a build secret's value.
pub const REPLACED: &str = "[build secret]";

/// The environment variable of `buildx` that carries the `n`th build
/// secret.
fn secret_var(n: usize) -> String {
    format!("SANDCASTLE_BUILD_SECRET_{n}")
}

/// `text` with each value of `secrets` replaced by [`REPLACED`]: these
/// literal values alone. A value that [`REPLACED`] holds is replaced by
/// nothing, and so is a value the replacing joined anew, until none is
/// left (each pass of that shortens the text).
fn replaced(mut text: String, secrets: &[EnvSecret]) -> String {
    let values = secrets.iter().map(|s| s.value.as_str());
    let values: Vec<&str> = values.filter(|v| !v.is_empty()).collect();
    let marker = if values.iter().any(|v| REPLACED.contains(v)) {
        ""
    } else {
        REPLACED
    };
    for value in &values {
        text = text.replace(value, marker);
    }
    while let Some(value) = values.iter().find(|v| text.contains(**v)) {
        text = text.replace(value, "");
    }
    text
}

impl Buildx {
    /// Where `buildx` writes the image ID (`--iidfile`): beside the context,
    /// in the run's own directory.
    #[must_use]
    pub fn iidfile(request: &BuildRequest) -> std::path::PathBuf {
        let dir = request.context.parent().unwrap_or(&request.context);
        dir.join(format!("{}.iid", request.attempt))
    }

    /// Each build secret of `request` read now from the env file, by id:
    /// one that cannot be read fails, naming its source, never a value.
    ///
    /// # Errors
    ///
    /// When a source cannot be read.
    pub async fn read_secrets(&self, request: &BuildRequest) -> anyhow::Result<Vec<EnvSecret>> {
        let mut read = Vec::new();
        for (id, source) in &request.secrets {
            let value = (self.secrets.read(source).await).map_err(|e| {
                anyhow::anyhow!("the build secret {id} cannot be read from {source}: {e:#}")
            })?;
            read.push(EnvSecret {
                secret: source.clone(),
                value,
            });
        }
        Ok(read)
    }

    /// An image is loaded into Docker under the attempt's tag; an asset
    /// bundle's files are exported into [`BuildRequest::exported`] with
    /// `--output type=local`, and no image is made. Each build secret, in
    /// `request`'s order with its value in `secrets`, is mounted from a
    /// variable of the command's environment.
    #[must_use]
    pub fn command(&self, request: &BuildRequest, secrets: &[EnvSecret]) -> Cmd {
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
        for (n, (id, secret)) in request.secrets.keys().zip(secrets).enumerate() {
            let var = secret_var(n);
            cmd = cmd.args(["--secret".into(), format!("id={id},env={var}")]);
            cmd.env.insert(var, secret.value.clone());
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
    fn owner(&self) -> Option<String> {
        Some(format!("buildx {}", self.instance))
    }

    async fn build(&self, request: &BuildRequest) -> anyhow::Result<(String, BuildLog)> {
        let iidfile = Self::iidfile(request);
        let secrets = self.read_secrets(request).await?;
        let out = self.launcher.run(&self.command(request, &secrets)).await?;
        // replaced in the output kept whole, so that no value spans its
        // two streams' join
        let out = process::Output {
            stdout: replaced(out.combined(), &secrets),
            stderr: String::new(),
            ..out
        };
        let out = out.check("buildx build")?;
        if request.output == Output::Assets {
            let dir = request.exported().display().to_string();
            return Ok((dir, BuildLog::Output(out.combined())));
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
        Ok((id.into(), BuildLog::Output(out.combined())))
    }

    async fn find(&self, attempt: &str) -> anyhow::Result<Attempt> {
        let out = self.launcher.run(&self.find_command(attempt)).await?;
        if !out.success() && out.stderr.contains("No such image") {
            return Ok(Attempt::Absent);
        }
        let out = out.check("docker image inspect")?;
        Ok(Attempt::Finished {
            digest: out.stdout.trim().into(),
            log: None,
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
