//! The Google Cloud world of the long-lived roots: a [`Stand`] whose config
//! lists the roots `network`, `app` (following it) and `dns` of
//! [`PLATFORM`], each with a `gcs` backend of its own in the bucket
//! [`STATES`]; their runs are executions of the roots job, each container
//! with an empty work directory ([`Stand::root_container`]) and the roots'
//! `tofu` double ([`super::roots_tofu`]). `serve` runs no loop there: a step
//! is taken by [`Roots::pass`], one pass of `sandcastle reconcile`, or by the
//! flow itself ([`super::roots_flow`]).
//!
//! Executions stand idle until the test runs their container
//! ([`Roots::run`]), or run at once, as Cloud Run's do, when told so
//! ([`Stand::runs`]; [`Roots::ended`] waits for the next to end).

use std::{path::Path, sync::Arc};

use axum::{body::Body, http::Request};
use http_body_util::BodyExt;
use sandcastle::gcp::World;
use sandcastle_core::{
    basis::Basis,
    config::Settings,
    faults::Faults,
    replies::marker,
    roots::{RootPr, Run, keys, reply_id},
    webhook::signature,
};
use sandcastle_gcp::{
    credentials::Credentials,
    double::run::{End, Ran},
    executor::{TOKEN_VAR, TOKENS_VAR},
};
use serde_json::{Value, json};
use tokio::task::JoinHandle;
use tower::ServiceExt;

use super::{
    AGENT, APPROVER, CONFIG, Runs, Serve, Stand, exchange, rest,
    roots_tofu::RootsTofu,
    walk::{self, comments},
};

pub const ROOTS_JOB: &str = "projects/p/locations/europe-west1/jobs/roots";
/// The access token of the roots job's executions, the roots identity's.
pub const ROOTS_TOKEN: &str = "ya29.roots";
/// The settings' `roots_account`.
pub const ROOTS_ACCOUNT: &str = "l@p.iam.gserviceaccount.com";
/// The repository of the roots, and the bucket of their states.
pub const PLATFORM: &str = "demo/platform";
pub const STATES: &str = "platform-states";

/// The branches a PR comes from, each named after the roots it changes.
pub const NETWORK: &str = "network";
pub const NETWORK_DNS: &str = "network-dns";
pub const NETWORK_APP: &str = "network-app";

/// The code of `root` (its `main.tf`), which `text` tells from another.
pub fn code(root: &str, text: &str) -> String {
    format!(
        "terraform {{\n  backend \"gcs\" {{\n    bucket = \"{STATES}\"\n    prefix = \"{root}\"\n  }}\n}}\n# {text}\n"
    )
}

/// Writes [`PLATFORM`] under `repos` for the fake GitHub: `main` with every
/// root, and the PRs' branches.
pub fn platform(repos: &Path) {
    let write = |branch: &str, root: &str, text: &str| {
        let dir = repos.join(PLATFORM).join(branch).join("roots").join(root);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.tf"), code(root, text)).unwrap();
    };
    for root in ["network", "app", "dns"] {
        write("main", root, "as it was");
    }
    super::roots_locks::branches(repos);
    for branch in [NETWORK, NETWORK_DNS, NETWORK_APP] {
        for root in branch.split('-') {
            write(branch, root, "changed");
        }
        let base = repos.join(PLATFORM).join(branch).join(".base");
        std::fs::write(base, "main\n").unwrap();
    }
}

/// [`CONFIG`] with the roots.
pub fn config() -> String {
    let config = CONFIG.replace("demo/hello]", "demo/hello, demo/platform]");
    format!(
        "{config}roots:
  - {{name: network, repo: {PLATFORM}, path: roots/network}}
  - {{name: app, repo: {PLATFORM}, path: roots/app, depends_on: [network]}}
  - {{name: dns, repo: {PLATFORM}, path: roots/dns}}
"
    )
}

/// What a run of the roots returned: whether its lease was its own to the
/// end, or why it failed.
pub type Returned = Result<bool, String>;

impl Stand {
    /// The settings and the world of a container of the roots job: the
    /// roots identity, and an empty work directory of its own.
    fn root_world(&self) -> (Settings, World) {
        let dir = tempfile::tempdir_in(self.dir.path()).unwrap().keep();
        let (tofu, passwd) = self.roots_tofu.container(&dir);
        let world = World {
            credentials: Arc::new(Credentials::fixed(ROOTS_TOKEN, self.clock.clone())),
            launcher: Arc::new(tofu),
            passwd,
            work: dir,
            ..self.world()
        };
        (self.execution_settings(), world)
    }

