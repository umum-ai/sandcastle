//! The backend locks of the long-lived roots in the Google Cloud world: a
//! run killed while its `tofu` holds one ([`Roots::killed_in`]), the lock on
//! a root's state and one put there ([`Roots::lock`], [`Roots::plant`]), a
//! run that waits for one ([`Roots::waited`]), the next start after one that
//! left one ([`Roots::left`]), and what a root failed on ([`Roots::cause`]).

use std::{path::Path, time::Duration};

use http_body_util::BodyExt;
use sandcastle_core::{ops::LEASE_LIVENESS, roots::ROOT_RUNS};
use sandcastle_gcp::{
    double::run::{End, Ran},
    root_locks::{LOCK_POLL, LOCK_WAIT},
};
use serde_json::{Value, json};
use tokio::task::JoinHandle;
use tower::ServiceExt;

use super::{
    APPROVER,
    roots::{NETWORK, PLATFORM, Returned, Roots, STATES, code},
};

/// A branch whose `network` carries a local state in the repository.
pub const NETWORK_LOCAL: &str = "network-local";
/// A branch whose `network` keeps its state in a backend of another kind.
pub const NETWORK_S3: &str = "network-s3";
/// Where the double keeps the objects of that backend.
pub const S3: &str = "s3.platform-states";

/// Writes the two branches under `repos` for the fake GitHub.
pub fn branches(repos: &Path) {
    let gcs = code("network", "changed");
    for (branch, text) in [
        (NETWORK_LOCAL, gcs.clone()),
        (NETWORK_S3, gcs.replace("\"gcs\"", "\"s3\"")),
    ] {
        let root = repos.join(PLATFORM).join(branch).join("roots/network");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("main.tf"), text).unwrap();
        if branch == NETWORK_LOCAL {
            std::fs::write(root.join("terraform.tfstate"), "{\"version\": 4}\n").unwrap();
        }
        std::fs::write(repos.join(PLATFORM).join(branch).join(".base"), "main\n").unwrap();
    }
}

/// A lock's bytes as `who` (`<user>@<host>`) would have written them.
pub fn taken_by(who: &str) -> Vec<u8> {
    json!({"ID": "x", "Operation": "OperationTypePlan", "Who": who})
        .to_string()
        .into_bytes()
}

/// The launch key of `ran`.
pub fn key(ran: &Ran) -> &str {
    let at = ran.args.iter().position(|a| a == "--launch").unwrap();
    &ran.args[at + 1]
}

/// The owner the lock of a command of `ran` names.
pub fn owner(ran: &Ran) -> String {
    format!("sandcastle-{}@localhost", key(ran))
}

impl Roots {
    /// A PR whose first plan start died holding the lock on `network`: its
    /// number, that start and the next one, launched.
    pub async fn left() -> (Self, u64, Ran, Ran) {
        let roots = Self::quiet().await;
        let n = roots.open(NETWORK).await;
        let dead = roots.planning(n).await;
        roots.killed_in(&dead, "plan").await;
        roots.stale();
        let next = roots.launched("root-run").await;
        (roots, n, dead, next)
    }

    /// The requests for the lock on `network`, by their method, after the
    /// first `before`, which the runs before made.
    pub fn lock_calls(&self, before: usize) -> Vec<String> {
        let calls = self.stand.google.storage_calls().into_iter();
        calls
            .filter(|c| c.bucket == STATES && c.object == "network/default.tflock")
            .map(|c| c.method)
            .skip(before)
            .collect()
    }

    /// The lock on the state of `root`: its generation and its owner.
    pub fn lock(&self, root: &str) -> Option<(u64, String)> {
        let (generation, lock) = self
            .stand
            .google
            .object(STATES, &format!("{root}/default.tflock"))?;
        let lock: Value = serde_json::from_slice(&lock).unwrap();
        Some((generation, lock["Who"].as_str().unwrap().to_owned()))
    }

    /// Puts the lock `bytes` on the state of `root`: its generation.
    pub fn plant(&self, root: &str, bytes: &[u8]) -> u64 {
        let name = format!("{root}/default.tflock");
        let put = self.stand.google.put(STATES, &name, bytes, None);
        put.unwrap()
    }

