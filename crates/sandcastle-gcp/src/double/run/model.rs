//! The double's jobs and executions as Cloud Run holds them, and their
//! resources in the proto3 JSON mapping (a count at 0 and an unset time
//! left out).

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

use axum::http::StatusCode;
use sandcastle_core::{clock::Clock, clock::SystemClock, staging::rfc3339};
use serde_json::{Value, json};

use super::{End, Pause, Ran};

pub(super) type Change = Box<dyn FnOnce(&super::Runs) + Send>;

pub(super) struct Lost {
    pub job: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub timeout: Option<Duration>,
}

#[derive(Default)]
pub(super) struct Inner {
    /// Each job by its full name.
    pub jobs: BTreeMap<String, Job>,
    /// The jobs run without overrides alone ([`super::Runs::invoked_job`]).
    pub invoked: BTreeSet<String>,
    /// In the order they were created.
    pub executions: Vec<Execution>,
    /// The next run request to hold, of any job or of this one.
    pub pause: Option<(Pause, Option<String>)>,
    /// The answer of the next requests, and how many of them.
    pub fail: Option<(StatusCode, u32)>,
    /// The last run request lost before its execution was created: its job,
    /// arguments and environment.
    pub lost: Option<Lost>,
    pub page: Option<usize>,
    /// What happens to a job right before its next run ([`super::Runs::before_run`]).
    pub before: Option<(String, Change)>,
    /// Counts what was made, so that no `uid`, `etag` or name repeats.
    pub made: u64,
    /// Times what is made and ended (else the system's clock).
    pub clock: Option<Arc<dyn Clock>>,
}

pub(super) struct Job {
    pub uid: String,
    pub labels: BTreeMap<String, String>,
    pub creator: String,
    pub created: String,
    pub etag: String,
    /// Moved by a change of its template ([`super::Runs::change`]).
    pub generation: u64,
    pub tasks: usize,
    pub timeout: u64,
    /// The name and `createTime` of the last execution made of it, and how
    /// many were.
    pub latest: Option<(String, String)>,
    pub runs: u64,
}

pub(super) struct Execution {
    /// The job's full name.
    pub job: String,
    pub ran: Ran,
    pub uid: String,
    pub created: String,
    /// Each task's end, `None` while it runs.
    pub tasks: Vec<Option<End>>,
    /// When the last task ended.
    pub ended: Option<String>,
    /// Cancelled by `jobs.executions.cancel` ([`Execution::cancel`]).
    pub cancelled: bool,
    /// Deleted ([`super::Runs::delete`]): unknown to the API.
    pub deleted: bool,
}

/// A `uid` as Cloud Run gives one: a UUID4.
fn uid(n: u64) -> String {
    format!("{n:08x}-0000-4000-8000-{n:012x}")
}

impl Job {
    pub fn new(
        made: &mut u64,
        labels: BTreeMap<String, String>,
        creator: &str,
        at: Duration,
        tasks: usize,
    ) -> Self {
        *made += 1;
        Self {
            uid: uid(*made),
            labels,
            creator: creator.into(),
            created: rfc3339(at),
            etag: format!("\"j{made}\""),
            generation: 1,
            tasks,
            timeout: 600,
            latest: None,
            runs: 0,
        }
    }

    pub fn resource(&self, name: &str) -> Value {
        let mut body = json!({"name": name, "uid": self.uid, "labels": self.labels,
            "creator": self.creator, "createTime": self.created, "etag": self.etag,
            "generation": self.generation.to_string(), "template": {"taskCount": self.tasks}});
        if let Some((execution, at)) = &self.latest {
            body["latestCreatedExecution"] = json!({"name": execution, "createTime": at});
            body["executionCount"] = json!(self.runs);
        }
        body
    }
}

impl Inner {
    /// The time on the double's clock.
    pub fn now(&self) -> Duration {
        self.clock
            .as_ref()
            .map_or_else(|| SystemClock.now(), |c| c.now())
    }

    /// The execution `name`.
    pub fn execution(&mut self, name: &str) -> &mut Execution {
        let execution = self.executions.iter_mut().find(|e| e.ran.name == name);
        execution.unwrap_or_else(|| panic!("no execution {name}"))
    }

