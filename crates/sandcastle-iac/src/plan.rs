//! The plan of a long-lived root: its own directory, the backend its own
//! code declares, nothing overriding it and nothing written into it.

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
    pub(crate) async fn plan_root(&self, request: &PlanRequest) -> anyhow::Result<Logged<()>> {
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
