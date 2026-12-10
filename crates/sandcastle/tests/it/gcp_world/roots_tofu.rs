//! The double of `tofu` in the containers of the long-lived roots: a
//! `Launcher` that answers the commands `sandcastle_iac` runs for a root as
//! `OpenTofu` documents them, on the backend the root's own `main.tf`
//! declares ([`super::roots_backend`]), its state and lock in the storage
//! double. It reads no more of the code than that backend: a root is as its
//! state when its `main.tf` is the one applied last.
//!
//! - `init` writes the backend of its `-chdir` into `terraform.tfstate` of
//!   its data directory, then opens the state: one that does not exist is
//!   made under its native lock, whatever `-lock` says. Where the root's
//!   directory carries a local state it writes no backend: the migration it
//!   asks about is refused (`-input=false`), the lock taken and given back.
//!   Then it writes the dependency lock file `.terraform.lock.hcl`, another
//!   one each time (a provider released meanwhile); with
//!   `-lockfile=readonly` it takes the one there.
//! - `plan` takes the state's native lock unless `-lock=false`, writes a plan
//!   file of its own bytes to `-out`, and with `-detailed-exitcode` exits 2
//!   when it has changes.
//! - `apply <plan file>` takes the lock, refuses a plan of another serial
//!   of the state (`Saved plan is stale`), and writes the state.
//! - Each prints more lines than an excerpt shows, the first naming the
//!   command.
//!
//! A lock names who took it, `<user>@<host>`, the user as Go reads it from
//! the container's password file ([`Container`]).
//!
//! What each command was given is kept ([`RootsTofu::ran`]); one is held
//! midway, its lock taken, until the test releases it ([`RootsTofu::hold`]).

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use sandcastle::gcp::Passwd;
use sandcastle_core::process::{Cmd, Launcher, Output};
use sandcastle_gcp::double::Google;
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::{roots_backend::Backend, tofu::VERSION};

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
    /// Whether its containers' password file is as the launcher left it.
    unprepared: Mutex<bool>,
    /// Counts the lock files and plans made: no two have the same bytes.
    made: Mutex<u64>,
    held: Mutex<Option<Hold>>,
    /// Whether its containers have no password file.
    no_passwd: Mutex<bool>,
    /// The roots whose applies fail.
    fails: Mutex<Vec<String>>,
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
    (2..=100).fold(format!("{what}: first line\n"), |text, i| {
        text + &format!("{what}: line {i}\n")
    })
}

/// The password file of the roots job's image.
const PASSWD: &str = "root:x:0:0:root:/root:/bin/bash\n\
    daemon:x:1:1:daemon:/usr/sbin:/usr/sbin/nologin\n";

/// The `tofu` in one container, whose password file is its own.
pub struct Container {
    tofu: Arc<RootsTofu>,
    /// The file `tofu` reads.
    passwd: PathBuf,
    uid: u32,
}

/// The user name a Go binary built without cgo finds for `uid`: that of its
/// first whole entry in the password file `text`, else `$USER`.
fn user(text: &str, uid: u32, env: &BTreeMap<String, String>) -> String {
    let mut entries = text.lines().map(|l| l.split(':').collect::<Vec<_>>());
    let entry = entries.find(|e| {
        e.len() >= 6 && e[2] == uid.to_string() && !e[0].is_empty() && !e[0].starts_with(['+', '-'])
    });
    entry.map_or_else(
        || env.get("USER").cloned().unwrap_or_default(),
        |e| e[0].to_owned(),
    )
}

#[async_trait]
impl Launcher for Container {
    async fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
        let passwd = std::fs::read_to_string(&self.passwd)?;
        let user = user(&passwd, self.uid, &cmd.env);
        // every container of Cloud Run has this host name
        self.tofu.run(cmd, &format!("{user}@localhost")).await
    }

    async fn spawn(&self, cmd: &Cmd, _log: &Path) -> anyhow::Result<String> {
        anyhow::bail!("the roots' tofu double spawns nothing: {:?}", cmd.args)
    }
}

impl RootsTofu {
    /// A new container's `tofu`, and the password file in its directory
    /// `dir` for the launcher to prepare.
    pub fn container(self: &Arc<Self>, dir: &Path) -> (Container, Passwd) {
        let (path, uid) = (dir.join("passwd"), 0);
        if !*self.no_passwd.lock().unwrap() {
            std::fs::write(&path, PASSWD).unwrap();
        }
        let passwd = if *self.unprepared.lock().unwrap() {
            let image = dir.join("passwd-of-the-image");
            std::fs::write(&image, PASSWD).unwrap();
            image
        } else {
            path.clone()
        };
        let tofu = self.clone();
        (
            Container { tofu, passwd, uid },
            Passwd {
                path,
                uid: Some(uid),
            },
        )
    }

    /// From now on no container's `tofu` sees what the launcher prepared.
    pub fn unprepare(&self) {
        *self.unprepared.lock().unwrap() = true;
    }

