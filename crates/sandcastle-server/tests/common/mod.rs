//! The acceptance harness: the real MCP handler and core on an in-memory
//! Store, a clock the test moves, and recording doubles for GitHub, the
//! Executor, the Builder, the IaC runner, the remnant check and the probes'
//! targets. The IaC runner, the remnant check and the targets share a Docker
//! daemon double, which two harnesses (two instances) may share too. Each
//! double does what its real counterpart is documented to do, and nothing more.
#![allow(dead_code)] // each test file uses part of it

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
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
        Prober, Remnants, StackOutput,
    },
    staging::{ResultBlock, Status},
    store::MemStore,
};
use serde_json::{Value, json};
use tokio::sync::{Notify, oneshot};
use tower::ServiceExt;

pub const TOKEN: &str = "good-token";

/// The config of instance `{instance}`: two services, a TTL of 2m and an
/// expiry check every 30s.
pub const CONFIG: &str = r#"
version: 1
cloud: {adapter: local, local: {instance: {instance}, data: /nonexistent}}
allow: [demo-agent]
tokens: {demo-agent: good-token, someone-else: other-token}
github: {url: "http://127.0.0.1:1"}
env: {TF_VAR_instance: {instance}, TF_VAR_host: localhost}
stack: {repo: demo/infra, path: stack}
services:
  hello: {repo: demo/hello, build: {dockerfile: Dockerfile}}
  web: {repo: demo/web, build: {dockerfile: Dockerfile}}
limits: {ttl: 2m, expiry_interval: 30s}
"#;

pub const TTL: u64 = 120;
pub const INTERVAL: u64 = 30;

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

/// A start to hold (name, seq) and the channel that releases it.
pub type Hold = ((String, u64), oneshot::Receiver<()>);

/// Records each start. A start can be held: the start of `hold`'s name and
/// seq signals `held` and returns only once the test sends on its channel.
#[derive(Default)]
pub struct FakeExecutor {
    pub starts: Mutex<Vec<(String, u64)>>,
    pub fail: Mutex<Option<String>>,
    pub hold: Mutex<Option<Hold>>,
    pub held: Notify,
}

impl FakeExecutor {
    pub fn starts(&self) -> Vec<(String, u64)> {
        self.starts.lock().unwrap().clone()
    }

    /// Holds the next start of `name` at `seq`; sending on the returned
    /// channel lets it return.
    pub fn hold(&self, name: &str, seq: u64) -> oneshot::Sender<()> {
        let (release, wait) = oneshot::channel();
        *self.hold.lock().unwrap() = Some(((name.into(), seq), wait));
        release
    }
}

#[async_trait]
impl Executor for FakeExecutor {
    async fn start(&self, name: &str, seq: u64) -> anyhow::Result<()> {
        if let Some(message) = self.fail.lock().unwrap().clone() {
            anyhow::bail!(message);
        }
        self.starts.lock().unwrap().push((name.into(), seq));
        let held = {
            let mut hold = self.hold.lock().unwrap();
            match hold.take() {
                Some((key, wait)) if key == (name.to_owned(), seq) => Some(wait),
                other => {
                    *hold = other;
                    None
                }
            }
        };
        if let Some(wait) = held {
            self.held.notify_one();
            let _ = wait.await;
        }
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

/// A container of the Docker daemon double.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Container {
    pub name: String,
    /// Its labels `sandcastle` and `sandcastle-instance`.
    pub staging: String,
    pub instance: String,
    pub service: String,
    /// What its page shows as `sha:` (the stack's `SANDCASTLE_SHA`).
    pub sha: String,
    pub port: u16,
}

/// One Docker daemon: containers with labels, each publishing a port from
/// 49153 up that answers its page on `http://localhost:<port>/`.
#[derive(Default)]
pub struct FakeDocker {
    pub containers: Mutex<Vec<Container>>,
    ports: Mutex<u16>,
    /// Service → a SHA its containers show instead of their own.
    pub shows: Mutex<BTreeMap<String, String>>,
}

impl FakeDocker {
    /// Runs a container (replacing one of the same name); returns its URL.
    pub fn run(
        &self,
        name: &str,
        staging: &str,
        instance: &str,
        service: &str,
        sha: &str,
    ) -> String {
        let mut ports = self.ports.lock().unwrap();
        let port = 49153 + *ports;
        *ports += 1;
        let mut containers = self.containers.lock().unwrap();
        containers.retain(|c| c.name != name);
        containers.push(Container {
            name: name.into(),
            staging: staging.into(),
            instance: instance.into(),
            service: service.into(),
            sha: sha.into(),
            port,
        });
        format!("http://localhost:{port}")
    }

