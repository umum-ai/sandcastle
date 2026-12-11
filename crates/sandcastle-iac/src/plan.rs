//! The plan of a long-lived root, and the apply of its saved plan: its own
//! directory, the backend its own code declares, nothing overriding it and
//! nothing written into the checkout.

use std::path::Path;

use sandcastle_core::{
    process::{Cmd, ToolFailed},
    providers::{Logged, PlanRequest, StillLeads},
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
        let dir = fresh_copy(request)?;
        let logged = self.init_and_plan(request, &dir).await?;
        // the provider selections of this plan, for its apply
        match std::fs::read(dir.join(LOCK_FILE)) {
            Ok(lock) => {
                if let Some(parent) = request.lock.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(&request.lock, lock)?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        Ok(logged)
    }

    /// The apply of the saved plan `request.out`, in the root's directory
    /// of a fresh copy of the checkout under `work`: the plan's dependency
    /// lock file `request.lock` (when there is one) put in place, then
    /// `init -lockfile=readonly`, which installs exactly the providers it
    /// selects and changes nothing of it, then `apply` of the plan file,
    /// which makes no plan of its own. As the plan, it gives no backend
    /// configuration, state path, lock flag or variable. Returns the output
    /// of both.
    pub(crate) async fn apply_root(
        &self,
        request: &PlanRequest,
        lease: &dyn StillLeads,
    ) -> anyhow::Result<Option<Logged<()>>> {
        let dir = fresh_copy(request)?;
        if request.lock.exists() {
            std::fs::copy(&request.lock, dir.join(LOCK_FILE))?;
        }
        let iac = &request.iac;
        let (cmd, mut output) = self
            .init(
                request,
                &dir,
                &["init", "-input=false", "-no-color", "-lockfile=readonly"],
                true,
            )
            .await?;
        if !lease.leads().await? {
            return Ok(None);
        }
        let plan = request.out.display().to_string();
        let apply = cmd(&["apply", "-input=false", "-no-color", &plan]);
        let apply = self.launcher.run(&apply).await?;
        output.push_str(&apply.combined());
        if !apply.success() {
            return Err(failed(iac, "apply", output));
        }
        Ok(Some(Logged { value: (), output }))
    }

    /// `init`, then `plan -detailed-exitcode -lock=false` in the root's
    /// directory of a fresh copy of the checkout, saving no plan: whether it
    /// has changes (exit 2, not 0). It writes no state, so it takes no lock
    /// and never stands in an apply's way; only its `init` takes one, to
    /// make a state that does not exist yet.
    pub(crate) async fn plan_drift(&self, request: &PlanRequest) -> anyhow::Result<Logged<bool>> {
        let dir = fresh_copy(request)?;
        let (cmd, mut output) = self
            .init(request, &dir, &["init", "-input=false", "-no-color"], false)
            .await?;
        let plan = cmd(&[
            "plan",
            "-input=false",
            "-no-color",
            "-lock=false",
            "-detailed-exitcode",
        ]);
        let plan = self.launcher.run(&plan).await?;
        output.push_str(&plan.combined());
        match plan.code {
            Some(0) => Ok(Logged {
                value: false,
                output,
            }),
            Some(2) => Ok(Logged {
                value: true,
                output,
            }),
            _ => Err(failed(&request.iac, "plan", output)),
        }
    }

    async fn init_and_plan(&self, request: &PlanRequest, dir: &Path) -> anyhow::Result<Logged<()>> {
        let iac = &request.iac;
        if let Some(parent) = request.out.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let (cmd, mut output) = self
            .init(request, dir, &["init", "-input=false", "-no-color"], true)
            .await?;
        let out = format!("-out={}", request.out.display());
        let plan = cmd(&["plan", "-input=false", "-no-color", &out]);
        let plan = self.launcher.run(&plan).await?;
        output.push_str(&plan.combined());
        if !plan.success() {
            return Err(failed(iac, "plan", output));
        }
        Ok(Logged { value: (), output })
    }

    /// Runs `init` (`args`) in `dir`: the maker of the commands that follow
    /// it there, and its output. The lock a dead start left on the state is
    /// released first ([`Tofu::left_locks`]); a living start's is waited
    /// for where it stands in the way: of the command that follows when it
    /// takes the lock (`locks`), or of an `init` that failed.
    async fn init<'a>(
        &self,
        request: &'a PlanRequest,
        dir: &'a Path,
        args: &[&str],
        locks: bool,
    ) -> anyhow::Result<(impl Fn(&[&str]) -> Cmd + 'a, String)> {
        let iac = &request.iac;
        let data = request.work.join("data");
        std::fs::create_dir_all(&data)?;
        let cache = self.cache_of(iac, &request.work);
        std::fs::create_dir_all(&cache)?;
        let data_dir = path(&data);
        let cmd = move |args: &[&str]| {
            let mut cmd = Cmd::new(&request.binary)
                .args([format!("-chdir={}", dir.display())])
                .args(args.iter().copied());
            cmd.env.insert("TF_IN_AUTOMATION".into(), "1".into());
            cmd.env.insert("TF_PLUGIN_CACHE_DIR".into(), path(&cache));
            cmd.env.insert("TF_DATA_DIR".into(), data_dir.clone());
            cmd
        };
        let mut init = self.launcher.run(&cmd(args)).await?;
        if let Some(left) = &self.left_locks {
            let free = left.free(request, &data, locks || !init.success()).await?;
            // it may have failed on a lock gone since
            if free && !init.success() {
                init = self.launcher.run(&cmd(args)).await?;
            }
        }
        let output = init.combined();
        if !init.success() {
            return Err(failed(iac, "init", output));
        }
        Ok((cmd, output))
    }
}

/// The dependency lock file `init` writes in its working directory
/// (`tofu` and `terraform` alike), and reads there.
const LOCK_FILE: &str = ".terraform.lock.hcl";

/// A fresh copy of the checkout under `work`: the root's directory in it.
fn fresh_copy(request: &PlanRequest) -> anyhow::Result<std::path::PathBuf> {
    let relative = request.dir.strip_prefix(&request.tree)?;
    let copy = request.work.join("tree");
    if copy.exists() {
        std::fs::remove_dir_all(&copy)?;
    }
    copy_tree(&request.tree, &copy)?;
    Ok(copy.join(relative))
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
