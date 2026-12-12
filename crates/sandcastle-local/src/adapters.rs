//! The local Executor, Builder, migration jobs, Prober, remnant check, image
//! store and state backend ([`crate::state`]).

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

use async_trait::async_trait;
use sandcastle_core::{
    answer::whole,
    process::{Cmd, Launcher},
    providers::{Executor, Fetch, Launch, ProbeResponse, Prober},
};

use crate::process;

pub use buildx::Buildx;
pub use docker::{DockerImages, DockerJobs, DockerRemnants};

mod buildx;
mod docker;

/// Starts `sandcastle converge` as a child process that outlives its parent.
///
/// Starts `sandcastle converge` as a child process of `serve` (or of
/// `sandcastle reconcile`), which it outlives; an execution's id is its
/// process id with its start time ([`process::identity`]). Each launch is
/// recorded under `<logs>/launches/<key>`: first, before the spawn, as an
/// empty file synced to disk with its directory entries, `launches` and
/// any directory created for it included (the mark: the launch has begun, see
/// [`Executor::start`]); after the spawn, the id is written to `<key>.tmp`
/// and renamed over the mark. So a launch is found by its key also once its
/// execution is dead; its key is in its argv (`--launch`) too, where
/// [`process::launched`] finds a live one whose id is not on disk yet. A
/// launcher killed anywhere between the mark and the rename, its child dead
/// or never spawned, leaves the mark: the launch is lost and its start used.
pub struct LocalExecutor {
    pub launcher: Arc<dyn Launcher>,
    /// The running binary (`std::env::current_exe()`): stack-down finds
    /// every process of the instance by its path.
    pub exe: PathBuf,
    /// The instance settings file the execution starts from.
    pub settings: PathBuf,
    /// Each execution logs to `<logs>/<name>-<seq>.log`.
    pub logs: PathBuf,
}

impl LocalExecutor {
    #[must_use]
    pub fn command(
        &self,
        name: &str,
        seq: u64,
        key: &str,
        limits: &sandcastle_core::config::Limits,
    ) -> Cmd {
        Cmd::new(&self.exe).args([
            "converge".into(),
            "--settings".into(),
            self.settings.display().to_string(),
            "--name".into(),
            name.into(),
            "--seq".into(),
            seq.to_string(),
            "--launch".into(),
            key.into(),
            "--soft-timeout-ms".into(),
            limits.soft_timeout.as_millis().to_string(),
            "--hard-timeout-ms".into(),
            limits.hard_timeout.as_millis().to_string(),
        ])
    }

    /// The command of the root run of the plan set `run`: `sandcastle
    /// root-run` (its apply run: `root-apply`, the same arguments), given `token` in its environment (the variable
    /// [`RUN_TOKEN`]) and none of `serve`'s variables of Sandcastle's own
    /// (`SANDCASTLE_*`: tokens and the like). Sandcastle's own secrets live
    /// in the secret area, which the run never reads.
    #[must_use]
    pub fn root_command(&self, run: &str, key: &str, token: &str) -> Cmd {
        let mut cmd = Cmd::new(&self.exe).args([
            "root-run".into(),
            "--settings".into(),
            self.settings.display().to_string(),
            "--run".into(),
            run.into(),
            "--launch".into(),
            key.into(),
        ]);
        cmd.unset = (std::env::vars_os())
            .filter_map(|(k, _)| k.into_string().ok())
            .filter(|k| k.starts_with("SANDCASTLE_"))
            .collect();
        cmd.env.insert(RUN_TOKEN.into(), token.into());
        cmd
    }

    /// Marks the launch `key` as begun, spawns `cmd` logging to `log`, and
    /// records the child's id by the key ([`LocalExecutor`]).
    async fn launch(&self, key: &str, cmd: &Cmd, log: &Path) -> anyhow::Result<String> {
        let launches = self.logs.join("launches");
        create_dir_synced(&launches)?;
        std::fs::File::create(launches.join(key))?.sync_all()?;
        // The mark's entry: only once it is on disk has the launch begun.
        sync_dir(&launches)?;
        let id = self.launcher.spawn(cmd, log).await?;
        // Published whole by a rename: a launcher killed mid-write leaves
        // the mark and a `.tmp`, never a record with part of an id.
        let tmp = launches.join(format!("{key}.tmp"));
        let mut file = std::fs::File::create(&tmp)?;
        std::io::Write::write_all(&mut file, id.as_bytes())?;
        file.sync_all()?;
        // The rename swaps one entry for another: a host crash leaves the
        // mark or the record, and either counts the start.
        std::fs::rename(&tmp, launches.join(key))?;
        sync_dir(&launches)?;
        Ok(id)
    }
}

/// The variable of a root run's environment that holds its token.
pub const RUN_TOKEN: &str = "SANDCASTLE_GITHUB_TOKEN";

/// The variable of a drift run's environment that holds its tokens, a JSON
/// object by repository.
pub const DRIFT_TOKENS: &str = "SANDCASTLE_GITHUB_TOKENS";

#[async_trait]
impl Executor for LocalExecutor {
    async fn start(
        &self,
        name: &str,
        seq: u64,
        key: &str,
        _repos: &[String],
        limits: &sandcastle_core::config::Limits,
    ) -> anyhow::Result<String> {
        let log = self.logs.join(format!("{name}-{seq}.log"));
        self.launch(key, &self.command(name, seq, key, limits), &log)
            .await
    }

