//! The executions of long-lived roots on the local adapter.
//!
//! `sandcastle root-run` plans a plan set's roots on its PR's merge commit,
//! `sandcastle root-apply` applies its saved plans, `sandcastle drift-run`
//! plans every root for drift. Each opens nothing of the secret area.

use std::{collections::BTreeMap, future::ready, path::Path, sync::Arc};

use anyhow::Context as _;
use sandcastle_core::{
    again,
    binaries::Binaries,
    clock::{Clock, SystemClock},
    process::Launcher,
    providers::GitHub,
    roots::{DriftExecution, Holder, RootRun, run_read},
    store::Store,
};
use sandcastle_local::{adapters::LocalExecutor, process::identity};

use super::Local;

/// What an execution of the roots opens for itself: a test gives it its own.
pub struct Own {
    pub store: Arc<dyn Store>,
    pub clock: Arc<dyn Clock>,
    pub launcher: Arc<dyn Launcher>,
}

impl Own {
    /// The Store of the instance settings `settings`, the machine's clock
    /// and its processes.
    ///
    /// # Errors
    ///
    /// When the settings cannot be read.
    pub fn open(settings: &Path) -> anyhow::Result<Self> {
        let local = Local::load_reading(settings, "", "")?;
        Ok(Self {
            store: local.store,
            clock: Arc::new(SystemClock),
            launcher: local.launcher,
        })
    }

    /// The instance of `settings` on these, reading the repository `repo`
    /// with `token`.
    fn reading(&self, settings: &Path, token: &str, repo: &str) -> anyhow::Result<Local> {
        Ok(Local {
            store: self.store.clone(),
            launcher: self.launcher.clone(),
            ..Local::load_reading(settings, token, repo)?
        })
    }

    fn binaries(&self, local: &Local) -> anyhow::Result<Arc<Binaries>> {
        let clock = self.clock.clone();
        Ok(Arc::new(Binaries {
            clock,
            ..local.binaries()?
        }))
    }
}

/// This process, launched as `launch` on the instance settings `settings`.
fn holder(own: &Own, local: &Local, settings: &Path, launch: String) -> anyhow::Result<Holder> {
    Ok(Holder {
        execution: identity(std::process::id())?,
        launch,
        // the end of a process is its proof of death
        renews: false,
        clock: own.clock.clone(),
        executor: Arc::new(LocalExecutor {
            launcher: local.launcher.clone(),
            exe: std::env::current_exe().context("the path of this binary")?,
            settings: settings.to_path_buf(),
            logs: local.data.join("logs"),
        }),
    })
}

/// `root-run`: the root run of the plan set `run` on `own`, reading its
/// PR's repository with `token`: the id of the set it saved, `None` when its
/// lease is not this start's.
///
/// # Errors
///
/// When the settings or the run's record cannot be read, or the Store fails.
pub async fn root_plan(
    settings: &Path,
    own: &Own,
    run: &str,
    launch: String,
    token: &str,
) -> anyhow::Result<Option<String>> {
    let root = root_run(settings, own, run, launch, token).await?;
    Ok(root.run(run).await?)
}

/// `root-apply`: the apply run of the plan set `run`, as [`root_plan`], a
/// fault of the Store waited out from its first read: whether it ended.
///
/// # Errors
///
/// As [`root_plan`].
pub async fn root_apply(
    settings: &Path,
    own: &Own,
    run: &str,
    launch: String,
    token: &str,
) -> anyhow::Result<bool> {
    let applying = async {
        let root = root_run(settings, own, run, launch, token).await?;
        Ok(root.apply(run).await?)
    };
    again::bearing(own.clock.clone(), applying).await
}

/// The run of the plan set `run`, whose record names the repository `token`
/// reads.
async fn root_run(
    settings: &Path,
    own: &Own,
    run: &str,
    launch: String,
    token: &str,
) -> anyhow::Result<RootRun> {
    let record = || ready(run_read(&*own.store, run));
    let record = again::stored("reading the root run's record", record).await?;
    let (_, record) = record.with_context(|| format!("no root run of the plan set {run}"))?;
    let repo = sandcastle_core::basis::Basis::parse(&record.basis)
        .map_err(|e| anyhow::anyhow!(e.message))?
        .repo;
    let local = own.reading(settings, token, &repo)?;
    Ok(RootRun {
        me: holder(own, &local, settings, launch)?,
        iac: Arc::new(local.tofu(settings)),
        binaries: own.binaries(&local)?,
        work: local.data.join("work"),
        faults: sandcastle_core::faults::Faults::default(),
        settings: local.settings,
        store: local.store,
        github: local.github,
    })
}

/// The drift run, reading each repository of `tokens` with its own.
///
/// # Errors
///
/// When the settings cannot be read.
pub fn drift_run(
    settings: &Path,
    own: &Own,
    launch: String,
    tokens: BTreeMap<String, String>,
) -> anyhow::Result<DriftExecution> {
    let local = own.reading(settings, "", "")?;
    let mut github: BTreeMap<String, Arc<dyn GitHub>> = BTreeMap::new();
    for (repo, token) in tokens {
        let reading = own.reading(settings, &token, &repo)?.github;
        github.insert(repo, reading);
    }
    Ok(DriftExecution {
        me: holder(own, &local, settings, launch)?,
        iac: Arc::new(local.tofu(settings)),
        binaries: own.binaries(&local)?,
        work: local.data.join("work"),
        store: local.store,
        github,
    })
}