    pub fn remove(&self, name: &str) {
        self.containers.lock().unwrap().retain(|c| c.name != name);
    }

    /// `docker ps -a` filtered on both labels: the containers' names.
    pub fn labelled(&self, staging: &str, instance: &str) -> Vec<String> {
        let containers = self.containers.lock().unwrap();
        containers
            .iter()
            .filter(|c| c.staging == staging && c.instance == instance)
            .map(|c| c.name.clone())
            .collect()
    }

    pub fn all(&self) -> Vec<Container> {
        self.containers.lock().unwrap().clone()
    }

    /// The page a published port answers, as the demo services write it.
    fn page(&self, url: &str) -> Option<String> {
        let port: u16 = url
            .strip_prefix("http://localhost:")?
            .trim_end_matches('/')
            .parse()
            .ok()?;
        let containers = self.containers.lock().unwrap();
        let c = containers.iter().find(|c| c.port == port)?;
        let shows = self.shows.lock().unwrap();
        let sha = shows.get(&c.service).unwrap_or(&c.sha);
        Some(format!("{} from main\nsha: {sha}\n", c.service))
    }
}

/// What an apply or a destroy saw: the request and the root module it was given.
#[derive(Debug, Clone)]
pub struct Applied {
    pub request: ApplyRequest,
    pub module: String,
}

/// The IaC runner on the local backend, running the demo stack against the
/// Docker double: apply runs one container per service, named and labelled
/// from the staging name and the instance (`TF_VAR_instance` of its env), and
/// records each in `<state>/<name>.tfstate` (one address per line); destroy
/// removes the containers its state holds and empties it. With `fail` the apply
/// stops after its first container. With `leave` destroy leaves that address
/// in the state. With `init` both fail before they touch anything, as `tofu
/// init` does when a provider cannot be installed.
pub struct FakeIac {
    clock: Arc<ManualClock>,
    docker: Arc<FakeDocker>,
    pub state_dir: PathBuf,
    pub applies: Mutex<Vec<Applied>>,
    pub destroys: Mutex<Vec<Applied>>,
    pub fail: Mutex<Option<String>>,
    pub leave: Mutex<Option<String>>,
    pub init: Mutex<Option<String>>,
}

impl FakeIac {
    fn file(&self, name: &str) -> PathBuf {
        self.state_dir.join(format!("{name}.tfstate"))
    }

    fn write_state(&self, name: &str, addresses: &[String]) -> anyhow::Result<()> {
        std::fs::create_dir_all(&self.state_dir)?;
        let text: String = addresses.iter().map(|a| format!("{a}\n")).collect();
        Ok(std::fs::write(self.file(name), text)?)
    }

    fn container(request: &ApplyRequest, svc: &str) -> String {
        let instance = &request.env["TF_VAR_instance"];
        format!("sandcastle_{instance}_{}_{svc}", request.inputs.name)
    }

    fn init(&self) -> anyhow::Result<()> {
        match self.init.lock().unwrap().clone() {
            Some(message) => anyhow::bail!(message),
            None => Ok(()),
        }
    }

