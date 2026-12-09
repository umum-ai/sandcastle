//! The plan of a long-lived root: its own directory, the backend its own
//! code declares, nothing overriding it and nothing left written into it.

use std::path::Path;

use sandcastle_core::{
    process::{Cmd, ToolFailed},
    providers::{Logged, PlanRequest},
};

use super::Tofu;

impl Tofu {
    /// `init`, then `plan -out`, in the root's directory. No backend
    /// configuration, state path, lock flag or variable of a staging is
    /// given; the tool's data directory and plugins are under `work`, and
    /// the plan file is `out`. Returns the output of both.
    ///
    /// `init` writes the dependency lock file into the root's directory
    /// and nowhere else (`tofu` and `terraform` alike), and `plan` needs it
    /// there: once both ran, it is moved to `work`, and the directory is
    /// left as it was checked out (the plan file carries the locks).
    pub(crate) async fn plan_root(&self, request: &PlanRequest) -> anyhow::Result<Logged<()>> {
        let lock = request.dir.join(LOCK_FILE);
        let checked_out = std::fs::read(&lock).ok();
        let planned = self.init_and_plan(request).await;
        if lock.exists() {
            std::fs::create_dir_all(&request.work)?;
            std::fs::copy(&lock, request.work.join(LOCK_FILE))?;
            std::fs::remove_file(&lock)?;
        }
        if let Some(bytes) = checked_out {
            std::fs::write(&lock, bytes)?;
        }
        planned
    }

    async fn init_and_plan(&self, request: &PlanRequest) -> anyhow::Result<Logged<()>> {
        let iac = &request.iac;
        let data = request.work.join("data");
        std::fs::create_dir_all(&data)?;
        let cache = self.cache_of(iac, &request.work);
        std::fs::create_dir_all(&cache)?;
        if let Some(parent) = request.out.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let cmd = |args: &[&str]| {
            let mut cmd = Cmd::new(&request.binary)
                .args([format!("-chdir={}", request.dir.display())])
                .args(args.iter().copied());
            cmd.env.insert("TF_IN_AUTOMATION".into(), "1".into());
            cmd.env.insert("TF_PLUGIN_CACHE_DIR".into(), path(&cache));
            cmd.env.insert("TF_DATA_DIR".into(), path(&data));
            cmd
        };
        let init = self
            .launcher
            .run(&cmd(&["init", "-input=false", "-no-color"]))
            .await?;
        let mut output = init.combined();
        if !init.success() {
            return Err(failed(iac, "init", output));
        }
        let out = format!("-out={}", request.out.display());
        let plan = cmd(&["plan", "-input=false", "-no-color", &out]);
        let plan = self.launcher.run(&plan).await?;
        output.push_str(&plan.combined());
        if !plan.success() {
            return Err(failed(iac, "plan", output));
        }
        Ok(Logged { value: (), output })
    }
}

/// The dependency lock file `init` writes in the working directory.
const LOCK_FILE: &str = ".terraform.lock.hcl";

fn path(p: &Path) -> String {
    p.display().to_string()
}

fn failed(iac: &str, verb: &str, output: String) -> anyhow::Error {
    ToolFailed {
        message: format!("{iac} {verb} failed"),
        output,
    }
    .into()
}
