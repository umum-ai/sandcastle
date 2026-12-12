//! The `IaC` double: what an apply or a destroy saw, the double itself, its
//! state backend, and the runner it serves as for one binary.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use sandcastle_core::{
    clock::ManualClock,
    process::{Cmd, ToolFailed},
    providers::{
        ApplyRequest, IacRunner, Labelled, Logged, StackOutput, StateBackend, StateLock, Took,
    },
    staging::Outside,
};

use super::{FakeDocker, Gates};

/// The instance settings' path the import commands of the harness name.
pub const SETTINGS_PATH: &str = "/srv/sandcastle/settings.yaml";

/// What an apply or a destroy saw: the request, the root module it was
/// given (`main.tf`) and every file of the module's directory (bytes and
/// exec bit, by path).
#[derive(Debug, Clone)]
pub struct Applied {
    pub request: ApplyRequest,
    /// The binary the executable run is (`tofu`, `terraform`), as its first
    /// line says.
    pub binary: String,
    pub module: String,
    pub files: BTreeMap<String, (Vec<u8>, bool)>,
    /// The files of each local module the stack calls, transitively, as
    /// `tofu init` loads them: by the module's directory relative to the
    /// root module's (`../modules/web`), each file by its path in it.
    #[allow(
        dead_code,
        reason = "only the server's tests read it; the CLI's, which include this file, do not"
    )]
    pub modules: BTreeMap<String, BTreeMap<String, Vec<u8>>>,
    /// The files of each `assets{svc}` directory, as the run found them.
    #[allow(
        dead_code,
        reason = "only the server's tests read it; the CLI's, which include this file, do not"
    )]
    pub assets: BTreeMap<String, BTreeMap<String, Vec<u8>>>,
    /// Each file of the request's `read_state`, as the run found it (or
    /// why not), in order: what `terraform_remote_state` reads.
    #[allow(
        dead_code,
        reason = "only the server's tests read it; the CLI's, which include this file, do not"
    )]
    pub read_state: Vec<Result<Vec<u8>, String>>,
}

/// The `IaC` runner on the local backend, running the demo stack against the
/// Docker double: apply runs one container per service, named and labelled
/// from the staging name and the instance (`TF_VAR_instance` of its env),
/// then creates each job of `jobs` as a stopped labelled container named the
/// same way and declares it in `migrate`, and records each in
/// `<state>/<name>.tfstate`, a state of format version 4 as `OpenTofu` writes
/// it (each `docker_container` resource with its container's id); a
/// container its state holds is replaced, the old one removed by its id;
/// destroy removes the containers its state holds, by id, and empties it.
/// With `unrecorded` the next apply stops running after it created its
/// first container and before its state holds it. Each prints a line per
/// resource. With `fail` the apply stops after its first container, failing
/// with that line. With `leave` destroy leaves that address in the state;
/// with `destroy_fails` destroy removes everything and still fails. With
/// `init` both fail before they touch anything, as `tofu init` does when a
/// provider cannot be installed; with `invalid` they fail so only for the
/// module of that stack SHA, as `tofu init` does on a configuration it
/// cannot parse.
///
/// The state backend: the record of each staging's state lock (`locks`),
/// which the core takes before an apply or a destroy and releases after it;
/// the runs themselves do not read it, as tofu does not read Sandcastle's
/// record. Each write of a record takes the next generation (a test's
/// [`FakeIac::take`] too, also one repeating an id); with `relock` the next
/// release finds the record written again at a newer generation (same id
/// and holder) and releases nothing. A container
/// that runs under a service's name but is not in the state fails the apply
/// with the Docker provider's name conflict, after the services before it.
///
/// The executables: each run names the one it runs (`binary`, a path), as a
/// launcher runs it; an executable is a file whose first line is `tofu
/// <version>` ([`exe`]) or `terraform <version>` ([`exe_of`]), the binary it
/// is (whose files its runs read) and the version it reports, and a path
/// with no such
/// file fails to start, as a missing file does. `invoked` records every
/// executable run, in order (a state listing runs only where a state file
/// exists, as `tofu state list` is skipped then).
pub struct FakeIac {
    pub(super) clock: Arc<ManualClock>,
    pub(super) gates: Arc<Gates>,
    pub(super) docker: Arc<FakeDocker>,
    pub state_dir: PathBuf,
    pub applies: Mutex<Vec<Applied>>,
    pub destroys: Mutex<Vec<Applied>>,
    pub fail: Mutex<Option<String>>,
    pub leave: Mutex<Option<String>>,
    pub destroy_fails: Mutex<Option<String>>,
    pub init: Mutex<Option<String>>,
    pub invalid: Mutex<Option<String>>,
    /// Override the expected commit string in the stack's health probes.
    pub probe_contains: Mutex<Option<String>>,
    /// The migration jobs, by resource name; the demo stack has one.
    pub jobs: Mutex<Vec<String>>,
    pub locks: Mutex<BTreeMap<String, StateLock>>,
    pub(super) generations: Mutex<u64>,
    pub relock: Mutex<bool>,
    pub invoked: Mutex<Vec<String>>,
    pub unrecorded: Mutex<bool>,
}

