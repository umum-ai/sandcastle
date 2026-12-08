//! The `Jobs` on Cloud Run jobs (PRD §8): a migration is an execution of the
//! Cloud Run job the stack declares under `migrate`, by its short name, in
//! the instance's project and region (Admin API v2).
//!
//! A run of the job `job` for the staging `name`:
//!
//! - reads the job (`GET …/jobs/{job}`) and refuses it unless it is
//!   labelled `sandcastle=<name>` and `sandcastle-instance=<instance>`: a
//!   stack cannot have Sandcastle run another staging's or instance's job;
//! - settles every execution of the job that has not completed (no
//!   `completionTime`), on every page of `executions.list`, whichever start
//!   or seq launched it: it awaits each to its end. A converge killed after
//!   Cloud Run accepted its `jobs.run` leaves such an execution, found so
//!   with no record of Sandcastle's own; awaited, never cancelled, as a
//!   migration stopped half-way may leave half its changes, and Cloud Run
//!   may start a cancelled execution's container late. Never two at once;
//! - runs the version read: `jobs.run` carries its `etag`, which Cloud Run
//!   refuses (`409 ABORTED`) once the job changed since;
//! - awaits the execution's end on the clock, every [`POLL`]: its
//!   `completionTime`, never its first finished task (a job may have
//!   several), its result cancelled when its `Completed` condition says
//!   the execution was (`executionReason: CANCELLED`), else its counts: a
//!   failed task's last attempt's `exitCode` from `tasks.list` (else failed
//!   with no code), cancelled tasks, or succeeded;
//! - reads its output from Cloud Logging ([`logs`]).

use std::{sync::Arc, time::Duration};

use anyhow::{Context, bail};
use async_trait::async_trait;
use reqwest::{Method, StatusCode};
use sandcastle_core::{
    clock::Clock,
    ops::POLL,
    providers::{Exit, JobRun, Jobs},
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use url::form_urlencoded::byte_serialize;

use crate::{Endpoints, credentials::Credentials};

mod logs;

/// The id of the instance's log view on the `_Default` bucket, which
/// `bootstrap/gcp` makes and lets the converge identity read: `<instance>-jobs`.
#[must_use]
pub fn view(project: &str, instance: &str) -> String {
    format!("projects/{project}/locations/global/buckets/_Default/views/{instance}-jobs")
}

pub struct CloudRunJobs {
    run: String,
    logging: String,
    /// `projects/{project}/locations/{region}`.
    parent: String,
    instance: String,
    /// The log view's full name ([`view`]).
    view: String,
    credentials: Arc<Credentials>,
    clock: Arc<dyn Clock>,
}

/// The fields of a `Job` read here.
#[derive(Deserialize)]
struct Job {
    #[serde(default)]
    labels: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    etag: String,
}

/// The fields of an `Execution` read here (proto3 JSON leaves a count at 0
/// and an unset time out).
#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Execution {
    name: String,
    create_time: Option<String>,
    completion_time: Option<String>,
    #[serde(default)]
    task_count: u64,
    #[serde(default)]
    succeeded_count: u64,
    #[serde(default)]
    failed_count: u64,
    #[serde(default)]
    cancelled_count: u64,
    #[serde(default)]
    log_uri: String,
    #[serde(default)]
    conditions: Vec<Value>,
}

impl Execution {
    fn id(&self) -> &str {
        self.name.rsplit('/').next().unwrap_or(&self.name)
    }

    /// Cancelled as a whole (`jobs.executions.cancel`): its `Completed`
    /// condition's `executionReason`, whatever its tasks' counts say (a task
    /// may have failed before the cancel).
    fn cancelled(&self) -> bool {
        self.conditions
            .iter()
            .any(|c| c["type"] == "Completed" && c["executionReason"] == "CANCELLED")
    }
}

#[derive(Deserialize)]
struct Operation {
    metadata: Execution,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    #[serde(default)]
    executions: Vec<Execution>,
    #[serde(default)]
    tasks: Vec<Value>,
    next_page_token: Option<String>,
}

