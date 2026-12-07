//! The acceptance harness: the real MCP handler and core on an in-memory
//! Store, a clock the test moves, the fault-injection points, and recording
//! doubles for GitHub, the Executor (with liveness), the Builder, the `IaC`
//! runner with its state backend, the migration jobs, the remnant check and
//! the probes' targets, and the image store the sweeper untags. The `IaC` runner, the jobs, the remnant check,
//! the images and the targets share a Docker daemon double, which two harnesses (two instances) may share too. Each
//! double does what its real counterpart is documented to do, and nothing more.
//! `app` serves a harness on the fake GitHub instead, as the GitHub App.

pub mod app;
pub mod browser;

pub mod builder;
pub mod closures;
pub mod comments;
pub mod consts;
pub mod daemon;
pub mod demo;
pub mod docker;
pub mod documents;
pub mod executor;
pub mod gates;
pub mod github;
pub mod github_pulls;
pub mod iac;
pub mod iac_runs;
pub mod registry;
pub mod registry_calls;
pub mod releases;
pub mod router;

pub use app::*;
pub use builder::*;
pub use closures::*;
pub use comments::*;
pub use consts::*;
pub use daemon::*;
pub use demo::*;
pub use docker::*;
pub use documents::*;
pub use executor::*;
pub use gates::*;
pub use github::*;
pub use iac::*;
pub use registry::*;
pub use releases::*;
pub use router::*;

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{Router, body::Body, http::Request};
use sandcastle_core::{
    binaries::Binaries,
    clock::{Clock, ManualClock},
    config::{Config, Settings},
    faults::Faults,
    ops::{Converge, Ops, Providers},
    providers::GitHub,
    staging::ResultBlock,
};
use serde_json::{Value, json};

pub struct Harness {
    pub instance: String,
    pub clock: Arc<ManualClock>,
    pub store: Arc<GatedStore>,
    #[allow(
        dead_code,
        reason = "only the server's tests read it; the CLI's, which include this file, do not"
    )]
    pub gates: Arc<Gates>,
    pub github: Arc<FakeGitHub>,
    pub executor: Arc<FakeExecutor>,
    pub builder: Arc<FakeBuilder>,
    pub registry: Arc<FakeRegistry>,
    pub iac: Arc<FakeIac>,
    pub releases: Arc<FakeReleases>,
    pub jobs: Arc<FakeJobs>,
    pub docker: Arc<FakeDocker>,
    pub images: Arc<FakeImages>,
    pub targets: Arc<FakeTargets>,
    pub documents: Arc<FakeDocuments>,
    /// GitHub's comments and permissions as `serve`'s bot reads and writes
    /// them; demo-agent and second-agent may write to `demo/hello`.
    pub comments: Arc<FakeComments>,
    /// The instance settings `serve` starts from.
    pub settings: Arc<Settings>,
    /// The config the harness started on: the file of the control
    /// repository the GitHub double serves at the head of its default
    /// branch, approved (`config/current`).
    pub config: Arc<Config>,
    pub faults: Faults,
    /// Every line a reclamation wrote, as it wrote it, of every Ops here.
    pub said: Arc<Mutex<Vec<String>>>,
    pub ops: Arc<Ops>,
    pub router: Router,
    /// The data directory: `work/`, `state/`, `iac/` (kept binaries) and
    /// `bin/tofu` (the shipped `tofu`, 1.13.11).
    pub data: tempfile::TempDir,
}

impl Harness {
    /// Instance `test` on a Docker double of its own.
    pub fn new() -> Self {
        Self::with("test", Arc::default())
    }

    /// `demo/hello` with `main` and `feature`, `demo/web` with `main`,
    /// `feature` and `broken`, `demo/infra` with `main`; the demo stack on
    /// the `IaC` double runs each service in a container of `docker`.
    pub fn with(instance: &str, docker: Arc<FakeDocker>) -> Self {
        Self::with_config(instance, docker, CONFIG)
    }

    /// The same with the config `config` (`{instance}` replaced).
    pub fn with_config(instance: &str, docker: Arc<FakeDocker>, config: &str) -> Self {
        Self::with_sources(instance, docker, SETTINGS, config)
    }