    /// A new execution of `job`, named as Cloud Run names them: the job's
    /// name, `-`, five lowercase letters or digits. It leaves its trace on
    /// the job: its latest execution and a new `etag`, nothing else.
    pub fn create(
        &mut self,
        job: &str,
        args: Vec<String>,
        env: BTreeMap<String, String>,
        timeout: Option<Duration>,
    ) -> Ran {
        self.made += 1;
        // An odd constant: a bijection, so no two executions share a suffix
        // within 36^5 of them.
        let mut n = self.made.wrapping_mul(0x9E37_79B9_7F4A_7C15) % 36u64.pow(5);
        let mut suffix = String::new();
        for _ in 0..5 {
            suffix.push(char::from_digit(u32::try_from(n % 36).unwrap_or(0), 36).unwrap_or('0'));
            n /= 36;
        }
        let short = job.rsplit('/').next().unwrap_or(job);
        let ran = Ran {
            name: format!("{short}-{suffix}"),
            timeout: timeout.unwrap_or_else(|| {
                Duration::from_secs(self.jobs.get(job).map_or(600, |j| j.timeout))
            }),
            job: job.into(),
            args,
            env,
        };
        let created = rfc3339(self.now());
        let mut tasks = 1;
        if let Some(job) = self.jobs.get_mut(job) {
            tasks = job.tasks;
            job.etag = format!("\"j{}\"", self.made);
            job.latest = Some((ran.name.clone(), created.clone()));
            job.runs += 1;
        }
        self.executions.push(Execution {
            job: job.into(),
            ran: ran.clone(),
            uid: uid(self.made),
            created,
            tasks: vec![None; tasks],
            ended: None,
            cancelled: false,
            deleted: false,
        });
        ran
    }
}

impl Execution {
    pub fn end_task(&mut self, index: usize, end: End, now: Duration) {
        let task = self.tasks.get_mut(index);
        *task.unwrap_or_else(|| panic!("no task {index}")) = Some(end);
        if self.ended.is_none() && self.tasks.iter().all(Option::is_some) {
            self.ended = Some(rfc3339(now));
        }
    }

    pub fn end_running(&mut self, end: End, now: Duration) {
        let running: Vec<_> = (0..self.tasks.len())
            .filter(|i| self.tasks[*i].is_none())
            .collect();
        for index in running {
            self.end_task(index, end, now);
        }
    }

    /// Cancelled, as `jobs.executions.cancel` does: its running tasks end
    /// cancelled, and once it completed its `Completed` condition says so
    /// (`executionReason: CANCELLED`), whatever its tasks' counts.
    pub fn cancel(&mut self, now: Duration) {
        self.cancelled = true;
        self.end_running(End::Cancelled, now);
    }

    /// Its resource.
    pub fn resource(&self) -> Value {
        let short = self.job.rsplit('/').next().unwrap_or(&self.job);
        let env: Vec<Value> = (self.ran.env.iter())
            .map(|(name, value)| json!({"name": name, "value": value}))
            .collect();
        let mut container = json!({"args": self.ran.args});
        if !env.is_empty() {
            container["env"] = json!(env);
        }
        let name = format!("{}/executions/{}", self.job, self.ran.name);
        let mut body = json!({
            "name": name,
            "uid": self.uid,
            "job": short,
            "createTime": self.created,
            "startTime": self.created,
            "taskCount": self.tasks.len(),
            "template": {"containers": [container], "timeout": format!("{}.{:03}s", self.ran.timeout.as_secs(), self.ran.timeout.subsec_millis())},
            "logUri": format!("https://console.cloud.google.com/logs/viewer?execution={}", self.ran.name),
        });
        let mut counts = BTreeMap::<&str, usize>::new();
        for task in &self.tasks {
            let count = match task {
                None => "runningCount",
                Some(End::Succeeded) => "succeededCount",
                Some(End::Failed | End::Exited(_)) => "failedCount",
                Some(End::Cancelled) => "cancelledCount",
            };
            *counts.entry(count).or_default() += 1;
        }
        for (count, n) in counts {
            body[count] = json!(n);
        }
        if let Some(at) = &self.ended {
            body["completionTime"] = json!(at);
            if self.cancelled {
                body["conditions"] = json!([{"type": "Completed", "state": "CONDITION_FAILED",
                    "executionReason": "CANCELLED", "lastTransitionTime": at}]);
            }
        }
        body
    }

    /// Its tasks' resources.
    pub fn task_resources(&self) -> Vec<Value> {
        let tasks = self.tasks.iter().enumerate().map(|(index, end)| {
            let name = format!(
                "{}/executions/{}/tasks/{}-{index}",
                self.job, self.ran.name, self.ran.name
            );
            let mut task = json!({"name": name, "job": self.job, "execution": self.ran.name});
            if index > 0 {
                task["index"] = json!(index);
            }
            let result = match end {
                None => return task,
                Some(End::Succeeded) => json!({"status": {}}),
                Some(End::Failed) => json!({"status": {"code": 4,
                    "message": "The configured timeout was reached."}}),
                Some(End::Exited(code)) => json!({"status": {"code": 2,
                    "message": format!("Task failed with exit code {code}.")}, "exitCode": code}),
                Some(End::Cancelled) => json!({"status": {"code": 1, "message": "Cancelled."}}),
            };
            task["lastAttemptResult"] = result;
            task
        });
        tasks.collect()
    }
}