impl CloudRunJobs {
    /// The jobs of `project` in `region` on the APIs of `apis`, of the
    /// instance `instance`.
    #[must_use]
    pub fn new(
        apis: &Endpoints,
        (project, region): (&str, &str),
        instance: &str,
        credentials: Arc<Credentials>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            run: apis.run.trim_end_matches('/').into(),
            logging: apis.logging.trim_end_matches('/').into(),
            parent: format!("projects/{project}/locations/{region}"),
            instance: instance.into(),
            view: view(project, instance),
            credentials,
            clock,
        }
    }

    /// A call on `url` with `body`: its status and body.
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

    /// The JSON of a successful answer; else an error naming the call.
    async fn call<T: DeserializeOwned>(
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

    /// Every item of a list at `url`, every page read: its executions or
    /// tasks.
    async fn pages(&self, url: &str) -> anyhow::Result<Vec<Page>> {
        let mut pages = Vec::new();
        let mut next = url.to_owned();
        loop {
            let page: Page = self.call(Method::GET, &next, None).await?;
            let token = page.next_page_token.clone().filter(|t| !t.is_empty());
            pages.push(page);
            match token {
                Some(token) => {
                    let token: String = byte_serialize(token.as_bytes()).collect();
                    next = format!("{url}?pageToken={token}");
                }
                None => return Ok(pages),
            }
        }
    }

    /// The execution `execution` once it completed: read now, then every
    /// [`POLL`] on the clock.
    async fn completed(&self, execution: &Execution) -> anyhow::Result<Execution> {
        let url = format!("{}/v2/{}", self.run, execution.name);
        loop {
            let read: Execution = self.call(Method::GET, &url, None).await?;
            if read.completion_time.is_some() {
                return Ok(read);
            }
            self.clock.sleep(POLL).await;
        }
    }

    /// How the completed `execution` ended, by its counts: a failed task's
    /// last attempt's exit code where Cloud Run reports one.
    async fn exit(&self, execution: &Execution) -> anyhow::Result<Exit> {
        if execution.cancelled() {
            return Ok(Exit::Cancelled);
        }
        if execution.failed_count > 0 {
            let url = format!("{}/v2/{}/tasks", self.run, execution.name);
            let pages = self.pages(&url).await?;
            let tasks = pages.iter().flat_map(|p| p.tasks.iter());
            let code = tasks
                .filter_map(|t| t["lastAttemptResult"]["exitCode"].as_i64())
                .find(|code| *code != 0);
            return Ok(code
                .and_then(|c| i32::try_from(c).ok())
                .map_or(Exit::NoCode, Exit::Code));
        }
        if execution.cancelled_count > 0 {
            return Ok(Exit::Cancelled);
        }
        if execution.succeeded_count >= execution.task_count.max(1) {
            return Ok(Exit::Code(0));
        }
        Ok(Exit::NoCode)
    }
}

/// How long a failed execution's output is read again at most, after its
/// end; how far apart two reads that agree must be; how often it is read.
const SETTLE_MAX: Duration = Duration::from_mins(2);
const SETTLE: Duration = Duration::from_secs(30);
const REREAD: Duration = Duration::from_secs(5);

#[async_trait]
impl Jobs for CloudRunJobs {
    async fn run(&self, name: &str, job: &str) -> anyhow::Result<JobRun> {
        if job.is_empty() || job.contains('/') {
            bail!("migration job {job}: not the short name of a Cloud Run job");
        }
        let full = format!("{}/jobs/{job}", self.parent);
        let url = format!("{}/v2/{full}", self.run);
        let (status, body) = self.send(Method::GET, &url, None).await?;
        if status == StatusCode::NOT_FOUND {
            bail!("migration job {job}: no Cloud Run job {full}");
        }
        anyhow::ensure!(
            status.is_success(),
            "migration job {job}: GET {url}: {status}: {}",
            String::from_utf8_lossy(&body).trim()
        );
        let found: Job =
            serde_json::from_slice(&body).with_context(|| format!("the answer of GET {url}"))?;
        let label = |key: &str| found.labels.get(key).map(String::as_str);
        if label("sandcastle") != Some(name) || label("sandcastle-instance") != Some(&self.instance)
        {
            bail!(
                "migration job {job}: the Cloud Run job {full} is not labelled sandcastle={name}, sandcastle-instance={}; not run",
                self.instance
            );
        }
        let pages = self.pages(&format!("{url}/executions")).await?;
        let unfinished = pages.into_iter().flat_map(|p| p.executions);
        for execution in unfinished.filter(|e| e.completion_time.is_none()) {
            self.completed(&execution).await?;
        }
        let body = json!({ "etag": found.etag });
        let (status, answer) = self
            .send(Method::POST, &format!("{url}:run"), Some(&body))
            .await?;
        if matches!(
            status,
            StatusCode::CONFLICT | StatusCode::PRECONDITION_FAILED
        ) {
            bail!(
                "migration job {job}: the Cloud Run job {full} changed since its labels were checked; not run"
            );
        }
        anyhow::ensure!(
            status.is_success(),
            "migration job {job}: POST {url}:run: {status}: {}",
            String::from_utf8_lossy(&answer).trim()
        );
        let operation: Operation = serde_json::from_slice(&answer)
            .with_context(|| format!("the answer of POST {url}:run"))?;
        let execution = self.completed(&operation.metadata).await?;
        let exit = self.exit(&execution).await?;
        let output = self.output(job, &execution, exit != Exit::Code(0)).await?;
        Ok(JobRun { exit, output })
    }
}
