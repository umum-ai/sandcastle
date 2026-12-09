//! The root runs of the roots tests: the `IaC` runner's double for the
//! plans of roots (each plan recorded with the tree it was given, its
//! output and failure set by the test, a plan held until the test releases
//! it), and a root run put together as `sandcastle root-run` puts it, on
//! the token its start was given alone.

use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use sandcastle_core::{
    providers::{ApplyRequest, IacRunner, Labelled, Logged, PlanRequest, StackOutput},
    roots::RootRun,
    staging::Outside,
};
use sandcastle_github::HttpGitHub;
use tokio::sync::{Notify, oneshot};

use super::{Harness, OnFake, iac::tool_failed};

/// A start of a root run ([`Executor::start_root`]).
#[derive(Debug, Clone)]
pub struct RootStart {
    pub run: String,
    pub key: String,
    pub token: String,
    pub id: String,
}

/// One plan the runner was asked for: the request and the files of the
/// directory it plans (path relative to it, text).
#[derive(Debug, Clone)]
pub struct Planned {
    pub request: PlanRequest,
    pub files: BTreeMap<String, String>,
}

/// Plans a root by writing its plan file: its output names the directory,
/// or is the text set for a directory ending in that path; a directory
/// ending in a path of `fails` fails. The next plan is held while `hold` is
/// armed: it tells `held`, then waits for the test's release.
#[derive(Default)]
pub struct FakePlans {
    pub plans: Mutex<Vec<Planned>>,
    pub outputs: Mutex<Vec<(String, String)>>,
    pub fails: Mutex<Vec<String>>,
    pub hold: Mutex<Option<oneshot::Receiver<()>>>,
    pub held: Notify,
}

impl FakePlans {
    pub fn new() -> Arc<Self> {
        Arc::default()
    }

    /// Holds the next plan: the sender releases it.
    pub fn hold(&self) -> oneshot::Sender<()> {
        let (release, wait) = oneshot::channel();
        *self.hold.lock().unwrap() = Some(wait);
        release
    }

    /// The plans asked, in order.
    pub fn planned(&self) -> Vec<Planned> {
        self.plans.lock().unwrap().clone()
    }

    /// The directories planned, relative to their checkout: each ends in
    /// one of `paths`, whose order it gives.
    pub fn roots(&self, paths: &[&str]) -> Vec<String> {
        let planned = self.planned().into_iter();
        planned
            .map(|p| {
                let found = paths.iter().find(|path| p.request.dir.ends_with(path));
                (*found.unwrap_or_else(|| panic!("{p:?}"))).to_owned()
            })
            .collect()
    }
}

/// The files under `dir`, by their path relative to it.
fn files(dir: &Path) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(next) = todo.pop() {
        for entry in std::fs::read_dir(&next).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                todo.push(path);
            } else {
                let relative = path.strip_prefix(dir).unwrap().display().to_string();
                found.insert(relative, std::fs::read_to_string(&path).unwrap_or_default());
            }
        }
    }
    found
}

#[async_trait]
impl IacRunner for FakePlans {
    async fn plan(&self, request: &PlanRequest) -> anyhow::Result<Logged<()>> {
        let planned = Planned {
            request: request.clone(),
            files: files(&request.dir),
        };
        self.plans.lock().unwrap().push(planned);
        let held = self.hold.lock().unwrap().take();
        if let Some(wait) = held {
            self.held.notify_one();
            let _ = wait.await;
        }
        let ends = |path: &String| request.dir.ends_with(path);
        let set = self.outputs.lock().unwrap().clone();
        let output = set.into_iter().find(|(p, _)| ends(p)).map_or_else(
            || {
                format!(
                    "Plan of {}: 1 to add, 0 to change, 0 to destroy.\n",
                    request.dir.display()
                )
            },
            |(_, output)| output,
        );
        if self.fails.lock().unwrap().iter().any(ends) {
            return Err(tool_failed(&format!("{} plan failed", request.iac), output));
        }
        std::fs::create_dir_all(request.out.parent().unwrap())?;
        std::fs::write(&request.out, format!("plan of {}", request.dir.display()))?;
        Ok(Logged { value: (), output })
    }

    /// What the double of a binary says it is (its first line, `tofu
    /// <version>`), as [`super::FakeIac`] reads it.
    async fn version(&self, binary: &str) -> anyhow::Result<String> {
        let text = std::fs::read_to_string(binary)?;
        let first = text.lines().next().and_then(|l| l.split_once(' '));
        let (_, version) = first.ok_or_else(|| anyhow::anyhow!("{binary} is no binary"))?;
        Ok(version.to_owned())
    }

    async fn apply(&self, _: &ApplyRequest) -> anyhow::Result<Logged<StackOutput>> {
        anyhow::bail!("a root run applies nothing")
    }

    async fn destroy(&self, _: &ApplyRequest) -> anyhow::Result<String> {
        anyhow::bail!("a root run destroys nothing")
    }

    async fn state(&self, _: &str, _: &str, _: &str) -> anyhow::Result<Vec<String>> {
        anyhow::bail!("a root run reads no staging's state")
    }

    async fn outside(&self, _: &ApplyRequest, _: &[Labelled]) -> anyhow::Result<Vec<Outside>> {
        anyhow::bail!("a root run reads no staging's state")
    }

    async fn remove_state(&self, _: &str) -> anyhow::Result<()> {
        anyhow::bail!("a root run removes no state")
    }
}

impl OnFake {
    /// The root run of `start`, as `sandcastle root-run` puts it together:
    /// GitHub with the start's token alone, reading the PR's repository
    /// `repo`; the plans on `plans`.
    pub fn root_run(
        &self,
        h: &Harness,
        start: &RootStart,
        repo: &str,
        plans: &Arc<FakePlans>,
    ) -> RootRun {
        let github =
            HttpGitHub::new(&self.base).with_token(Some(start.token.clone()), vec![repo.into()]);
        RootRun {
            settings: self.ops.settings.clone(),
            store: h.store.clone(),
            github: Arc::new(github),
            iac: plans.clone(),
            binaries: h.converge_as(&start.id).binaries,
            clock: h.clock.clone(),
            work: h.work(),
            execution: start.id.clone(),
            launch: start.key.clone(),
        }
    }
}
