//! The double of `tofu` in the containers of the long-lived roots: a
//! `Launcher` that answers the commands `sandcastle_iac` runs for a root as
//! `OpenTofu` documents them, on the `gcs` backend the root's own `main.tf`
//! declares, its state and lock in the storage double. It reads no more of
//! the code than that backend: a root is as its state when its `main.tf` is
//! the one applied last.
//!
//! - `init` reads the backend of its `-chdir` and writes the dependency
//!   lock file `.terraform.lock.hcl`, another one each time (a provider
//!   released meanwhile); with `-lockfile=readonly` it takes the one there.
//! - `plan` takes the state's native lock unless `-lock=false`
//!   (`<prefix>/default.tflock`, written only while absent, else `Error
//!   acquiring the state lock`), writes a plan file of its own bytes to
//!   `-out`, and with `-detailed-exitcode` exits 2 when it has changes.
//! - `apply <plan file>` takes the lock, refuses a plan of another serial
//!   of the state (`Saved plan is stale`), and writes the state.
//! - Each prints more lines than an excerpt shows, the first naming the
//!   command.
//!
//! What each command was given is kept ([`RootsTofu::ran`]); one is held
//! midway, its lock taken, until the test releases it ([`RootsTofu::hold`]).

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use sandcastle_core::process::{Cmd, Launcher, Output};
use sandcastle_gcp::double::Google;
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::tofu::VERSION;

/// One command, with what it read as it began.
#[derive(Debug, Clone)]
pub struct Ran {
    /// `init`, `plan` or `apply`, and its arguments after it.
    pub verb: String,
    pub args: Vec<String>,
    /// The root's directory it ran in.
    pub dir: PathBuf,
    pub env: BTreeMap<String, String>,
    /// The bytes of the binary run.
    pub binary: Vec<u8>,
    /// The names of the files of its directory, and the lock file's bytes.
    pub files: Vec<String>,
    pub lock: Option<Vec<u8>>,
    /// The plan file an `apply` was given.
    pub plan: Option<Vec<u8>>,
}

impl Ran {
    /// The root it ran for: the name of its directory.
    pub fn root(&self) -> &str {
        self.dir.file_name().unwrap().to_str().unwrap()
    }
}

/// A command held midway: told once it is, and let go.
pub struct Held {
    pub reached: oneshot::Receiver<()>,
    pub release: oneshot::Sender<()>,
}

type Hold = (String, oneshot::Sender<()>, oneshot::Receiver<()>);

pub struct RootsTofu {
    google: Arc<Google>,
    ran: Mutex<Vec<Ran>>,
    /// Counts the lock files and plans made: no two have the same bytes.
    made: Mutex<u64>,
    held: Mutex<Option<Hold>>,
}

const LOCK_FILE: &str = ".terraform.lock.hcl";

fn exit(code: i32, stdout: String, stderr: &str) -> Output {
    Output {
        code: Some(code),
        stdout,
        stderr: stderr.into(),
    }
}

/// 100 lines, the first naming `what`.
fn lines(what: &str) -> String {
    let rest: String = (2..=100).map(|i| format!("{what}: line {i}\n")).collect();
    format!("{what}: first line\n{rest}")
}

/// The bucket and prefix of the `gcs` backend `code` declares.
fn backend(code: &str) -> Option<(String, String)> {
    let (_, block) = code.split_once("backend \"gcs\"")?;
    let value = |name: &str| {
        let (_, rest) = block.split_once(&format!("{name} = \""))?;
        Some(rest.split_once('"')?.0.to_owned())
    };
    Some((value("bucket")?, value("prefix")?))
}

impl RootsTofu {
    pub fn new(google: Arc<Google>) -> Self {
        Self {
            google,
            ran: Mutex::default(),
            made: Mutex::default(),
            held: Mutex::default(),
        }
    }

    /// Every command run in a root's directory so far, in order.
    pub fn ran(&self) -> Vec<Ran> {
        self.ran.lock().unwrap().clone()
    }

    /// Holds the next `verb` midway.
    pub fn hold(&self, verb: &str) -> Held {
        let ((told, reached), (release, released)) = (oneshot::channel(), oneshot::channel());
        *self.held.lock().unwrap() = Some((verb.into(), told, released));
        Held { reached, release }
    }

    fn next(&self) -> u64 {
        let mut made = self.made.lock().unwrap();
        *made += 1;
        *made
    }

    /// The state at `(bucket, prefix)`; an empty one when there is none.
    fn state(&self, (bucket, prefix): &(String, String)) -> Value {
        let state = self
            .google
            .object(bucket, &format!("{prefix}/default.tfstate"));
        state.map_or_else(
            || json!({"version": 4, "serial": 0, "applied": null}),
            |(_, bytes)| serde_json::from_slice(&bytes).unwrap(),
        )
    }

