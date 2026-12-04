//! The acceptance harness: the real MCP handler and core on an in-memory
//! Store, a clock the test moves, and recording doubles for GitHub, the
//! Executor, the Builder, the IaC runner and the probes' targets. Each double
//! does what its real counterpart is documented to do, and nothing more.
#![allow(dead_code)] // each test file uses part of it

use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use axum::{Router, body::Body, http::Request};
use http_body_util::BodyExt;
use sandcastle_core::{
    clock::{Clock, ManualClock},
    config::Config,
    ops::{Converge, Ops},
    providers::{
        ApplyRequest, BuildRequest, Builder, Executor, GitHub, IacRunner, Probe, ProbeResponse,
        Prober, StackOutput,
    },
    staging::ResultBlock,
    store::MemStore,
};
use serde_json::{Value, json};
use tower::ServiceExt;

pub const TOKEN: &str = "good-token";

pub const CONFIG: &str = r#"
version: 1
cloud: {adapter: local, local: {instance: test, data: /nonexistent}}
allow: [demo-agent]
tokens: {demo-agent: good-token, someone-else: other-token}
github: {url: "http://127.0.0.1:1"}
env: {TF_VAR_instance: test, TF_VAR_host: localhost}
stack: {repo: demo/infra, path: stack}
services:
  hello: {repo: demo/hello, build: {dockerfile: Dockerfile}}
"#;

pub fn sha(seed: &str) -> String {
    let hex: String = seed.bytes().map(|b| format!("{b:02x}")).collect();
    format!("{hex:0<40}")[..40].into()
}

/// GitHub: repositories with branches (default `main`) pointing at commits;
/// a ref is a branch or a full SHA of a commit that exists.
#[derive(Default)]
pub struct FakeGitHub {
    branches: Mutex<BTreeMap<String, BTreeMap<String, String>>>,
    commits: Mutex<Vec<String>>,
    pub fetches: Mutex<Vec<(String, String)>>,
}

impl FakeGitHub {
    pub fn set_branch(&self, repo: &str, branch: &str, sha: &str) {
        let mut branches = self.branches.lock().unwrap();
        let repo = branches.entry(repo.into()).or_default();
        repo.insert(branch.into(), sha.into());
        self.commits.lock().unwrap().push(sha.into());
    }

    pub fn branch(&self, repo: &str, branch: &str) -> String {
        self.branches.lock().unwrap()[repo][branch].clone()
    }
}

#[async_trait]
impl GitHub for FakeGitHub {
    async fn default_branch(&self, repo: &str) -> anyhow::Result<String> {
        anyhow::ensure!(
            self.branches.lock().unwrap().contains_key(repo),
            "404 {repo}"
        );
        Ok("main".into())
    }

    async fn resolve(&self, repo: &str, reference: &str) -> anyhow::Result<Option<String>> {
        let branches = self.branches.lock().unwrap();
        let Some(branches) = branches.get(repo) else {
            return Ok(None);
        };
        if let Some(sha) = branches.get(reference) {
            return Ok(Some(sha.clone()));
        }
        let known = self.commits.lock().unwrap().iter().any(|c| c == reference);
        Ok(known.then(|| reference.to_owned()))
    }

    /// The tree at a SHA: a file `COMMIT` naming it, and the stack's root
    /// module under `stack/` in the stack repository.
    async fn fetch(&self, repo: &str, sha: &str, dest: &Path) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.commits.lock().unwrap().iter().any(|c| c == sha),
            "404 {sha}"
        );
        self.fetches.lock().unwrap().push((repo.into(), sha.into()));
        std::fs::write(dest.join("COMMIT"), format!("{repo}@{sha}"))?;
        std::fs::create_dir_all(dest.join("stack"))?;
        std::fs::write(dest.join("stack/main.tf"), format!("# {repo}@{sha}"))?;
        Ok(())
    }
}

#[derive(Default)]
pub struct FakeExecutor {
    pub starts: Mutex<Vec<(String, u64)>>,
    pub fail: Mutex<Option<String>>,
}

#[async_trait]
impl Executor for FakeExecutor {
    async fn start(&self, name: &str, seq: u64) -> anyhow::Result<()> {
        if let Some(message) = self.fail.lock().unwrap().clone() {
            anyhow::bail!(message);
        }
        self.starts.lock().unwrap().push((name.into(), seq));
        Ok(())
    }
}