    /// The same with the instance settings `settings` and the config
    /// `config` (`{instance}` replaced in both): the config is the file of
    /// the settings' control repository at its default branch, which the
    /// GitHub double serves, read as `serve` reads it at its start.
    pub fn with_sources(
        instance: &str,
        docker: Arc<FakeDocker>,
        settings: &str,
        config: &str,
    ) -> Self {
        let clock = Arc::new(ManualClock::new(Duration::from_hours(500_000)));
        let gates = Arc::new(Gates::default());
        let github = demo_github(&gates);
        let settings = Settings::from_yaml(&settings.replace(INSTANCE_MARK, instance)).unwrap();
        let settings = Arc::new(settings);
        let store = Arc::new(GatedStore::default());
        let config = config.replace(INSTANCE_MARK, instance);
        let config = serve_config(&github, &*store, &settings, &config);
        // The demo stack is trusted, as if approved once; the trust tests use
        // other stack content.
        trust_stack(&*store, &github, &settings, &config, &sha("infra-main"));
        let executor = Arc::new(FakeExecutor::default());
        let faults = Faults::new();
        let images = Arc::new(FakeImages {
            docker: docker.clone(),
            instance: instance.into(),
            gates: gates.clone(),
            untagged: Mutex::default(),
        });
        let registry = Arc::new(FakeRegistry::new(instance, clock.clone()));
        *registry.faults.lock().unwrap() = faults.clone();
        let said = Arc::new(Mutex::new(Vec::new()));
        let data = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(data.path().join("bin")).unwrap();
        std::fs::write(data.path().join("bin/tofu"), exe("1.13.11", "shipped")).unwrap();
        let builder = demo_builder(instance, &clock, &gates, &docker, data.path());
        let iac = demo_iac(&clock, &gates, &docker, data.path());
        let ops = Ops::new(
            Providers {
                settings: settings.clone(),
                store: store.clone(),
                github: github.clone(),
                executor: executor.clone(),
                images: images.clone(),
                builder: builder.clone(),
                registry: registry.clone(),
                state: iac.clone(),
                clock: clock.clone(),
            },
            executor.process(),
        );
        let documents = Arc::new(FakeDocuments::default());
        let comments = Arc::new(FakeComments::default());
        comments.permit("demo/hello", "demo-agent", "write");
        comments.permit("demo/hello", "second-agent", "admin");
        let ops = ops
            .with_faults(faults.clone())
            .with_documents(documents.clone())
            .with_comments(comments.clone())
            .with_approvers(vec![APPROVER.into()]);
        let ops = Arc::new(ops.saying(saying(&said)));
        let targets = Arc::new(FakeTargets {
            clock: clock.clone(),
            docker: docker.clone(),
            answers: Mutex::default(),
            calls: Mutex::default(),
            takes: Mutex::default(),
            hang: Mutex::default(),
        });
        Self {
            instance: instance.into(),
            router: sandcastle_server::router(ops.clone(), KEY, None, Some(WEBHOOK_SECRET)),
            ops,
            builder,
            registry,
            jobs: Arc::new(FakeJobs {
                clock: clock.clone(),
                gates: gates.clone(),
                docker: docker.clone(),
                targets: targets.clone(),
                instance: instance.into(),
                runs: Mutex::default(),
                outputs: Mutex::default(),
            }),
            iac,
            releases: Arc::default(),
            targets,
            documents,
            comments,
            docker,
            images,
            clock,
            store,
            gates,
            github,
            executor,
            settings,
            config,
            faults,
            said,
            data,
        }
    }

    /// Trusts the stack content of the commit `sha` of `demo/infra`, as an
    /// approval of it would.
    pub fn trust_stack(&self, sha: &str) {
        trust_stack(
            &*self.store,
            &self.github,
            &self.settings,
            &self.config,
            sha,
        );
    }