    /// Runs the container of `ran` until its `tofu` is midway in `what`
    /// ([`super::roots_tofu::RootsTofu::hold`]) and kills it there: the lock
    /// it took stays, and Cloud Run reports the execution failed.
    pub async fn killed_in(&self, ran: &Ran, what: &str) {
        let held = self.tofu().hold(what);
        let container = self.start(ran);
        held.reached.await.unwrap();
        self.kill(ran, container).await;
    }

    /// Kills the container of `ran` where it is.
    pub async fn kill(&self, ran: &Ran, container: JoinHandle<Returned>) {
        container.abort();
        let _ = container.await;
        self.stand.google.run.end(&ran.name, End::Failed);
    }

    /// Lets a killed start's renewals go stale.
    pub fn stale(&self) {
        self.stand.clock.advance(LEASE_LIVENESS);
    }

    /// The last execution of the roots job that runs `verb`, launched by a
    /// pass run now.
    pub async fn launched(&self, verb: &str) -> Ran {
        let before = self.executions(verb).len();
        self.pass().await;
        let mut all = self.executions(verb);
        assert!(all.len() > before, "the pass launched no {verb}");
        all.pop().unwrap()
    }

    /// The plan run of PR `n`, approved now and launched by a pass.
    pub async fn planning(&self, n: u64) -> Ran {
        self.approve(n).await;
        self.pass().await;
        let runs = self.executions("root-run").into_iter().rev();
        let basis = format!("{PLATFORM}#{n}");
        let mut runs = runs.filter(|r| {
            let run = self.mark(r)["run"].as_str().unwrap().to_owned();
            self.stored(&format!("{ROOT_RUNS}{run}"))["basis"] == basis
        });
        runs.next().unwrap()
    }

    /// PR `n` planned on that run, and published: its last plan set.
    pub async fn planned(&self, n: u64) -> String {
        let plan = self.planning(n).await;
        assert_eq!(self.run(&plan).await, Ok(true));
        self.pass().await;
        self.set(n)
    }

    /// An approver's `unlock-root` of `root`.
    pub async fn unlock(&self, root: &str) -> Value {
        let path = format!("/v1/root-locks/{PLATFORM}/{root}/unlock");
        self.rest("POST", &path, APPROVER).await
    }

    /// Runs `container` on while it waits for a lock: its answer, and how
    /// long it waited, at most a minute more than it may. `renewing` others
    /// sleep beside it.
    pub async fn waited(
        &self,
        container: JoinHandle<Returned>,
        renewing: usize,
    ) -> (Returned, Duration) {
        let mut waited = Duration::ZERO;
        while waited < LOCK_WAIT + Duration::from_mins(1) {
            // its own renewals and its look at the lock
            tokio::select! {
                () = self.stand.clock.until_sleeping(renewing + 2) => {}
                () = async { while !container.is_finished() { tokio::task::yield_now().await; } } => break,
            }
            self.stand.clock.advance(LOCK_POLL);
            waited += LOCK_POLL;
        }
        (container.await.unwrap(), waited)
    }

    /// Why `root` of PR `n` reads failed: the cause in the status, which the
    /// PR's reply holds too.
    pub async fn cause(&self, n: u64, root: &str) -> String {
        let status = self.status(n).await;
        let mut roots = status["roots"].as_array().unwrap().iter();
        let root = roots.find(|r| r["root"] == root).unwrap();
        assert_eq!(root["state"], "failed", "{status}");
        let cause = root["cause"].as_str().unwrap().to_owned();
        let reply = self.reply(n).await;
        assert!(reply.contains(&cause), "{reply}");
        cause
    }

    /// `action` (`push`, `close`) on PR `n` on GitHub, delivered.
    pub async fn act(&self, n: u64, action: &str) {
        let (path, delivered) = match action {
            "push" => (format!("pulls/{n}/push"), "synchronize"),
            _ => (format!("issues/{n}/{action}"), "closed"),
        };
        let path = format!("/_stand/repos/{PLATFORM}/{path}");
        self.stand.on_fake(&path, "").await;
        let path = format!("/repos/{PLATFORM}/pulls/{n}");
        let request = axum::http::Request::get(path)
            .body(axum::body::Body::empty())
            .unwrap();
        let answer = self.stand.fake.clone().oneshot(request).await.unwrap();
        let pull = answer.into_body().collect().await.unwrap().to_bytes();
        let pull: Value = serde_json::from_slice(&pull).unwrap();
        self.deliver_pull(delivered, &pull).await;
    }
}