    fn init(&self, dir: &Path, args: &[String]) -> Output {
        let lock = dir.join(LOCK_FILE);
        if args.iter().any(|a| a == "-lockfile=readonly") {
            if !lock.exists() {
                return exit(
                    1,
                    String::new(),
                    "Error: Provider dependency changes detected\n",
                );
            }
        } else {
            let text = format!("# the providers of init {}\n", self.next());
            std::fs::write(lock, text).unwrap();
        }
        exit(
            0,
            "Successfully configured the backend \"gcs\"!\n".into(),
            "",
        )
    }

    fn plan(&self, args: &[String], code: &str, state: &Value) -> Output {
        let changed = state["applied"] != code;
        if let Some(out) = args.iter().find_map(|a| a.strip_prefix("-out=")) {
            let plan = json!({"plan": self.next(), "serial": state["serial"], "code": code});
            std::fs::write(out, plan.to_string()).unwrap();
        }
        let detailed = args.iter().any(|a| a == "-detailed-exitcode");
        exit(if detailed && changed { 2 } else { 0 }, String::new(), "")
    }

    fn apply(&self, plan: &[u8], at: &(String, String), state: &Value) -> Output {
        let plan: Value = serde_json::from_slice(plan).unwrap();
        if plan["serial"] != state["serial"] {
            return exit(1, String::new(), "Error: Saved plan is stale\n");
        }
        let serial = state["serial"].as_u64().unwrap() + 1;
        let state = json!({"version": 4, "serial": serial, "applied": plan["code"]});
        let name = format!("{}/default.tfstate", at.1);
        self.google
            .put(&at.0, &name, state.to_string().as_bytes(), None);
        exit(0, String::new(), "")
    }
}

#[async_trait]
impl Launcher for RootsTofu {
    async fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
        if cmd.args.first().map(String::as_str) == Some("version") {
            let version = json!({"terraform_version": VERSION, "platform": "linux_amd64"});
            return Ok(exit(0, version.to_string(), ""));
        }
        let dir = cmd.args.first().and_then(|a| a.strip_prefix("-chdir="));
        let (Some(dir), Some(verb)) = (dir.map(PathBuf::from), cmd.args.get(1)) else {
            anyhow::bail!("the roots' tofu double does not run {:?}", cmd.args);
        };
        let args = cmd.args[2..].to_vec();
        let files = std::fs::read_dir(&dir)?.map(|f| f.unwrap().file_name());
        let mut files: Vec<String> = files.map(|f| f.into_string().unwrap()).collect();
        files.sort();
        let plan = (args.last().filter(|_| verb == "apply")).map(|p| std::fs::read(p).unwrap());
        let ran = Ran {
            verb: verb.clone(),
            args: args.clone(),
            env: cmd.env.clone(),
            binary: std::fs::read(&cmd.program)?,
            files,
            lock: std::fs::read(dir.join(LOCK_FILE)).ok(),
            plan: plan.clone(),
            dir: dir.clone(),
        };
        let what = format!("{verb} {} of {}", self.next(), ran.root());
        self.ran.lock().unwrap().push(ran);
        let code = std::fs::read_to_string(dir.join("main.tf"))?;
        let Some(at) = backend(&code) else {
            return Ok(exit(
                1,
                String::new(),
                "Error: the root declares no gcs backend\n",
            ));
        };
        if verb == "init" {
            return Ok(self.init(&dir, &args));
        }
        let lock = format!("{}/default.tflock", at.1);
        let locks = !args.iter().any(|a| a == "-lock=false");
        if locks && (self.google.put(&at.0, &lock, b"{}", Some(0))).is_none() {
            return Ok(exit(
                1,
                String::new(),
                "Error: Error acquiring the state lock\n",
            ));
        }
        let held = self.held.lock().unwrap().take_if(|(v, ..)| v == verb);
        if let Some((_, told, released)) = held {
            let _ = told.send(());
            let _ = released.await;
        }
        let state = self.state(&at);
        let mut done = match plan {
            Some(plan) => self.apply(&plan, &at, &state),
            None => self.plan(&args, &code, &state),
        };
        if locks {
            self.google.remove(&at.0, &lock);
        }
        done.stdout = lines(&what);
        Ok(done)
    }

    async fn spawn(&self, cmd: &Cmd, _log: &Path) -> anyhow::Result<String> {
        anyhow::bail!("the roots' tofu double spawns nothing: {:?}", cmd.args)
    }
}