    fn saw(request: &ApplyRequest) -> anyhow::Result<Applied> {
        Ok(Applied {
            request: request.clone(),
            module: std::fs::read_to_string(request.dir.join("main.tf"))?,
        })
    }
}

#[async_trait]
impl IacRunner for FakeIac {
    async fn apply(&self, request: &ApplyRequest) -> anyhow::Result<StackOutput> {
        self.applies.lock().unwrap().push(Self::saw(request)?);
        self.init()?;
        self.clock.advance(Duration::from_secs(7));
        let inputs = &request.inputs;
        let mut state = self.state(&inputs.name).await?;
        let mut output = StackOutput::default();
        for (svc, sha) in &inputs.refs {
            let url = self.docker.run(
                &Self::container(request, svc),
                &inputs.name,
                &request.env["TF_VAR_instance"],
                svc,
                sha,
            );
            let address = format!("docker_container.{svc}");
            if !state.contains(&address) {
                state.push(address);
            }
            self.write_state(&inputs.name, &state)?;
            if let Some(message) = self.fail.lock().unwrap().clone() {
                anyhow::bail!(message);
            }
            output.probes.push(Probe {
                url: format!("{url}/"),
                status: vec![200],
                contains: Some(sha.clone()),
                timeout: Duration::from_secs(30),
            });
            output.urls.insert(svc.clone(), url);
        }
        Ok(output)
    }

    async fn destroy(&self, request: &ApplyRequest) -> anyhow::Result<()> {
        self.destroys.lock().unwrap().push(Self::saw(request)?);
        self.init()?;
        for address in self.state(&request.inputs.name).await? {
            if let Some(svc) = address.strip_prefix("docker_container.") {
                self.docker.remove(&Self::container(request, svc));
            }
        }
        let left: Vec<String> = self.leave.lock().unwrap().iter().cloned().collect();
        self.write_state(&request.inputs.name, &left)
    }

    async fn state(&self, name: &str) -> anyhow::Result<Vec<String>> {
        match std::fs::read_to_string(self.file(name)) {
            Ok(text) => Ok(text.lines().map(str::to_owned).collect()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e.into()),
        }
    }

    async fn remove_state(&self, name: &str) -> anyhow::Result<()> {
        match std::fs::remove_file(self.file(name)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }
}

/// `docker ps -a` on the daemon double, filtered on both labels.
pub struct FakeRemnants {
    docker: Arc<FakeDocker>,
    instance: String,
}

#[async_trait]
impl Remnants for FakeRemnants {
    async fn containers(&self, name: &str) -> anyhow::Result<Vec<String>> {
        Ok(self.docker.labelled(name, &self.instance))
    }
}

/// The probes' targets: a URL the test set answers that; else the Docker
/// double's container publishing its port answers its page; else the
/// connection is refused. An answer takes `takes` on the clock; with `hang`
/// no answer ever comes.
pub struct FakeTargets {
    pub clock: Arc<ManualClock>,
    docker: Arc<FakeDocker>,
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
        if let Some((status, body)) = self.answers.lock().unwrap().get(url) {
            return Ok(ProbeResponse {
                status: *status,
                body: body.clone(),
            });
        }
        match self.docker.page(url) {
            Some(body) => Ok(ProbeResponse { status: 200, body }),
            None => anyhow::bail!("connection refused: {url}"),
        }
    }
}

/// Where a fresh daemon double publishes the first staging's services.
pub const HELLO_URL: &str = "http://localhost:49153";
pub const HELLO_PROBE: &str = "http://localhost:49153/";
pub const WEB_URL: &str = "http://localhost:49154";

pub struct Harness {
    pub instance: String,
    pub clock: Arc<ManualClock>,
    pub store: Arc<MemStore>,
    pub github: Arc<FakeGitHub>,
    pub executor: Arc<FakeExecutor>,
    pub builder: Arc<FakeBuilder>,
    pub iac: Arc<FakeIac>,
    pub docker: Arc<FakeDocker>,
    pub targets: Arc<FakeTargets>,
    pub config: Arc<Config>,
    pub ops: Arc<Ops>,
    pub router: Router,
    /// The data directory: `work/` and `state/`.
    pub data: tempfile::TempDir,
}

impl Harness {
    /// Instance `test` on a Docker double of its own.
    pub fn new() -> Self {
        Self::with("test", Arc::default())
    }