    /// Trusts the module of the service `svc` at its commit `sha`, as an
    /// approval of it would.
    pub fn trust_service(&self, svc: &str, sha: &str) {
        let (settings, config) = (&self.settings, &self.config);
        trust_service(&*self.store, &self.github, settings, config, svc, sha);
    }

    /// The shipped `tofu` the instance finds.
    pub fn shipped(&self) -> PathBuf {
        self.data.path().join("bin/tofu")
    }

    pub fn work(&self) -> PathBuf {
        self.data.path().join("work")
    }

    /// The execution `id` the Executor double started, run in the test's
    /// process.
    pub fn converge_as(&self, id: &str) -> Converge {
        Converge {
            settings: self.settings.clone(),
            store: self.store.clone(),
            github: self.github.clone(),
            builder: self.builder.clone(),
            registry: self.registry.clone(),
            iac: Arc::new(IacAs {
                iac: self.iac.clone(),
            }),
            binaries: Arc::new(Binaries {
                dir: self.data.path().join("iac"),
                source: self.settings.iac_releases.clone(),
                terraform_source: self.settings.terraform_releases.clone(),
                platform: "linux_amd64".into(),
                shipped: Some(self.shipped()),
                fetch: self.releases.clone(),
                clock: self.clock.clone(),
            }),
            jobs: self.jobs.clone(),
            remnants: Arc::new(FakeRemnants {
                docker: self.docker.clone(),
                instance: self.instance.clone(),
            }),
            prober: self.targets.clone(),
            clock: self.clock.clone(),
            work: self.work(),
            execution: id.into(),
            executor: self.executor.clone(),
            state: self.iac.clone(),
            faults: self.faults.clone(),
        }
    }

    /// Runs the execution of the latest start of `name` to its end; then its
    /// process is gone.
    pub async fn run(&self, name: &str, seq: u64) -> ResultBlock {
        let id = self.executor.last(name);
        let result = self.converge_as(&id).run(name, seq).await;
        self.executor.kill(&id);
        result.unwrap()
    }

    /// Runs `launch` (a command's admission or a reconciler pass) until it
    /// has launched an execution and before it records it, and stops it
    /// there for good (`after-launch`).
    pub async fn stop_after_launch<F: std::future::Future>(&self, launch: F) {
        let reached = self.faults.arm("after-launch");
        tokio::select! {
            biased;
            _ = reached => {}
            _ = launch => panic!("the launch was recorded before after-launch"),
        }
    }

    /// After [`Harness::stop_after_launch`]: its launcher (this `serve`) and
    /// the execution it launched of `name` die before either records it, as
    /// when `serve` is killed between the spawn and the rename of the launch
    /// record: the launch's mark stays, its record and its child are gone.
    pub fn lose_launch(&mut self, name: &str) {
        let journal = &self.store.dump()[&format!("journal/{name}")];
        let journal: Value = serde_json::from_slice(&journal.value).unwrap();
        assert_eq!(journal["lease"]["holder"], Value::Null, "{journal}");
        self.restart();
        self.executor
            .lose(journal["lease"]["key"].as_str().unwrap());
        self.executor.kill(&self.executor.last(name));
    }

    /// Runs `run` to its end, moving the clock a second on whenever a task
    /// sleeps on it (a waiting execution polls the Store on the clock).
    pub async fn driven<F: std::future::Future>(&self, run: F) -> F::Output {
        let mut run = std::pin::pin!(run);
        loop {
            tokio::select! {
                biased;
                out = &mut run => return out,
                () = self.clock.until_sleeping(1) => self.advance(1),
            }
        }
    }

    /// A new `serve` over the same Store, GitHub, Executor and clock: the
    /// harness's Ops and router are replaced, the old process is dead (its
    /// Ops live on only where a test kept them).
    pub fn restart(&mut self) {
        self.executor.kill(&self.ops.me);
        self.ops = Arc::new(self.new_ops());
        self.router = sandcastle_server::router(self.ops.clone(), KEY, None, Some(WEBHOOK_SECRET));
    }

