//! The double of `tofu` on the `gcs` backend: a `Launcher` that answers the
//! commands `GcsTofu` runs as `OpenTofu` documents them, its state and lock
//! in the storage double and the stack's one Cloud Run service per built
//! image in the services double. It does not read the stack.
//!
//! - `init` reads the backend of its `-chdir` (the override file, or the
//!   scratch module's `backend.tf.json`): its bucket and prefix.
//! - `init`, `apply` and `destroy` get the backend's state manager, which
//!   creates a missing `<prefix>/default.tfstate` (an empty state) under the
//!   native lock whatever `-lock` says: `<prefix>/default.tflock` written
//!   only while absent, else `Error acquiring the state lock`, then removed.
//! - `apply` and `destroy` lock as the backend does unless `-lock=false`:
//!   `<prefix>/default.tflock` written only while absent, else `Error
//!   acquiring the state lock`, removed at the end. They write
//!   `<prefix>/default.tfstate`, format 4: after an apply, one
//!   `google_cloud_run_v2_service` per service of `-var images=…` or
//!   `-var assets=…` (each asset directory's files read, as
//!   [`Applied::assets`] keeps them) (its `uid`
//!   the service's in the double, which the apply makes, labelled with the
//!   staging and the instance, created by the deployer `DEPLOYER` at the
//!   clock's time) and the `sandcastle` output; with [`TofuDouble::migrate`]
//!   tasks and hello served, hello's migration job too, as the example's stack
//!   declares it (`google_cloud_run_v2_job.hello_migrate`,
//!   `<instance>-<name>-hello-migrate` in the run double, labelled and
//!   created as the services are, its short name the output's `migrate`);
//!   after a destroy, no resource (the services and the job dropped). As the provider does, an apply that
//!   would create a service whose name exists outside its state fails
//!   (`Error 409 … already exists`) before it changes anything. With
//!   `unrecorded` the next apply creates its services, then yields before
//!   its state holds them: an execution stopped then (`mid-apply`) leaves
//!   them outside.
//! - `import <address> <id>` gets the state manager and locks as `apply`
//!   does; the `id` is a service's full name in the services double, put in
//!   the state at `address` (`[module.<m>.]<type>.<name>`) with its `uid`
//!   (a job's full name in the run double, likewise); an address already
//!   in the state, or an unknown service or job, fails.
//! - `apply` and `destroy` yield once before they change anything: an
//!   execution stopped then (`mid-apply`, `mid-destroy`) changed nothing.
//! - `output -json` prints the state's outputs; `state list` the state's
//!   addresses, or exits 1 with `No state file was found!` without one;
//!   `version -json` reports 1.13.11.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use sandcastle_core::{
    clock::ManualClock,
    process::{Cmd, Launcher, Output, StopAt},
};
use sandcastle_gcp::double::Google;
use serde_json::{Value, json};
use tokio::sync::{Notify, oneshot};

use state::addresses;

mod apply;
mod state;

/// The version the double reports.
pub const VERSION: &str = "1.13.11";

/// The settings' `deployer_account`, the identity applies run as.
pub const DEPLOYER: &str = "d@p.iam.gserviceaccount.com";

/// A file as a command read it, or why not.
pub type Read = Result<Vec<u8>, String>;

/// The files of a directory by their paths in it, each read or why not.
pub type Files = BTreeMap<String, Result<Vec<u8>, String>>;

/// One apply or import, as the double saw it.
#[derive(Debug, Clone)]
pub struct Applied {
    /// `-var images=…`: each service's image.
    pub images: BTreeMap<String, String>,
    /// `-var assets=…`: each service's directory of assets, its files as
    /// the command read them.
    pub assets: BTreeMap<String, Files>,
    /// Sandcastle's record at the state's prefix while it ran.
    pub lock: Option<Value>,
}

pub struct TofuDouble {
    google: Arc<Google>,
    /// `projects/{p}/locations/{r}`: where the services are.
    parent: String,
    /// The label `sandcastle-instance` of the services.
    instance: String,
    /// Each `-chdir` initialised: its bucket and prefix.
    backends: Mutex<BTreeMap<PathBuf, (String, String)>>,
    pub applies: Mutex<Vec<Applied>>,
    /// Each `import`, its inputs as an apply's.
    pub imports: Mutex<Vec<Applied>>,
    /// Every command, in order.
    pub commands: Mutex<Vec<Cmd>>,
    /// The files of `TF_VAR_read_state` of each command given it, as it
    /// read them (or why not), by its verb: what the stack's
    /// `terraform_remote_state` reads.
    pub read_state: Mutex<Vec<(String, Vec<Read>)>>,
    clock: Arc<ManualClock>,
    pub unrecorded: Mutex<bool>,
    pub interrupted: Notify,
    change_exit: Mutex<Option<oneshot::Receiver<bool>>>,
    pub init_delay: Mutex<std::time::Duration>,
    /// The tasks of hello's migration job, which the stack declares as the
    /// example's does; 0: it declares none.
    pub migrate: Mutex<usize>,
}

