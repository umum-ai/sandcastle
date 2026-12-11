//! The `Jobs` on Cloud Run jobs (PRD §8): a migration is an execution of the
//! Cloud Run job the stack declares under `migrate`, by its short name, in
//! the instance's project and region (Admin API v2).
//!
//! A run of the job `job` for the staging `name`:
//!
//! - reads the job (`GET …/jobs/{job}`) and refuses it unless it is
//!   labelled `sandcastle=<name>` and `sandcastle-instance=<instance>`: a
//!   stack cannot name another staging's or instance's job to have it run;
//! - settles every execution of the job that has not completed (no
//!   `completionTime`), on every page of `executions.list`, whichever start
//!   or seq launched it: it awaits each to its end. A converge killed after
//!   Cloud Run accepted its `jobs.run` leaves such an execution, found so
//!   with no record of Sandcastle's own; awaited, never cancelled, as a
//!   migration stopped half-way may leave half its changes, and Cloud Run
//!   may start a cancelled execution's container late. Never two at once;
//! - reads the job again right before its start and refuses it, nothing run,
//!   when its labels, `uid` or `generation` are no longer those checked: the
//!   wait may have been long;
//! - starts it (`jobs.run`). No call of Cloud Run's starts a job only as it
//!   was read: `jobs.run` ignores the `etag` it is given (`docs/gcp-tests.md`,
//!   `contract_stale_etag`), so none is sent;
//! - reads the job once more right after the start. Found changed, gone or not
//!   read, the execution is not confirmed as the staging's migration, and the
//!   migration fails once it ended. Its output is never asked for: the log
//!   view holds every job of the project, and it may be another staging's. A
//!   change undone before this read that moved neither `uid` nor `generation`
//!   (labels changed and put back) is not seen;
//! - awaits the execution's end on the clock, every [`POLL`], before it tells
//!   any failure, as the staging's lease must not go while a migration may
//!   run: a read that fails, 20 s of silence included, is asked again at the
//!   next poll however long that lasts, and only an execution Cloud Run no
//!   longer knows (404) is awaited no more. Its end is its
//!   `completionTime`, never its first finished task (a job may have
//!   several), its result cancelled when its `Completed` condition says
//!   the execution was (`executionReason: CANCELLED`), else its counts: a
//!   failed task's last attempt's `exitCode` from `tasks.list` (else failed
//!   with no code, and its output says so when the tasks could not be read),
//!   cancelled tasks, or succeeded;
//! - reads its output from Cloud Logging ([`logs`]).
//!
//! The reads are asked again after a fault that may pass
//! ([`sandcastle_core::again`]), each page of a list on its own, but for the
//! one right after the start: it is made once, as a job changed and put back
//! before a repeat would look unchanged. `jobs.run` is sent once.

use std::{sync::Arc, time::Duration};