    /// Runs the container of the execution `ran` of the roots job with its
    /// own arguments and environment, whatever Cloud Run reports of it.
    pub async fn root_container(&self, ran: &Ran) -> Returned {
        let arg = |name: &str| {
            let at = ran.args.iter().position(|a| a == name).unwrap();
            ran.args[at + 1].clone()
        };
        let (settings, world) = self.root_world();
        let (run, me) = (arg("--run"), (ran.name.clone(), arg("--launch")));
        let text = |e: anyhow::Error| format!("{e:#}");
        let failed = |e: sandcastle_core::store::StoreError| e.to_string();
        if ran.args[0] == "drift-run" {
            let tokens = serde_json::from_str(&ran.env[TOKENS_VAR]).unwrap();
            let drift = sandcastle::gcp::drift_run(&settings, &world, me, tokens);
            let returned = drift.map_err(text)?.run(&run).await.map_err(failed);
            self.after(&world, Run::Drift, (&run, ran)).await;
            return returned;
        }
        let token = ran.env[TOKEN_VAR].clone();
        let root = sandcastle::gcp::root_run(settings, &world, me, &run, token).map_err(text)?;
        let (kind, returned) = match ran.args[0].as_str() {
            "root-run" => (Run::Plan, root.run(&run).await.map(|set| set.is_some())),
            "root-apply" => (Run::Apply, root.apply(&run).await),
            verb => panic!("the roots job runs no {verb}"),
        };
        self.after(&world, kind, (&run, ran)).await;
        returned.map_err(failed)
    }

    /// What the command does once its run is over, as `main` does.
    async fn after(&self, world: &World, kind: Run, (run, ran): (&str, &Ran)) {
        let settings = self.execution_settings();
        let launched = sandcastle::gcp::after_run(&settings, world, kind, run, &ran.name);
        launched.await.unwrap();
    }
}

/// The stand of the roots and its `serve`.
pub struct Roots {
    pub stand: Arc<Stand>,
    pub serve: Serve,
}

impl Roots {
    /// The world, its executions idle, no pass run yet: the first starts
    /// the day's drift plan.
    pub async fn new() -> Self {
        let stand = Stand::new(&config()).await;
        stand.runs(Runs::Idle);
        let serve = stand.serve(Faults::default());
        Self { stand, serve }
    }

    /// [`Roots::new`] with the day's drift plan run and recorded: a pass
    /// starts nothing more of itself.
    pub async fn quiet() -> Self {
        let roots = Self::new().await;
        roots.pass().await;
        let [drift] = roots.executions("drift-run").try_into().unwrap();
        assert_eq!(roots.run(&drift).await, Ok(true));
        roots.pass().await;
        roots
    }

    pub fn tofu(&self) -> &RootsTofu {
        &self.stand.roots_tofu
    }

    /// One pass of `sandcastle reconcile`, a process of its own: its lines.
    pub async fn pass(&self) -> Vec<String> {
        walk::pass(&self.stand).await
    }

    /// [`Roots::pass`] on a task of its own: the launcher a test kills by
    /// aborting it, its record left to expire.
    pub fn passing(&self) -> JoinHandle<Vec<String>> {
        let stand = self.stand.clone();
        tokio::spawn(async move { walk::pass(&stand).await })
    }

    /// The executions of the roots job that run `verb`, in order.
    pub fn executions(&self, verb: &str) -> Vec<Ran> {
        let all = self.stand.google.run.executions().into_iter();
        all.filter(|e| e.job == ROOTS_JOB && e.args[0] == verb)
            .collect()
    }

    /// Runs the container of the idle execution `ran`, which then ends as
    /// it did.
    pub async fn run(&self, ran: &Ran) -> Returned {
        let returned = self.stand.root_container(ran).await;
        let end = if returned.is_ok() {
            End::Succeeded
        } else {
            End::Failed
        };
        self.stand.google.run.end(&ran.name, end);
        returned
    }

    /// Starts the container of `ran` on a task of its own, whose abort kills
    /// it, Cloud Run's report of it left to the test.
    pub fn start(&self, ran: &Ran) -> JoinHandle<Returned> {
        let (stand, ran) = (self.stand.clone(), ran.clone());
        tokio::spawn(async move { stand.root_container(&ran).await })
    }

    /// Runs the container of `ran` until the fault point `point` and kills
    /// it there: Cloud Run reports it failed, its last renewal just now.
    pub async fn killed_at(&self, ran: &Ran, point: &str) {
        let reached = self.stand.faults.arm(point);
        let container = self.start(ran);
        reached.await.unwrap();
        container.abort();
        let _ = container.await;
        self.stand.google.run.end(&ran.name, End::Failed);
    }

    /// The next execution of the roots job that ran to its end by itself.
    pub async fn ended(&self) -> (Ran, Returned) {
        self.stand.rooted.lock().await.recv().await.unwrap()
    }

