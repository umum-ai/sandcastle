//! The plan of a long-lived root: its own directory, the backend its own
//! code declares, nothing overriding it and nothing written into it.

use std::path::Path;

use sandcastle_core::{
    process::{Cmd, ToolFailed},
    providers::{Logged, PlanRequest},
};

use super::Tofu;

impl Tofu {
    /// `init`, then `plan -out`, in the root's directory of a copy of the
    /// checkout under `work`. No backend configuration, state path, lock
    /// flag or variable of a staging is given; the tool's data directory
    /// and plugins are under `work`, and the plan file is `out`. Returns
    /// the output of both.
    ///
    /// `init` writes the dependency lock file into its working directory
    /// (`tofu` and `terraform` alike), and `plan` reads it there: both run
    /// in the copy, so the checkout is never written to, not even while
    /// they run. The copy keeps the tree's layout, so a root's relative
    /// modules resolve as in the checkout; the backend is the root's own
    /// code, copied as it is.
    pub(crate) async fn plan_root(&self, request: &PlanRequest) -> anyhow::Result<Logged<()>> {
        let relative = request.dir.strip_prefix(&request.tree)?;
        let copy = request.work.join("tree");
        if copy.exists() {
            std::fs::remove_dir_all(&copy)?;
        }
        copy_tree(&request.tree, &copy)?;
        self.init_and_plan(request, &copy.join(relative)).await
    }

    async fn init_and_plan(&self, request: &PlanRequest, dir: &Path) -> anyhow::Result<Logged<()>> {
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
                .args([format!("-chdir={}", dir.display())])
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

/// Copies the tree `from` to `to`, its symbolic links as links.
fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let (source, target) = (entry.path(), to.join(entry.file_name()));
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_tree(&source, &target)?;
        } else if kind.is_symlink() {
            std::os::unix::fs::symlink(std::fs::read_link(&source)?, &target)?;
        } else {
            std::fs::copy(&source, &target)?;
        }
    }
    Ok(())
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
