//! The `Executor` launches Cloud Run jobs.
//!
//! Each `converge` is an execution of the one converge job, each run of the long-lived roots
//! (`root-run`, `root-apply`, `drift-run`) one of the roots job, its
//! arguments and GitHub access given as the run's container overrides.
//! Execution labels are output-only, so the launcher passes the launch key
//! in `args`, where it can find it again in the execution template.
//!
//! A launch is recorded in the Store at `launches/<key>`, a root's at
//! `roots/launches/<key>` ([`LAUNCHES`]): first the mark (`{}`, a root's
//! [`LaunchMark`]; written only if absent), before the run request, so a
//! launcher killed after it leaves a launch that began; then, written over
//! the mark at its generation, the same with `"execution": <id>`. A launcher
//! killed between the two leaves the mark: [`CloudRun::launched`] then looks
//! for the execution by the `--launch <key>` of its arguments, in the job of
//! the mark, and finds none when the request never created one (the launch
//! is lost, its start used). A launcher that lives and gets no answer looks
//! for it the same way at once; an error says that none was found yet.
//!
//! The execution does not act as the App: with repositories to read, the
//! launcher mints a token reading exactly those, before the mark (a failed
//! mint begins nothing), and gives it in the execution's environment. The
//! remover ([`Remover`]) is launched the same way, `remove --settings …
//! --launch <key>`, with no token and no environment.
//! Liveness: a `process.` id is a `serve`'s or `reconcile`'s
//! ([`crate::process`]); any other is an execution, of the job its name
//! begins with (`<job>-<suffix>`), alive until it completes. A staging's run
//! asks Cloud Run again after a fault that may pass
//! ([`sandcastle_core::again`]); a launch is never repeated so.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use anyhow::{Context, bail};
use async_trait::async_trait;
use reqwest::{Method, StatusCode};
use sandcastle_core::{
    again::{heard, read},
    answer::whole,
    clock::Clock,
    providers::{Executor, Launch, Passes, Remover, RepoTokens},
    roots::{LaunchMark, Run, keys::LAUNCHES},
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
/// The variable holding a drift run's tokens, a JSON object by repository.
pub const TOKENS_VAR: &str = "SANDCASTLE_GITHUB_TOKENS";

pub struct CloudRun {
    /// Cloud Run's Admin API ([`crate::Endpoints::run`]).
    pub base: String,
    /// `projects/{project}/locations/{region}/jobs/{converge_job}`.
    pub job: String,
    /// The same of the roots job.
    pub roots_job: String,
    /// The same of the reconcile job.
    pub reconcile_job: String,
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
    start_time: Option<String>,
    create_time: Option<String>,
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

/// The marks of the converge job's launches, by launch key.
pub(crate) const LAUNCHED: &str = "launches/";

/// What the Store holds of a launch once the execution is known.
#[derive(Deserialize)]
pub(crate) struct Record {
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

fn mark(kind: Run, run: &str, attempt: u64) -> LaunchMark {
    LaunchMark {
        kind,
        run: run.into(),
        attempt,
        execution: None,
    }
}

fn query(text: &str) -> String {
    byte_serialize(text.as_bytes()).collect()
}

impl CloudRun {
    fn url(&self, job: &str, rest: &str) -> String {
        format!("{}/v2/{job}{rest}", self.base.trim_end_matches('/'))
    }

    /// The job of the execution `id`: the roots job when its name is that
    /// job's, `-` and a suffix that holds none.
    fn job_of(&self, id: &str) -> &str {
        let roots = self.roots_job.rsplit('/').next();
        if id.rsplit_once('-').map(|(job, _)| job) == roots {
            &self.roots_job
        } else {
            &self.job
        }
    }

    async fn execution(&self, id: &str) -> anyhow::Result<Option<Execution>> {
        let url = self.url(self.job_of(id), &format!("/executions/{id}"));
        let asked = || async {
            let token = heard(self.credentials.token()).await??;
            // A client per call: a pool would hold connections of another runtime.
            let request = reqwest::Client::new().get(&url).bearer_auth(token);
            whole(request).await
        };
        let answer = read(&format!("reading execution {id}: GET {url}"), asked).await?;
        match answer.status {
            StatusCode::NOT_FOUND => Ok(None),
            StatusCode::OK => {
                let execution: Execution = serde_json::from_slice(&answer.body)
                    .with_context(|| format!("the answer of GET {url}"))?;
                Ok(Some(execution))
            }
            s => bail!("GET {url}: {s}: {}", answer.text()),
        }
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

    /// Marks the launch `key` in `record` as `mark`, runs `job` with `args`
    /// in place of its own (and `env` added to its own), records the
    /// execution over the mark: its id. A request answered by an error, or
    /// not at all, may have made the execution: it is looked for by its key.
    async fn run(
        &self,
        (job, record, key): (&str, &str, &str),
        mut mark: Value,
        args: &[&str],
        env: Option<Value>,
        timeout: Option<Duration>,
    ) -> anyhow::Result<String> {
        let marked = self.store.put(record, mark.to_string().as_bytes(), 0)?;
        let mut container = json!({ "args": args });
        if let Some(env) = env {
            container["env"] = env;
        }
        let mut body = json!({"overrides": {"containerOverrides": [container]}});
        if let Some(timeout) = timeout {
            body["overrides"]["timeout"] = json!(format!(
                "{}.{:03}s",
                timeout.as_secs(),
                timeout.subsec_millis()
            ));
        }
        let url = self.url(job, ":run");
        let answer = self.call::<Operation>(Method::POST, &url, Some(&body));
        let id = match answer.await {
            Ok(operation) => operation.metadata.id().to_owned(),
            Err(e) => match self.find(job, key).await {
                Ok(Some(id)) => id,
                _ => return Err(e),
            },
        };
        mark["execution"] = json!(id);
        (self.store).put(record, mark.to_string().as_bytes(), marked)?;
        Ok(id)
    }

    /// [`CloudRun::run`] of the converge job, marked under `launches/`.
    async fn converge(
        &self,
        key: &str,
        args: &[&str],
        env: Option<Value>,
        timeout: Option<Duration>,
    ) -> anyhow::Result<String> {
        let record = format!("{LAUNCHED}{key}");
        self.run((&self.job, &record, key), json!({}), args, env, timeout)
            .await
    }

    /// [`CloudRun::run`] of the roots job: `verb` for `mark`'s run, given
    /// `token` in the variable `var`.
    async fn root(
        &self,
        verb: &str,
        key: &str,
        mark: LaunchMark,
        (var, token): (&str, &str),
    ) -> anyhow::Result<String> {
        let args = [
            verb,
            "--settings",
            &self.settings,
            "--run",
            &mark.run,
            "--launch",
            key,
        ];
        let env = json!([{"name": var, "value": token}]);
        let record = format!("{LAUNCHES}{key}");
        let job = (self.roots_job.as_str(), record.as_str(), key);
        self.run(job, serde_json::to_value(&mark)?, &args, Some(env), None)
            .await
    }

    /// The execution launched as `key` among those of `job`, every page
    /// read.
    async fn find(&self, job: &str, key: &str) -> anyhow::Result<Option<String>> {
        let first = self.url(job, "/executions");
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
        limits: &sandcastle_core::config::Limits,
    ) -> anyhow::Result<String> {
        let token = match (&self.tokens, repos) {
            (_, []) => None,
            (Some(tokens), repos) => Some(tokens.read_token(repos).await?),
            (None, _) => bail!(
                "this executor mints no GitHub token: it starts no execution that reads GitHub"
            ),
        };
        let seq = seq.to_string();
        let soft = limits.soft_timeout.as_millis().to_string();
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
            "--soft-timeout-ms",
            &soft,
        ];
        let env = token.map(|token| {
            json!([
                {"name": TOKEN_VAR, "value": token},
                {"name": REPOS_VAR, "value": repos.join(" ")},
            ])
        });
        self.converge(key, &args, env, Some(limits.hard_timeout))
            .await
    }

    async fn start_root(
        &self,
        run: &str,
        attempt: u64,
        key: &str,
        token: &str,
    ) -> anyhow::Result<String> {
        let mark = mark(Run::Plan, run, attempt);
        self.root("root-run", key, mark, (TOKEN_VAR, token)).await
    }

    async fn start_apply(&self, set: &str, key: &str, token: &str) -> anyhow::Result<String> {
        let mark = mark(Run::Apply, set, 1);
        self.root("root-apply", key, mark, (TOKEN_VAR, token)).await
    }

    async fn start_drift(
        &self,
        run: &str,
        key: &str,
        tokens: &BTreeMap<String, String>,
    ) -> anyhow::Result<String> {
        let (mark, tokens) = (mark(Run::Drift, run, 1), serde_json::to_string(tokens)?);
        self.root("drift-run", key, mark, (TOKENS_VAR, &tokens))
            .await
    }

    async fn alive(&self, id: &str) -> anyhow::Result<bool> {
        if id.starts_with(process::PREFIX) {
            return process::alive(&*self.store, &*self.clock, id);
        }
        Ok(self.execution(id).await?.is_some_and(|e| !e.ended()))
    }

    async fn started_at(&self, id: &str) -> anyhow::Result<Option<Duration>> {
        let execution = self
            .execution(id)
            .await?
            .context("missing Cloud Run execution")?;
        // The single task has no platform retries. If startTime has not
        // propagated yet, creation is an earlier, conservative bound.
        let start = execution
            .start_time
            .or(execution.create_time)
            .as_deref()
            .and_then(sandcastle_core::staging::parse_rfc3339)
            .context("missing or invalid Cloud Run execution start time")?;
        Ok(Some(start))
    }

    async fn launched(&self, key: &str) -> anyhow::Result<Launch> {
        let (record, job) = match self.store.get(&format!("{LAUNCHES}{key}"))? {
            Some(record) => (Some(record), &self.roots_job),
            None => (self.store.get(&format!("{LAUNCHED}{key}"))?, &self.job),
        };
        let Some(record) = record else {
            return Ok(Launch::NotBegun);
        };
        let record: Record = serde_json::from_slice(&record.value).context("a launch record")?;
        if let Some(id) = record.execution {
            return Ok(Launch::Execution(id));
        }
        Ok(self
            .find(job, key)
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
        self.converge(key, &args, None, None).await
    }
}

/// A pass is an execution of the reconcile job as the scheduler launches it:
/// no overrides, which the identities that launch it may not give.
#[async_trait]
impl Passes for CloudRun {
    async fn launch(&self) -> anyhow::Result<()> {
        let url = self.url(&self.reconcile_job, ":run");
        self.call::<Operation>(Method::POST, &url, Some(&json!({})))
            .await
            .map(drop)
    }
}
