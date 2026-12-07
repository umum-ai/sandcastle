//! The `Executor` on Cloud Run jobs (PRD §8): each `converge` is an
//! execution of the one converge job, its arguments and GitHub access
//! given as the run's container overrides.
//!
//! A launch is recorded in the Store at `launches/<key>`: first the mark
//! (`{}`, written only if absent), before the run request, so a launcher
//! killed after it leaves a launch that began; then, written over the mark at
//! its generation, `{"execution": <id>}`. A launcher killed between the two
//! leaves the mark: [`CloudRun::launched`] then looks for the execution by
//! the `--launch <key>` of its arguments, and finds none when the request
//! never created one (the launch is lost, its start used).
//!
//! The execution does not act as the App: with repositories to read, the
//! launcher mints a token reading exactly those, before the mark (a failed
//! mint begins nothing), and gives it in the execution's environment. The
//! remover ([`Remover`]) is launched the same way, `remove --settings …
//! --launch <key>`, with no token and no environment.
//! Liveness: a `process.` id is a `serve`'s or `reconcile`'s
//! ([`crate::process`]); any other is an execution, alive until it completes.

use std::sync::Arc;

use anyhow::{Context, bail};
use async_trait::async_trait;
use reqwest::{Method, StatusCode};
use sandcastle_core::{
    clock::Clock,
    providers::{Executor, Launch, Remover, RepoTokens},
    store::Store,
};
use serde::Deserialize;
use serde_json::{Value, json};
use url::form_urlencoded::byte_serialize;

use crate::{credentials::Credentials, process};

/// The variable holding the execution's GitHub token.
pub const TOKEN_VAR: &str = "SANDCASTLE_GITHUB_TOKEN";
/// The variable holding the repositories the token reads: `owner/name`,
/// space separated.
pub const REPOS_VAR: &str = "SANDCASTLE_GITHUB_REPOS";

pub struct CloudRun {
    /// Cloud Run's Admin API ([`crate::Endpoints::run`]).
    pub base: String,
    /// `projects/{project}/locations/{region}/jobs/{converge_job}`.
    pub job: String,
    /// The `--settings` path in the job's container.
    pub settings: String,
    pub credentials: Arc<Credentials>,
    pub store: Arc<dyn Store>,
    pub clock: Arc<dyn Clock>,
    /// Mints the executions' tokens; `None` in `converge`, which starts
    /// nothing.
    pub tokens: Option<Arc<dyn RepoTokens>>,
}

/// An `Execution` resource, the fields read here (proto3 JSON leaves a
/// count at 0 and an unset time out).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Execution {
    name: String,
    completion_time: Option<String>,
    #[serde(default)]
    succeeded_count: u64,
    #[serde(default)]
    failed_count: u64,
    #[serde(default)]
    cancelled_count: u64,
    #[serde(default)]
    template: Template,
}

#[derive(Deserialize, Default)]
struct Template {
    #[serde(default)]
    containers: Vec<Container>,
}

#[derive(Deserialize)]
struct Container {
    #[serde(default)]
    args: Vec<String>,
}

/// The long-running operation `jobs.run` answers: its metadata is the
/// execution it created.
#[derive(Deserialize)]
struct Operation {
    metadata: Execution,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    #[serde(default)]
    executions: Vec<Execution>,
    next_page_token: Option<String>,
}

/// What the Store holds at `launches/<key>` once the execution is known.
#[derive(Deserialize)]
struct Record {
    execution: Option<String>,
}

impl Execution {
    /// The last segment of its resource name.
    fn id(&self) -> &str {
        self.name.rsplit('/').next().unwrap_or(&self.name)
    }

    /// One task (the job's `taskCount`): it ended once that task is counted
    /// in one of the three ends, or the execution completed.
    const fn ended(&self) -> bool {
        self.completion_time.is_some()
            || self.succeeded_count + self.failed_count + self.cancelled_count >= 1
    }

    fn launched(&self, key: &str) -> bool {
        (self.template.containers.iter())
            .any(|c| c.args.windows(2).any(|w| w[0] == "--launch" && w[1] == key))
    }
}

fn query(text: &str) -> String {
    byte_serialize(text.as_bytes()).collect()
}

impl CloudRun {
    fn url(&self, rest: &str) -> String {
        format!("{}/v2/{}{rest}", self.base.trim_end_matches('/'), self.job)
    }

    /// Sends a request with the token: the answer's status and body.
    async fn send(
        &self,
        method: Method,
        url: &str,
        body: Option<&Value>,
    ) -> anyhow::Result<(StatusCode, Vec<u8>)> {
        let token = self.credentials.token().await?;
        // A client per call: a pool would hold connections of another runtime.
        let mut request = reqwest::Client::new()
            .request(method.clone(), url)
            .bearer_auth(token);
        if let Some(body) = body {
            request = request
                .header("Content-Type", "application/json")
                .body(body.to_string());
        }
        let answer = request
            .send()
            .await
            .with_context(|| format!("{method} {url}"))?;
        let status = answer.status();
        Ok((status, answer.bytes().await?.to_vec()))
    }