/// What a build saw: the request and the commit its context held.
#[derive(Debug, Clone)]
pub struct Built {
    pub request: BuildRequest,
    pub commit: String,
}

pub struct FakeBuilder {
    clock: Arc<ManualClock>,
    pub builds: Mutex<Vec<Built>>,
    pub fail: Mutex<Option<String>>,
}

#[async_trait]
impl Builder for FakeBuilder {
    async fn build(&self, request: &BuildRequest) -> anyhow::Result<String> {
        let commit = std::fs::read_to_string(request.context.join("COMMIT"))?;
        self.builds.lock().unwrap().push(Built {
            request: request.clone(),
            commit: commit.clone(),
        });
        self.clock.advance(Duration::from_secs(5));
        if let Some(message) = self.fail.lock().unwrap().clone() {
            anyhow::bail!(message);
        }
        Ok(format!("image-of-{}", commit.rsplit('@').next().unwrap()))
    }
}

/// What an apply saw: the request and the root module it was given.
#[derive(Debug, Clone)]
pub struct Applied {
    pub request: ApplyRequest,
    pub module: String,
}

pub struct FakeIac {
    clock: Arc<ManualClock>,
    pub applies: Mutex<Vec<Applied>>,
    pub output: Mutex<StackOutput>,
    pub fail: Mutex<Option<String>>,
}

#[async_trait]
impl IacRunner for FakeIac {
    async fn apply(&self, request: &ApplyRequest) -> anyhow::Result<StackOutput> {
        let module = std::fs::read_to_string(request.dir.join("main.tf"))?;
        self.applies.lock().unwrap().push(Applied {
            request: request.clone(),
            module,
        });
        self.clock.advance(Duration::from_secs(7));
        if let Some(message) = self.fail.lock().unwrap().clone() {
            anyhow::bail!(message);
        }
        Ok(self.output.lock().unwrap().clone())
    }
}

/// The probes' targets: each URL answers what the test set, else refuses
/// the connection. An answer takes `takes` on the clock; with `hang` no
/// answer ever comes.
pub struct FakeTargets {
    pub clock: Arc<ManualClock>,
    pub answers: Mutex<BTreeMap<String, (u16, String)>>,
    pub calls: Mutex<Vec<String>>,
    pub takes: Mutex<Duration>,
    pub hang: Mutex<bool>,
}

impl FakeTargets {
    pub fn answer(&self, url: &str, status: u16, body: &str) {
        let answer = (status, body.to_owned());
        self.answers.lock().unwrap().insert(url.into(), answer);
    }
}

#[async_trait]
impl Prober for FakeTargets {
    async fn get(&self, url: &str) -> anyhow::Result<ProbeResponse> {
        self.calls.lock().unwrap().push(url.into());
        if *self.hang.lock().unwrap() {
            std::future::pending::<()>().await;
        }
        self.clock.advance(*self.takes.lock().unwrap());
        match self.answers.lock().unwrap().get(url) {
            Some((status, body)) => Ok(ProbeResponse {
                status: *status,
                body: body.clone(),
            }),
            None => anyhow::bail!("connection refused: {url}"),
        }
    }
}

pub const PUBLISHED: &str = "http://localhost:49153";
pub const PROBED: &str = "http://127.0.0.1:49153/health";

pub struct Harness {
    pub clock: Arc<ManualClock>,
    pub store: Arc<MemStore>,
    pub github: Arc<FakeGitHub>,
    pub executor: Arc<FakeExecutor>,
    pub builder: Arc<FakeBuilder>,
    pub iac: Arc<FakeIac>,
    pub targets: Arc<FakeTargets>,
    pub config: Arc<Config>,
    pub router: Router,
    pub work: tempfile::TempDir,
}