    /// `demo/hello` with `main` and `feature`, `demo/web` with `main`,
    /// `feature` and `broken`, `demo/infra` with `main`; the demo stack on
    /// the IaC double runs each service in a container of `docker`.
    pub fn with(instance: &str, docker: Arc<FakeDocker>) -> Self {
        let clock = Arc::new(ManualClock::new(Duration::from_secs(1_800_000_000)));
        let github = Arc::new(FakeGitHub::default());
        for (repo, branch) in [
            ("hello", "main"),
            ("hello", "feature"),
            ("web", "main"),
            ("web", "feature"),
            ("web", "broken"),
            ("infra", "main"),
        ] {
            github.set_branch(
                &format!("demo/{repo}"),
                branch,
                &sha(&format!("{repo}-{branch}")),
            );
        }
        let config = Config::from_yaml(&CONFIG.replace("{instance}", instance)).unwrap();
        let config = Arc::new(config);
        let store = Arc::new(MemStore::default());
        let executor = Arc::new(FakeExecutor::default());
        let ops = Arc::new(Ops {
            config: config.clone(),
            store: store.clone(),
            github: github.clone(),
            executor: executor.clone(),
            clock: clock.clone(),
        });
        let data = tempfile::tempdir().unwrap();
        Self {
            instance: instance.into(),
            router: sandcastle_server::router(ops.clone()),
            ops,
            builder: Arc::new(FakeBuilder {
                clock: clock.clone(),
                builds: Default::default(),
                fail: Default::default(),
            }),
            iac: Arc::new(FakeIac {
                clock: clock.clone(),
                docker: docker.clone(),
                state_dir: data.path().join("state"),
                applies: Default::default(),
                destroys: Default::default(),
                fail: Default::default(),
                leave: Default::default(),
                init: Default::default(),
            }),
            targets: Arc::new(FakeTargets {
                clock: clock.clone(),
                docker: docker.clone(),
                answers: Default::default(),
                calls: Default::default(),
                takes: Default::default(),
                hang: Default::default(),
            }),
            docker,
            clock,
            store,
            github,
            executor,
            config,
            data,
        }
    }

    pub fn work(&self) -> PathBuf {
        self.data.path().join("work")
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
            remnants: Arc::new(FakeRemnants {
                docker: self.docker.clone(),
                instance: self.instance.clone(),
            }),
            prober: self.targets.clone(),
            clock: self.clock.clone(),
            work: self.work(),
        }
    }

    pub async fn run(&self, name: &str, seq: u64) -> ResultBlock {
        self.converge().run(name, seq).await.unwrap()
    }

    /// Starts the expiry check `serve` runs, on this harness's clock.
    pub fn serve_expiry(&self) -> tokio::task::JoinHandle<()> {
        let ops = self.ops.clone();
        tokio::spawn(async move { ops.expire_periodically().await })
    }

    /// With the expiry check sleeping: one interval passes, and the check
    /// runs and sleeps again.
    pub async fn tick(&self) {
        self.clock.until_sleeping(1).await;
        self.advance(INTERVAL);
        self.clock.until_sleeping(1).await;
    }

    /// Creates a staging and runs its execution to `ready`.
    pub async fn ready(&self, name: &str, overrides: Value) -> ResultBlock {
        let handle = self.create(name, overrides).await.unwrap();
        let seq = handle["seq"].as_u64().unwrap();
        let result = self.run(name, seq).await;
        assert_eq!(result.status, Status::Ready, "{:?}", result.error);
        result
    }

    /// Destroys a staging over MCP and runs the `down` to its end.
    pub async fn destroyed(&self, name: &str) -> ResultBlock {
        let handle = self.destroy(name).await.unwrap();
        let seq = handle["seq"].as_u64().unwrap();
        self.run(name, seq).await;
        block(self.wait(name, seq, 0).await.unwrap())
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

    pub async fn destroy(&self, name: &str) -> Result<Value, String> {
        self.call("destroy_staging", json!({"name": name})).await
    }

    pub async fn list(&self) -> Result<Value, String> {
        self.call("list_stagings", json!({})).await
    }

    /// The current seq of a staging, from `get_staging`.
    pub async fn seq(&self, name: &str) -> u64 {
        block(self.get(name).await.unwrap()).seq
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