    /// The JSON of a successful answer; else an error naming the request and
    /// Cloud Run's answer.
    async fn call<T: for<'de> Deserialize<'de>>(
        &self,
        method: Method,
        url: &str,
        body: Option<&Value>,
    ) -> anyhow::Result<T> {
        let (status, answer) = self.send(method.clone(), url, body).await?;
        if !status.is_success() {
            bail!(
                "{method} {url}: {status}: {}",
                String::from_utf8_lossy(&answer).trim()
            );
        }
        serde_json::from_slice(&answer).with_context(|| format!("the answer of {method} {url}"))
    }

    /// Marks `key`, runs the job with `args` in place of its own (and `env`
    /// added to its own), records the execution over the mark: its id.
    async fn run(&self, key: &str, args: &[&str], env: Option<Value>) -> anyhow::Result<String> {
        let record = format!("launches/{key}");
        let mark = self.store.put(&record, b"{}", 0)?;
        let mut container = json!({ "args": args });
        if let Some(env) = env {
            container["env"] = env;
        }
        let body = json!({"overrides": {"containerOverrides": [container]}});
        let operation: Operation = self
            .call(Method::POST, &self.url(":run"), Some(&body))
            .await?;
        let id = operation.metadata.id().to_owned();
        let value = json!({ "execution": id }).to_string();
        self.store.put(&record, value.as_bytes(), mark)?;
        Ok(id)
    }

    /// The execution launched as `key` among the job's, every page read.
    async fn find(&self, key: &str) -> anyhow::Result<Option<String>> {
        let first = self.url("/executions");
        let mut url = first.clone();
        loop {
            let page: Page = self.call(Method::GET, &url, None).await?;
            if let Some(found) = page.executions.iter().find(|e| e.launched(key)) {
                return Ok(Some(found.id().to_owned()));
            }
            match page.next_page_token.filter(|t| !t.is_empty()) {
                Some(token) => url = format!("{first}?pageToken={}", query(&token)),
                None => return Ok(None),
            }
        }
    }
}

#[async_trait]
impl Executor for CloudRun {
    async fn start(
        &self,
        name: &str,
        seq: u64,
        key: &str,
        repos: &[String],
    ) -> anyhow::Result<String> {
        let token = match (&self.tokens, repos) {
            (_, []) => None,
            (Some(tokens), repos) => Some(tokens.read_token(repos).await?),
            (None, _) => bail!(
                "this executor mints no GitHub token: it starts no execution that reads GitHub"
            ),
        };
        let seq = seq.to_string();
        let args = [
            "converge",
            "--settings",
            &self.settings,
            "--name",
            name,
            "--seq",
            &seq,
            "--launch",
            key,
        ];
        let env = token.map(|token| {
            json!([
                {"name": TOKEN_VAR, "value": token},
                {"name": REPOS_VAR, "value": repos.join(" ")},
            ])
        });
        self.run(key, &args, env).await
    }

    async fn alive(&self, id: &str) -> anyhow::Result<bool> {
        if id.starts_with(process::PREFIX) {
            return process::alive(&*self.store, &*self.clock, id);
        }
        let url = self.url(&format!("/executions/{id}"));
        let (status, answer) = self.send(Method::GET, &url, None).await?;
        match status {
            StatusCode::NOT_FOUND => Ok(false),
            StatusCode::OK => {
                let execution: Execution = serde_json::from_slice(&answer)
                    .with_context(|| format!("the answer of GET {url}"))?;
                Ok(!execution.ended())
            }
            s => bail!(
                "GET {url}: {s}: {}",
                String::from_utf8_lossy(&answer).trim()
            ),
        }
    }

    async fn launched(&self, key: &str) -> anyhow::Result<Launch> {
        let Some(record) = self.store.get(&format!("launches/{key}"))? else {
            return Ok(Launch::NotBegun);
        };
        let record: Record = serde_json::from_slice(&record.value).context("a launch record")?;
        if let Some(id) = record.execution {
            return Ok(Launch::Execution(id));
        }
        Ok(self
            .find(key)
            .await?
            .map_or(Launch::Lost, Launch::Execution))
    }
}

/// The remover is an execution of the converge job too, `remove`: no
/// GitHub token is minted (it reads nothing there) and no environment given.
#[async_trait]
impl Remover for CloudRun {
    async fn launch(&self, key: &str) -> anyhow::Result<String> {
        let args = ["remove", "--settings", &self.settings, "--launch", key];
        self.run(key, &args, None).await
    }
}