    /// Opens a PR of `branch` onto `main`, its event delivered to `serve`:
    /// its number.
    pub async fn open(&self, branch: &str) -> u64 {
        let pull = json!({"title": branch, "head": branch, "base": "main"});
        let request = Request::post(format!("/repos/{PLATFORM}/pulls"))
            .header("authorization", format!("Bearer {AGENT}"))
            .header("content-type", "application/json")
            .body(Body::from(pull.to_string()))
            .unwrap();
        let answer = self.stand.fake.clone().oneshot(request).await.unwrap();
        assert_eq!(answer.status(), 201);
        let pull = answer.into_body().collect().await.unwrap().to_bytes();
        let pull: Value = serde_json::from_slice(&pull).unwrap();
        self.deliver("opened", &pull).await;
        pull["number"].as_u64().unwrap()
    }

    /// Delivers `action` of the PR `pull` to `serve`, as the App's webhook.
    pub async fn deliver(&self, action: &str, pull: &Value) {
        let event = json!({
            "action": action,
            "number": pull["number"],
            "pull_request": pull,
            "repository": {"full_name": PLATFORM, "name": "platform"},
            "sender": {"login": "demo-agent", "id": 1, "type": "User"},
            "installation": {"id": 1},
        });
        let body = serde_json::to_vec(&event).unwrap();
        let request = Request::post(sandcastle_server::WEBHOOK_PATH)
            .header("content-type", "application/json")
            .header("x-github-event", "pull_request")
            .header("x-hub-signature-256", signature(b"hook", &body))
            .body(Body::from(body))
            .unwrap();
        let answer = self.serve.router.clone().oneshot(request).await.unwrap();
        assert!(
            answer.status().is_success(),
            "{action}: {}",
            answer.status()
        );
    }

    /// `method path` of `serve` over REST as `user` (a GitHub token): its
    /// JSON, answered 200.
    pub async fn rest(&self, method: &str, path: &str, user: &str) -> Value {
        let token = exchange(&self.serve.router, user).await;
        let answer = rest(&self.serve.router, method, path, &token, Value::Null).await;
        assert_eq!(answer.0, 200, "{method} {path}: {}", answer.1);
        answer.1
    }

    /// Approves PR `n`'s current approval id: the id.
    pub async fn approve(&self, n: u64) -> String {
        let id = self.record(n).approval.expect("its approval id");
        self.rest("POST", &format!("/v1/approvals/{id}"), APPROVER)
            .await;
        id
    }

    /// Admits the apply of the plan set `set`.
    pub async fn apply(&self, set: &str) -> Value {
        self.rest("POST", &format!("/v1/plan-sets/{set}/apply"), APPROVER)
            .await
    }

    /// The status of PR `n`'s roots, as REST answers it.
    pub async fn status(&self, n: u64) -> Value {
        self.rest("GET", &format!("/v1/roots/{PLATFORM}/{n}"), AGENT)
            .await
    }

    /// The state of each root of PR `n` by that status, as `root: state`.
    pub async fn states(&self, n: u64) -> Vec<String> {
        let status = self.status(n).await;
        let roots = status["roots"].as_array().unwrap().iter();
        let word = |v: &Value| v.as_str().unwrap().to_owned();
        roots
            .map(|r| format!("{}: {}", word(&r["root"]), word(&r["state"])))
            .collect()
    }

    /// PR `n`'s one roots reply.
    pub async fn reply(&self, n: u64) -> String {
        let basis = Basis {
            repo: PLATFORM.into(),
            number: n,
        };
        let end = marker(&reply_id(&basis));
        let all = comments(&self.stand, PLATFORM, n).await;
        let bodies = all.iter().map(|c| c["body"].as_str().unwrap());
        let replies: Vec<&str> = bodies.filter(|b| b.ends_with(&end)).collect();
        let [one] = replies.as_slice() else {
            panic!("{all:#?}")
        };
        (*one).to_owned()
    }

    /// What the Store holds under `key`, as JSON.
    pub fn stored(&self, key: &str) -> Value {
        let (_, bytes) = self.stand.google.object("store", key).expect(key);
        serde_json::from_slice(&bytes).unwrap()
    }

    /// The mark of the launch of `ran`.
    pub fn mark(&self, ran: &Ran) -> Value {
        let at = ran.args.iter().position(|a| a == "--launch").unwrap();
        self.stored(&format!("{}{}", keys::LAUNCHES, ran.args[at + 1]))
    }

    /// PR `n`'s record.
    pub fn record(&self, n: u64) -> RootPr {
        let names = self.stand.google.names("store").into_iter();
        let mut records = names
            .filter(|k| k.starts_with(keys::ROOT_PRS))
            .map(|k| self.stored(&k));
        let record = records.find(|r| r["basis"] == format!("{PLATFORM}#{n}"));
        serde_json::from_value(record.expect("the PR's record")).unwrap()
    }

    /// Every object of the Store and of the roots' state bucket with its
    /// generation: what a late container could write.
    pub fn touched(&self) -> Vec<(&'static str, String, u64)> {
        let mut objects = Vec::new();
        for bucket in ["store", STATES] {
            for name in self.stand.google.names(bucket) {
                let (generation, _) = self.stand.google.object(bucket, &name).unwrap();
                objects.push((bucket, name, generation));
            }
        }
        objects
    }
}