    pub fn new(google: Arc<Google>) -> Self {
        Self {
            google,
            ran: Mutex::default(),
            unprepared: Mutex::default(),
            made: Mutex::default(),
            held: Mutex::default(),
            no_passwd: Mutex::default(),
            fails: Mutex::default(),
        }
    }

    /// The applies of `root` fail from now on, or no root's.
    pub fn fails(&self, root: Option<&str>) {
        *self.fails.lock().unwrap() = root.map(str::to_owned).into_iter().collect();
    }

    /// From now on no container's password file can be written.
    pub fn lose_the_password_file(&self) {
        *self.no_passwd.lock().unwrap() = true;
    }

    /// Every command run in a root's directory so far, in order.
    pub fn ran(&self) -> Vec<Ran> {
        self.ran.lock().unwrap().clone()
    }

    /// Holds the next `what` midway, its lock taken: a verb, or a verb and
    /// the root it runs for (`apply dns`). An `init` that makes no state
    /// takes no lock and is not held.
    pub fn hold(&self, what: &str) -> Held {
        let ((told, reached), (release, released)) = (oneshot::channel(), oneshot::channel());
        *self.held.lock().unwrap() = Some((what.into(), told, released));
        Held { reached, release }
    }

    /// Stands here while the test holds `verb` for `root`.
    async fn midway(&self, verb: &str, root: &str) {
        let named = format!("{verb} {root}");
        let held = (self.held.lock().unwrap()).take_if(|(v, ..)| *v == verb || *v == named);
        if let Some((_, told, released)) = held {
            let _ = told.send(());
            let _ = released.await;
        }
    }

    fn next(&self) -> u64 {
        let mut made = self.made.lock().unwrap();
        *made += 1;
        *made
    }

    async fn init(&self, ran: &Ran, at: &Backend, who: &str) -> Output {
        let refused = |e: &str| exit(1, String::new(), e);
        let local = std::fs::read(ran.dir.join("terraform.tfstate")).unwrap_or_default();
        if local.is_empty() {
            at.write(Path::new(&ran.env["TF_DATA_DIR"]));
        }
        if !local.is_empty() || at.state(&self.google).is_none() {
            let lock = match at.lock(&self.google, who, "init") {
                Ok(lock) => lock,
                Err(e) => return refused(&format!("Error: Error loading state: {e}")),
            };
            self.midway("init", ran.root()).await;
            if at.state(&self.google).is_none() {
                at.save(&self.google, &super::roots_backend::empty());
            }
            at.unlock(&self.google, lock);
        }
        if !local.is_empty() {
            return refused("Error: Error asking for state migration action: input is disabled\n");
        }
        let lock = ran.dir.join(LOCK_FILE);
        if ran.args.iter().any(|a| a == "-lockfile=readonly") {
            if !lock.exists() {
                return refused("Error: Provider dependency changes detected\n");
            }
        } else {
            let text = format!("# the providers of init {}\n", self.next());
            std::fs::write(lock, text).unwrap();
        }
        let done = format!("Successfully configured the backend {:?}!\n", at.kind);
        exit(0, done, "")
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

    fn apply(&self, plan: &[u8], at: &Backend, state: &Value) -> Output {
        let plan: Value = serde_json::from_slice(plan).unwrap();
        if plan["serial"] != state["serial"] {
            return exit(1, String::new(), "Error: Saved plan is stale\n");
        }
        let serial = state["serial"].as_u64().unwrap() + 1;
        let state = json!({"version": 4, "serial": serial, "applied": plan["code"]});
        at.save(&self.google, &state);
        exit(0, String::new(), "")
    }

    /// What `cmd` does, run by `who`.
    async fn run(&self, cmd: &Cmd, who: &str) -> anyhow::Result<Output> {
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
        self.ran.lock().unwrap().push(ran.clone());
        let code = std::fs::read_to_string(dir.join("main.tf"))?;
        let Some(at) = Backend::of(&code) else {
            return Ok(exit(
                1,
                String::new(),
                "Error: the root declares no backend\n",
            ));
        };
        if verb == "init" {
            return Ok(self.init(&ran, &at, who).await);
        }
        let lock = if args.iter().any(|a| a == "-lock=false") {
            None
        } else {
            match at.lock(&self.google, who, verb) {
                Ok(lock) => Some(lock),
                Err(e) => {
                    let e = format!("Error: Error acquiring the state lock\n\nError message: {e}");
                    return Ok(exit(1, String::new(), &e));
                }
            }
        };
        self.midway(verb, ran.root()).await;
        let state = at.state(&self.google).unwrap();
        let fails = (self.fails.lock().unwrap()).contains(&ran.root().to_owned());
        let mut done = plan.map_or_else(
            || self.plan(&args, &code, &state),
            |plan| {
                if fails {
                    return exit(1, String::new(), "Error: Error creating Network: 403\n");
                }
                self.apply(&plan, &at, &state)
            },
        );
        if let Some(lock) = lock {
            at.unlock(&self.google, lock);
        }
        done.stdout = lines(&what);
        Ok(done)
    }
}