    async fn start_root(
        &self,
        run: &str,
        _attempt: u64,
        key: &str,
        token: &str,
    ) -> anyhow::Result<String> {
        let log = self.logs.join(format!("roots-{run}.log"));
        self.launch(key, &self.root_command(run, key, token), &log)
            .await
    }

    async fn start_apply(&self, set: &str, key: &str, token: &str) -> anyhow::Result<String> {
        let log = self.logs.join(format!("roots-apply-{set}.log"));
        let mut cmd = self.root_command(set, key, token);
        cmd.args[0] = "root-apply".into();
        self.launch(key, &cmd, &log).await
    }

    async fn start_drift(
        &self,
        run: &str,
        key: &str,
        tokens: &BTreeMap<String, String>,
    ) -> anyhow::Result<String> {
        let log = self.logs.join(format!("drift-{run}.log"));
        let mut cmd = self.root_command(run, key, "");
        cmd.args[0] = "drift-run".into();
        cmd.env.remove(RUN_TOKEN);
        cmd.env
            .insert(DRIFT_TOKENS.into(), serde_json::to_string(tokens)?);
        self.launch(key, &cmd, &log).await
    }

    async fn alive(&self, id: &str) -> anyhow::Result<bool> {
        process::alive(id)
    }

    async fn launched(&self, key: &str) -> anyhow::Result<Launch> {
        let marked = match std::fs::read_to_string(self.logs.join("launches").join(key)) {
            Ok(id) if process::alive(&id).is_ok() => return Ok(Launch::Execution(id)),
            // The mark, its id not written over it yet.
            Ok(_) => true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => return Err(e.into()),
        };
        Ok(match process::launched(key)? {
            Some(id) => Launch::Execution(id),
            None if marked => Launch::Lost,
            None => Launch::NotBegun,
        })
    }
}

/// Creates `dir` and its missing ancestors, each entry synced in its parent
/// (a synced file alone does not make its new directory entry durable).
fn create_dir_synced(dir: &Path) -> std::io::Result<()> {
    let parent = match dir.parent() {
        None => return Ok(()),
        Some(p) if p.as_os_str().is_empty() => Path::new("."),
        Some(p) => p,
    };
    if !dir.is_dir() {
        create_dir_synced(parent)?;
        match std::fs::create_dir(dir) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e),
            _ => {}
        }
    }
    // Also when it exists: its creator may have died before this sync.
    sync_dir(parent)
}

fn sync_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::File::open(dir)?.sync_all()
}

pub use crate::state::LocalState;

/// GETs a probe's URL. It has no timer of its own: the core bounds each
/// attempt on the injected clock and drops it at the bound.
pub struct HttpProber(reqwest::Client);

impl HttpProber {
    /// A prober on a default HTTP client.
    ///
    /// # Errors
    ///
    /// When the HTTP client cannot be built.
    pub fn new() -> anyhow::Result<Self> {
        Ok(Self(reqwest::Client::builder().build()?))
    }
}

#[async_trait]
impl Prober for HttpProber {
    async fn get(&self, url: &str) -> anyhow::Result<ProbeResponse> {
        let response = self.0.get(url).send().await?;
        let status = response.status().as_u16();
        let body = response.text().await?;
        Ok(ProbeResponse { status, body })
    }
}

/// GETs a URL of the `IaC` release source, following redirects.
///
/// GETs a URL of the `IaC` release source, following redirects (GitHub's
/// release assets redirect to their storage, at an address that holds a
/// temporary signature: no error names it, [`whole`]); a status other than
/// success is an error naming it. No timer of its own: the core bounds each
/// fetch on the injected clock.
pub struct HttpFetch(reqwest::Client);

impl HttpFetch {
    /// A fetch on a default HTTP client.
    ///
    /// # Errors
    ///
    /// When the HTTP client cannot be built.
    pub fn new() -> anyhow::Result<Self> {
        Ok(Self(reqwest::Client::builder().build()?))
    }
}

#[async_trait]
impl Fetch for HttpFetch {
    async fn get(&self, url: &str) -> anyhow::Result<Vec<u8>> {
        let answer = whole(self.0.get(url)).await?;
        anyhow::ensure!(answer.status.is_success(), "answered {}", answer.status);
        Ok(answer.body)
    }
}

/// The executable `name` the instance finds in a directory of `PATH`.
///
/// The executable `name` the instance finds: the first executable file of
/// that name in a directory of `PATH`, as a launcher finds it (one without
/// the execute permission is passed over), made absolute so that it still
/// runs from the directory a command changes to.
#[must_use]
pub fn on_path(name: &str) -> Option<PathBuf> {
    find_in(&std::env::var_os("PATH")?, name)
}

fn find_in(path: &std::ffi::OsStr, name: &str) -> Option<PathBuf> {
    std::env::split_paths(path)
        .map(|dir| dir.join(name))
        .find(|file| executable(file))
        .and_then(|file| std::path::absolute(file).ok())
}

#[cfg(unix)]
fn executable(file: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(file).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn executable(file: &std::path::Path) -> bool {
    file.is_file()
}

#[cfg(test)]
mod tests;