    /// The router of a `serve` with the instance settings `settings`
    /// (`{instance}` replaced) and the key `key`, on the config current in
    /// the Store.
    pub fn settings_with(&self, settings: &str, key: &[u8]) -> Router {
        let settings = settings.replace("{instance}", &self.instance);
        let settings = Settings::from_yaml(&settings).unwrap();
        self.router_from(&settings, key)
    }

    pub fn router_from(&self, settings: &Settings, key: &[u8]) -> Router {
        self.router_on(settings, key, self.github.clone())
    }

    /// The same, its GitHub `github` (the fake GitHub's client).
    pub fn router_on(&self, settings: &Settings, key: &[u8], github: Arc<dyn GitHub>) -> Router {
        let ops = Ops::new(
            Providers {
                settings: Arc::new(settings.clone()),
                store: self.store.clone(),
                github,
                executor: self.executor.clone(),
                images: self.images.clone(),
                builder: self.builder.clone(),
                registry: self.registry.clone(),
                state: self.iac.clone(),
                clock: self.clock.clone(),
            },
            self.executor.process(),
        );
        let ops = ops
            .with_documents(self.documents.clone())
            .with_comments(self.comments.clone())
            .with_approvers(vec![APPROVER.into()])
            .saying(saying(&self.said));
        sandcastle_server::router(Arc::new(ops), key, None, Some(WEBHOOK_SECRET))
    }

    /// Another `serve` (or `sandcastle reconcile`) on the same Store, GitHub,
    /// Executor and clock, with the same fault-injection points.
    pub fn new_ops(&self) -> Ops {
        let ops = Ops::new(
            Providers {
                settings: self.settings.clone(),
                store: self.store.clone(),
                github: self.github.clone(),
                executor: self.executor.clone(),
                images: self.images.clone(),
                builder: self.builder.clone(),
                registry: self.registry.clone(),
                state: self.iac.clone(),
                clock: self.clock.clone(),
            },
            self.executor.process(),
        );
        ops.with_faults(self.faults.clone())
            .with_documents(self.documents.clone())
            .with_comments(self.comments.clone())
            .with_approvers(vec![APPROVER.into()])
            .saying(saying(&self.said))
    }

    /// The lines reclamations wrote so far.
    pub fn said(&self) -> Vec<String> {
        self.said.lock().unwrap().clone()
    }

    pub async fn send(&self, request: Request<Body>) -> (u16, String) {
        send(self.router.clone(), request).await
    }

    /// A tool call over MCP: `Ok(structured result)` or `Err(error text)`.
    pub async fn call(&self, tool: &str, arguments: Value) -> Result<Value, String> {
        call(self.router.clone(), tool, arguments).await
    }

    pub async fn create(&self, name: &str, overrides: Value) -> Result<Value, String> {
        self.call(
            "create_staging",
            json!({"name": name, "overrides": overrides}),
        )
        .await
    }

    /// The record `receipts/<id>`.
    pub fn receipt(&self, id: &str) -> Value {
        let record = &self.store.dump()[&format!("receipts/{id}")];
        serde_json::from_slice(&record.value).unwrap()
    }

    pub async fn get(&self, name: &str) -> Result<Value, String> {
        self.call("get_staging", json!({"name": name})).await
    }

    /// `POST /v1/approvals/{id}` with a token of `login`: the status and
    /// the JSON answer.
    pub async fn approve_as(&self, login: &str, id: &str) -> (u16, Value) {
        let token = token_for(KEY, login, BASE, 4_000_000_000);
        let request = Request::post(format!("/v1/approvals/{id}"))
            .header("authorization", format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap();
        let (status, body) = self.send(request).await;
        (status, serde_json::from_str(&body).unwrap())
    }

    /// Points `demo/infra`'s `main` at the commit `sha(seed)`, whose stack
    /// content (naming the commit) no approval has trusted; its SHA.
    pub fn change_stack(&self, seed: &str) -> String {
        let commit = sha(seed);
        self.github.set_branch("demo/infra", "main", &commit);
        commit
    }

    pub fn advance(&self, secs: u64) {
        self.clock.advance(Duration::from_secs(secs));
    }

    pub fn now(&self) -> Duration {
        self.clock.now()
    }
}