impl Harness {
    /// `demo/hello` with `main` and `feature`, `demo/infra` with `main`; the
    /// stack declares the URL `PUBLISHED` and a probe of `PROBED` for 200
    /// with `main`'s SHA in the body, within 30s.
    pub fn new() -> Self {
        let clock = Arc::new(ManualClock::new(Duration::from_secs(1_800_000_000)));
        let github = Arc::new(FakeGitHub::default());
        github.set_branch("demo/hello", "main", &sha("hello-main"));
        github.set_branch("demo/hello", "feature", &sha("hello-feature"));
        github.set_branch("demo/infra", "main", &sha("infra-main"));
        let config = Arc::new(Config::from_yaml(CONFIG).unwrap());
        let store = Arc::new(MemStore::default());
        let executor = Arc::new(FakeExecutor::default());
        let ops = Ops {
            config: config.clone(),
            store: store.clone(),
            github: github.clone(),
            executor: executor.clone(),
            clock: clock.clone(),
        };
        let output = StackOutput {
            urls: BTreeMap::from([("hello".into(), PUBLISHED.into())]),
            probes: vec![Probe {
                url: PROBED.into(),
                status: vec![200],
                contains: Some(sha("hello-main")),
                timeout: Duration::from_secs(30),
            }],
        };
        Self {
            router: sandcastle_server::router(Arc::new(ops)),
            builder: Arc::new(FakeBuilder {
                clock: clock.clone(),
                builds: Default::default(),
                fail: Default::default(),
            }),
            iac: Arc::new(FakeIac {
                clock: clock.clone(),
                applies: Default::default(),
                output: Mutex::new(output),
                fail: Default::default(),
            }),
            targets: Arc::new(FakeTargets {
                clock: clock.clone(),
                answers: Default::default(),
                calls: Default::default(),
                takes: Default::default(),
                hang: Default::default(),
            }),
            clock,
            store,
            github,
            executor,
            config,
            work: tempfile::tempdir().unwrap(),
        }
    }

    /// The execution the Executor double was asked to start, run in the
    /// test's process.
    pub fn converge(&self) -> Converge {
        Converge {
            config: self.config.clone(),
            store: self.store.clone(),
            github: self.github.clone(),
            builder: self.builder.clone(),
            iac: self.iac.clone(),
            prober: self.targets.clone(),
            clock: self.clock.clone(),
            work: self.work.path().into(),
        }
    }

    pub async fn send(&self, request: Request<Body>) -> (u16, String) {
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    /// A tool call over MCP: `Ok(structured result)` or `Err(error text)`.
    pub async fn call(&self, tool: &str, arguments: Value) -> Result<Value, String> {
        let params = json!({"name": tool, "arguments": arguments});
        let (status, body) = self.send(mcp(Some(TOKEN), "tools/call", params)).await;
        assert_eq!(status, 200, "{body}");
        let result = &rpc_result(&body)["result"];
        let text = result["content"][0]["text"].as_str().unwrap_or_default();
        if result["isError"] == true {
            Err(text.to_owned())
        } else {
            Ok(result["structuredContent"].clone())
        }
    }

    pub async fn create(&self, name: &str, overrides: Value) -> Result<Value, String> {
        self.call(
            "create_staging",
            json!({"name": name, "overrides": overrides}),
        )
        .await
    }

    pub async fn get(&self, name: &str) -> Result<Value, String> {
        self.call("get_staging", json!({"name": name})).await
    }

    pub async fn wait(&self, name: &str, seq: u64, timeout: u64) -> Result<Value, String> {
        self.call(
            "wait_staging",
            json!({"name": name, "seq": seq, "timeout_seconds": timeout}),
        )
        .await
    }

    pub fn advance(&self, secs: u64) {
        self.clock.advance(Duration::from_secs(secs));
    }

    pub fn now(&self) -> Duration {
        self.clock.now()
    }
}

/// The JSON-RPC message of an MCP answer, sent as JSON or as one SSE event.
pub fn rpc_result(body: &str) -> Value {
    let json = body
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .map(str::trim)
        .rfind(|data| data.starts_with('{'))
        .unwrap_or(body);
    serde_json::from_str(json).unwrap_or_else(|e| panic!("{e}: {body}"))
}

/// A request of an MCP 2026-07-28 client: stateless, with the protocol
/// version, client info and method in `_meta` and the headers.
pub fn mcp(token: Option<&str>, method: &str, params: Value) -> Request<Body> {
    let mut params = params;
    params["_meta"] = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientInfo": {"name": "test", "version": "0"},
        "io.modelcontextprotocol/clientCapabilities": {},
    });
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    let mut request = Request::post("/mcp")
        .header("host", "localhost")
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("mcp-protocol-version", "2026-07-28")
        .header("mcp-method", method);
    if let Some(name) = params["name"].as_str() {
        request = request.header("mcp-name", name);
    }
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    request.body(Body::from(body.to_string())).unwrap()
}

pub fn block(value: Value) -> ResultBlock {
    serde_json::from_value(value).unwrap()
}