fn exit(code: i32, stdout: &str, stderr: &str) -> Output {
    Output {
        code: Some(code),
        stdout: stdout.into(),
        stderr: stderr.into(),
    }
}

/// The value of `-var <name>=…` among `args`.
fn var<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    let prefix = format!("{name}=");
    args.windows(2)
        .find(|w| w[0] == "-var" && w[1].starts_with(&prefix))
        .map(|w| &w[1][prefix.len()..])
}

impl TofuDouble {
    /// Keep the next apply or destroy running after `SIGINT` until the test
    /// tells it to complete normally (true) or fail before changing state.
    pub fn hold_change(&self) -> oneshot::Sender<bool> {
        let (exit, receive) = oneshot::channel();
        *self.change_exit.lock().unwrap() = Some(receive);
        exit
    }

    pub fn new(google: Arc<Google>, parent: &str, instance: &str, clock: Arc<ManualClock>) -> Self {
        Self {
            google,
            parent: parent.into(),
            instance: instance.into(),
            backends: Mutex::default(),
            applies: Mutex::default(),
            imports: Mutex::default(),
            commands: Mutex::default(),
            read_state: Mutex::default(),
            clock,
            unrecorded: Mutex::default(),
            interrupted: Notify::new(),
            change_exit: Mutex::default(),
            init_delay: Mutex::default(),
            migrate: Mutex::default(),
        }
    }
}

#[async_trait]
impl Launcher for TofuDouble {
    async fn run_stoppable(&self, cmd: &Cmd, stop: StopAt<'_>) -> anyhow::Result<Output> {
        stop.check()?;
        stop.wait(self.run(cmd), || self.interrupted.notify_one())
            .await
    }
    async fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
        let args = cmd.args.clone();
        self.commands.lock().unwrap().push(cmd.clone());
        if let Some(list) = cmd.env.get("TF_VAR_read_state") {
            let paths: Vec<String> = serde_json::from_str(list)?;
            let files = paths
                .iter()
                .map(|p| std::fs::read(p).map_err(|e| e.to_string()));
            let verb = args.get(1).cloned().unwrap_or_default();
            self.read_state
                .lock()
                .unwrap()
                .push((verb, files.collect()));
        }
        if args.first().map(String::as_str) == Some("version") {
            let version = json!({"terraform_version": VERSION, "platform": "linux_amd64"});
            return Ok(exit(0, &version.to_string(), ""));
        }
        let dir = args
            .first()
            .and_then(|a| a.strip_prefix("-chdir="))
            .map(PathBuf::from);
        let Some(dir) = dir else {
            return Ok(exit(
                1,
                "",
                "Error: the double runs every command with -chdir\n",
            ));
        };
        let verb = args.get(1).map_or("", String::as_str);
        if verb == "init" {
            let delay = std::mem::take(&mut *self.init_delay.lock().unwrap());
            if !delay.is_zero() {
                self.clock.advance(delay);
            }
            return Ok(self.init(&dir));
        }
        if matches!(verb, "apply" | "destroy") {
            let held = self.change_exit.lock().unwrap().take();
            if let Some(held) = held
                && !held.await?
            {
                return Ok(exit(1, "", "Interrupted. State saved."));
            }
        }
        let backend = self.backends.lock().unwrap().get(&dir).cloned();
        let Some((bucket, prefix)) = backend else {
            return Ok(exit(
                1,
                "",
                "Error: Backend initialization required, please run \"tofu init\"\n",
            ));
        };
        Ok(match (verb, args.get(2).map(String::as_str)) {
            ("apply", _) if std::mem::take(&mut *self.unrecorded.lock().unwrap()) => {
                let made = self.create_unrecorded(&args);
                // created, not yet in the state: an execution stopped now
                // (`mid-apply`) leaves them outside
                tokio::task::yield_now().await;
                self.change(verb, &args, (&bucket, &prefix), &made)
            }
            ("apply" | "destroy", _) => {
                tokio::task::yield_now().await;
                self.change(verb, &args, (&bucket, &prefix), &[])
            }
            ("import", _) => {
                self.imports.lock().unwrap().push(Applied::of(&args, None));
                self.import(&args, &bucket, &prefix)
            }
            ("output", _) => {
                let state = self.state(&bucket, &prefix).unwrap_or_else(|| json!({}));
                let mut outputs = state["outputs"].clone();
                for output in outputs
                    .as_object_mut()
                    .into_iter()
                    .flat_map(|o| o.values_mut())
                {
                    output["sensitive"] = json!(false);
                }
                exit(0, &outputs.to_string(), "")
            }
            ("state", Some("list")) => self.state(&bucket, &prefix).map_or_else(
                || exit(1, "", "No state file was found!\n"),
                |state| exit(0, &addresses(&state), ""),
            ),
            _ => exit(1, "", &format!("Error: the double does not run {args:?}\n")),
        })
    }

    async fn spawn(&self, cmd: &Cmd, _log: &Path) -> anyhow::Result<String> {
        anyhow::bail!("the tofu double spawns nothing: {:?}", cmd.args)
    }
}