pub(super) fn tool_failed(message: &str, output: String) -> anyhow::Error {
    ToolFailed {
        message: message.into(),
        output,
    }
    .into()
}

#[async_trait]
impl StateBackend for FakeIac {
    async fn lock(&self, name: &str) -> anyhow::Result<Option<StateLock>> {
        Ok(self.locks.lock().unwrap().get(name).cloned())
    }

    async fn take(&self, name: &str, holder: &str) -> anyhow::Result<Took> {
        let found = self.locks.lock().unwrap().get(name).cloned();
        if let Some(found) = found {
            return Ok(Took::Held(found));
        }
        Ok(Took::Mine(self.take(name, holder)))
    }

    async fn release(&self, name: &str, generation: u64) -> anyhow::Result<bool> {
        if std::mem::take(&mut *self.relock.lock().unwrap()) {
            let found = self.locks.lock().unwrap()[name].clone();
            self.write_lock(name, &found.id, &found.holder);
        }
        let mut locks = self.locks.lock().unwrap();
        if locks.get(name).is_none_or(|l| l.generation != generation) {
            return Ok(false);
        }
        locks.remove(name);
        drop(locks);
        Ok(true)
    }
}

/// A launcher that runs nothing: a run is an error.
struct NoRuns;

#[async_trait]
impl sandcastle_core::process::Launcher for NoRuns {
    async fn run(&self, cmd: &Cmd) -> anyhow::Result<sandcastle_core::process::Output> {
        anyhow::bail!("no command runs here: {cmd:?}")
    }

    async fn spawn(&self, cmd: &Cmd, _: &Path) -> anyhow::Result<String> {
        anyhow::bail!("no command runs here: {cmd:?}")
    }
}

/// The `IaC` runner as one execution runs it.
pub struct IacAs {
    pub iac: Arc<FakeIac>,
}

#[async_trait]
impl IacRunner for IacAs {
    async fn apply(&self, request: &ApplyRequest) -> anyhow::Result<Logged<StackOutput>> {
        self.iac.apply_as(request).await
    }

    async fn destroy(&self, request: &ApplyRequest) -> anyhow::Result<String> {
        self.iac.destroy_as(request).await
    }

    async fn state(&self, name: &str, binary: &str, _: &str) -> anyhow::Result<Vec<String>> {
        if self.iac.file(name).exists() {
            self.iac.invoke(binary)?;
        }
        self.iac.addresses(name)
    }

    /// The product's own reader of the state file and maker of import
    /// commands (`sandcastle-iac`), on the double's state: it runs no
    /// command.
    async fn outside(
        &self,
        request: &ApplyRequest,
        labelled: &[Labelled],
    ) -> anyhow::Result<Vec<Outside>> {
        let tofu = sandcastle_iac::Tofu {
            clock: self.iac.clock.clone(),
            launcher: Arc::new(NoRuns),
            state_dir: self.iac.state_dir.clone(),
            plugin_cache: self.iac.state_dir.with_file_name("plugins"),
            settings: SETTINGS_PATH.into(),
            left_locks: None,
        };
        tofu.outside(request, labelled).await
    }

    async fn version(&self, binary: &str) -> anyhow::Result<String> {
        self.iac.invoke(binary).map(|(_, version)| version)
    }

    async fn remove_state(&self, name: &str) -> anyhow::Result<()> {
        match std::fs::remove_file(self.iac.file(name)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }
}