use anyhow::{Context, bail};
use async_trait::async_trait;
use reqwest::{RequestBuilder, StatusCode};
use sandcastle_core::{
    again::{heard, read},
    answer::{Answer, whole},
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

/// What of a `Job` two reads of it compare. Its labels too: no document says
/// that a change of them moves the `generation`. A run moves none of the
/// three, only the job's `etag` and its latest execution.
#[derive(Deserialize, PartialEq, Eq)]
struct Job {
    #[serde(default)]
    labels: std::collections::BTreeMap<String, String>,
    uid: String,
    /// An int64, which the proto3 JSON mapping gives as a string.
    generation: String,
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

    /// One request of a read, a `GET` of `url`, or with `body` a `POST`: its
    /// answer, whatever its status.
    async fn ask(&self, url: &str, body: Option<&Value>) -> anyhow::Result<Answer> {
        let token = heard(self.credentials.token()).await??;
        // A client per call: a pool would hold connections of another runtime.
        let http = reqwest::Client::new();
        let request = match body {
            None => http.get(url),
            Some(body) => with_json(http.post(url), body),
        };
        let answer = whole(request.bearer_auth(token)).await;
        answer.with_context(|| url.to_owned())
    }

    /// The operation of the one `jobs.run` of the job at `url`, never sent
    /// again.
    async fn start(&self, url: &str) -> anyhow::Result<Operation> {
        let url = format!("{url}:run");
        let token = self.credentials.token().await?;
        let request = with_json(reqwest::Client::new().post(&url), &json!({}));
        let answer = request.bearer_auth(token).send().await;
        let answer = answer.with_context(|| format!("POST {url}"))?;
        let (status, body) = (answer.status(), answer.bytes().await?);
        if !status.is_success() {
            let said = String::from_utf8_lossy(&body);
            bail!("POST {url}: {status}: {}", said.trim());
        }
        serde_json::from_slice(&body).with_context(|| format!("the answer of POST {url}"))
    }

    /// Every page of the list `what` at `url`, executions or tasks, each a
    /// read of its own.
    async fn pages(&self, what: &str, url: &str) -> anyhow::Result<Vec<Page>> {
        let mut pages = Vec::new();
        let mut next = url.to_owned();
        loop {
            let page = read(what, || async {
                parsed::<Page>(&next, &self.ask(&next, None).await?)
            });
            let page = page.await?;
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

    /// The resource at `url`, asked for once: `None` when Cloud Run knows
    /// none (404).
    async fn get<T: DeserializeOwned>(&self, url: &str) -> anyhow::Result<Option<T>> {
        let answer = self.ask(url, None).await?;
        if answer.status == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        parsed(url, &answer).map(Some)
    }

    /// The execution `execution` once it completed: read now, then every
    /// [`POLL`] on the clock; `None` when Cloud Run no longer knows it. A
    /// read that fails or stays silent says nothing of its end: it is asked
    /// again, for as long as it takes.
    async fn completed(&self, execution: &Execution) -> Option<Execution> {
        let url = format!("{}/v2/{}", self.run, execution.name);
        loop {
            match self.get::<Execution>(&url).await {
                Ok(None) => return None,
                Ok(Some(read)) if read.completion_time.is_some() => return Some(read),
                Ok(Some(_)) => {}
                Err(e) => eprintln!("awaiting a migration, asked again: {e:#}"),
            }
            self.clock.sleep(POLL).await;
        }
    }

    /// How the completed `execution` ended, by its counts: a failed task's
    /// last attempt's exit code where Cloud Run reports one. When its tasks
    /// could not be read, no code, and why.
    async fn exit(&self, execution: &Execution) -> (Exit, Option<anyhow::Error>) {
        let exit = if execution.cancelled() {
            Exit::Cancelled
        } else if execution.failed_count > 0 {
            let what = format!("reading the tasks of the execution {}", execution.id());
            let url = format!("{}/v2/{}/tasks", self.run, execution.name);
            let pages = match self.pages(&what, &url).await {
                Ok(pages) => pages,
                Err(e) => return (Exit::NoCode, Some(e)),
            };
            let tasks = pages.iter().flat_map(|p| p.tasks.iter());
            let code = tasks
                .filter_map(|t| t["lastAttemptResult"]["exitCode"].as_i64())
                .find(|code| *code != 0);
            code.and_then(|c| i32::try_from(c).ok())
                .map_or(Exit::NoCode, Exit::Code)
        } else if execution.cancelled_count > 0 {
            Exit::Cancelled
        } else if execution.succeeded_count >= execution.task_count.max(1) {
            Exit::Code(0)
        } else {
            Exit::NoCode
        };
        (exit, None)
    }

    /// What the completed `execution` of `job` came to. One that failed ends
    /// with its own failure, whatever the reads after its end meet.
    async fn ended(&self, job: &str, execution: &Execution) -> anyhow::Result<JobRun> {
        let (exit, unread) = self.exit(execution).await;
        let output = if exit == Exit::Code(0) {
            let output = self.output(job, execution).await;
            output.with_context(|| format!("migration job {job}"))?
        } else {
            let unread = unread.map(|e| format!("Its exit code could not be read: {e:#}"));
            self.failed_output(job, execution, unread).await
        };
        Ok(JobRun { exit, output })
    }
}

fn with_json(request: RequestBuilder, body: &Value) -> RequestBuilder {
    let request = request.header("Content-Type", "application/json");
    request.body(body.to_string())
}

/// The JSON of the successful `answer` of `url`.
fn parsed<T: DeserializeOwned>(url: &str, answer: &Answer) -> anyhow::Result<T> {
    let status = answer.status;
    if !status.is_success() {
        bail!("{url}: {status}: {}", answer.text());
    }
    serde_json::from_slice(&answer.body).with_context(|| format!("the answer of {url}"))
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
        let what = format!("reading the Cloud Run job {full}");
        let of_it = || format!("migration job {job}");
        let found = async || {
            let found = read(&what, || self.get::<Job>(&url)).await;
            let found = found.with_context(of_it)?;
            found.with_context(|| format!("migration job {job}: no Cloud Run job {full}"))
        };
        let checked = found().await?;
        let label = |key: &str| checked.labels.get(key).map(String::as_str);
        if label("sandcastle") != Some(name) || label("sandcastle-instance") != Some(&self.instance)
        {
            bail!(
                "migration job {job}: the Cloud Run job {full} is not labelled sandcastle={name}, sandcastle-instance={}; not run",
                self.instance
            );
        }
        let what = format!("listing the executions of the Cloud Run job {full}");
        let pages = self.pages(&what, &format!("{url}/executions")).await;
        let pages = pages.with_context(of_it)?;
        let unfinished = pages.into_iter().flat_map(|p| p.executions);
        for execution in unfinished.filter(|e| e.completion_time.is_none()) {
            self.completed(&execution).await;
        }
        if found().await? != checked {
            bail!(
                "migration job {job}: the Cloud Run job {full} changed since its labels were checked; not run"
            );
        }
        let started = self.start(&url).await.with_context(of_it)?;
        // once, whatever it meets: see above
        let unconfirmed = match self.get::<Job>(&url).await {
            Ok(Some(now)) if now == checked => None,
            Ok(Some(_)) => Some(format!(
                "the Cloud Run job {full} changed between the read right before its start and the one right after it"
            )),
            Ok(None) => Some(format!("the Cloud Run job {full} is gone since its start")),
            Err(e) => Some(format!(
                "the Cloud Run job {full} could not be read again after its start, so the run could not be confirmed ({e:#})"
            )),
        };
        let id = started.metadata.id();
        match (self.completed(&started.metadata).await, unconfirmed) {
            (Some(execution), None) => self.ended(job, &execution).await,
            (Some(_), Some(why)) => bail!(
                "migration job {job}: {why}; its execution {id} has ended and does not count as the migration, and its output is not shown"
            ),
            (None, why) => bail!(
                "migration job {job}: the execution {id} of the Cloud Run job {full} is gone, Cloud Run no longer knows it{}",
                why.map_or_else(String::new, |why| format!("; {why}"))
            ),
        }
    }
}
