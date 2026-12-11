//! The root runs of the roots tests: the `IaC` runner's double for the
//! plans of roots and the applies of their saved plans (each recorded with
//! what it was given, its output and failure set by the test, one held
//! until the test releases it), and a root run put together as `sandcastle
//! root-run` puts it, on the token its start was given alone.

use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use sandcastle_core::{
    providers::{
        ApplyRequest, GitHub, IacRunner, Labelled, Logged, PlanRequest, StackOutput, StillLeads,
    },
    roots::{DriftExecution, Holder, RootRun},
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

/// A start of a drift run ([`Executor::start_drift`]).
#[derive(Debug, Clone)]
pub struct DriftStart {
    pub run: String,
    pub key: String,
    pub tokens: BTreeMap<String, String>,
    pub id: String,
}

/// One plan the runner was asked for: the request and the files of the
/// directory it plans (path relative to it, text).
#[derive(Debug, Clone)]
pub struct Planned {
    pub request: PlanRequest,
    pub files: BTreeMap<String, String>,
}

/// One apply the runner was asked for: the request, the plan file and the
/// lock file it read (none when it had none), as the files were then.
#[derive(Debug, Clone)]
pub struct Applied {
    pub request: PlanRequest,
    pub plan: Vec<u8>,
    pub lock: Option<String>,
}

/// Plans a root by writing its plan file, unique to each plan, and the
/// dependency lock file of the provider versions available then
/// (`providers`), as `init` writes one: its output names the directory, or
/// is the text set for a directory ending in that path; a directory ending
/// in a path of `fails` fails. Applies a saved plan by reading the files
/// it is given: a directory ending in a path of `apply_fails` fails. The
/// next plan or apply is held while `hold` is armed: it tells `held`, then
/// waits for the test's release (a release dropped: it never ends).
#[derive(Default)]
pub struct FakePlans {
    pub plans: Mutex<Vec<Planned>>,
    pub applied: Mutex<Vec<Applied>>,
    pub outputs: Mutex<Vec<(String, String)>>,
    pub fails: Mutex<Vec<String>>,
    pub apply_fails: Mutex<Vec<String>>,
    /// Each root changed outside Sandcastle, with how many plans were made
    /// before: an apply of one of those is refused as stale.
    changed: Mutex<Vec<(String, usize)>>,
    /// The drift plans asked, each with the files of its directory; those
    /// of a directory ending in a path of `drifted` show changes. The
    /// output names the root, and is the same for the same changes.
    pub drifts: Mutex<Vec<Planned>>,
    pub drifted: Mutex<Vec<String>>,
    pub providers: Mutex<String>,
    pub hold: Mutex<Option<oneshot::Receiver<()>>>,
    pub held: Notify,
    /// What the test does as the tool of an apply begins.
    pub applying: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
}

impl FakePlans {
    pub fn new() -> Arc<Self> {
        Arc::default()
    }

    /// Holds the next plan, drift plan or apply: the sender releases it.
    pub fn hold(&self) -> oneshot::Sender<()> {
        let (release, wait) = oneshot::channel();
        *self.hold.lock().unwrap() = Some(wait);
        release
    }

    /// Someone changes the root at `path` outside Sandcastle now: its plans
    /// so far are stale.
    pub fn change(&self, path: &str) {
        let made = self.plans.lock().unwrap().len();
        self.changed.lock().unwrap().push((path.to_owned(), made));
    }

    /// The plans asked, in order.
    pub fn planned(&self) -> Vec<Planned> {
        self.plans.lock().unwrap().clone()
    }

    /// The applies asked, in order.
    pub fn applies(&self) -> Vec<Applied> {
        self.applied.lock().unwrap().clone()
    }

    /// Waits for the release of a held tool.
    async fn held(&self) {
        let held = self.hold.lock().unwrap().take();
        if let Some(wait) = held {
            self.held.notify_one();
            if wait.await.is_err() {
                std::future::pending::<()>().await;
            }
        }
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
        let n = {
            let mut plans = self.plans.lock().unwrap();
            plans.push(planned);
            plans.len()
        };
        self.held().await;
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
        std::fs::write(
            &request.out,
            format!("plan {n} of {}", request.dir.display()),
        )?;
        std::fs::create_dir_all(request.lock.parent().unwrap())?;
        let providers = format!("providers {}\n", self.providers.lock().unwrap());
        std::fs::write(&request.lock, providers)?;
        Ok(Logged { value: (), output })
    }

    async fn drift(&self, request: &PlanRequest) -> anyhow::Result<Logged<bool>> {
        self.drifts.lock().unwrap().push(Planned {
            request: request.clone(),
            files: files(&request.dir),
        });
        self.held().await;
        let root = request.dir.file_name().unwrap().display();
        let ends = |path: &String| request.dir.ends_with(path);
        if self.fails.lock().unwrap().iter().any(ends) {
            return Err(tool_failed(
                &format!("{} plan failed", request.iac),
                format!("Drift plan of {root}: Error: no credentials\n"),
            ));
        }
        let value = self.drifted.lock().unwrap().iter().any(ends);
        let output = if value {
            format!("Drift plan of {root}: 0 to add, 1 to change, 0 to destroy.\n")
        } else {
            format!("Drift plan of {root}: No changes.\n")
        };
        Ok(Logged { value, output })
    }

    async fn apply_plan(
        &self,
        request: &PlanRequest,
        lease: &dyn StillLeads,
    ) -> anyhow::Result<Option<Logged<()>>> {
        if !lease.leads().await? {
            return Ok(None);
        }
        let applied = Applied {
            request: request.clone(),
            plan: std::fs::read(&request.out)?,
            lock: std::fs::read_to_string(&request.lock).ok(),
        };
        let plan = String::from_utf8_lossy(&applied.plan).into_owned();
        self.applied.lock().unwrap().push(applied);
        if let Some(begins) = &*self.applying.lock().unwrap() {
            begins();
        }
        self.held().await;
        let output = format!("Apply of {}: {plan}: applied.\n", request.dir.display());
        let ends = |path: &String| request.dir.ends_with(path);
        if self.apply_fails.lock().unwrap().iter().any(ends) {
            return Err(tool_failed(
                &format!("{} apply failed", request.iac),
                output,
            ));
        }
        let made = plan.split(' ').nth(1).and_then(|n| n.parse().ok());
        let stale = |(path, before): &(String, usize)| ends(path) && made <= Some(*before);
        if self.changed.lock().unwrap().iter().any(stale) {
            return Err(tool_failed(
                &format!("{} apply failed", request.iac),
                format!("{output}Error: Saved plan is stale\n"),
            ));
        }
        Ok(Some(Logged { value: (), output }))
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

/// The execution `id` launched as `launch`, on the harness's doubles.
fn holder(h: &Harness, id: &str, launch: &str) -> Holder {
    Holder {
        execution: id.into(),
        launch: launch.into(),
        renews: false,
        clock: h.clock.clone(),
        executor: h.executor.clone(),
    }
}

impl OnFake {
    /// The drift run of `start`, as `sandcastle drift-run` puts it
    /// together: GitHub by repository, each with its own token alone.
    pub fn drift_run(
        &self,
        h: &Harness,
        start: &DriftStart,
        plans: &Arc<FakePlans>,
    ) -> DriftExecution {
        let github = |(repo, token): (&String, &String)| {
            let client =
                HttpGitHub::new(&self.base).with_token(Some(token.clone()), vec![repo.clone()]);
            (repo.clone(), Arc::new(client) as Arc<dyn GitHub>)
        };
        DriftExecution {
            store: h.store.clone(),
            github: start.tokens.iter().map(github).collect(),
            iac: plans.clone(),
            binaries: h.converge_as(&start.id).binaries,
            work: h.work(),
            me: holder(h, &start.id, &start.key),
        }
    }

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
            work: h.work(),
            me: holder(h, &start.id, &start.key),
            faults: h.faults.clone(),
        }
    }
}
