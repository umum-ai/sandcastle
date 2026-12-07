//! The Builder: images and asset bundles built with `docker buildx`.

use std::sync::Arc;

use async_trait::async_trait;
use sandcastle_core::{
    config::Output,
    process::{Cmd, Launcher},
    providers::{Attempt, BuildRequest, Builder, Logged},
};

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
