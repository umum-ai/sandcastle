//! A job execution's output, read from Cloud Logging (`entries:list`, API
//! v2) through the instance's log view, the only logs the converge identity
//! reads: the entries of `resource.type="cloud_run_job"` of the job
//! (`resource.labels.job_name`) and the execution
//! (`labels."run.googleapis.com/execution_name"`), oldest first, every page
//! followed (a page may be empty and still name a next one while Cloud
//! Logging searches). An entry is its `textPayload`, or its `jsonPayload`
//! as one line of JSON.
//!
//! Lines may arrive after the execution's end. A succeeded execution is read
//! once; a failed or cancelled one is read again every [`REREAD`] until two
//! reads [`SETTLE`] apart give the same entries, at most [`SETTLE_MAX`] after
//! its end (its `completionTime`), on the clock: no read after that. The output kept ends with a line naming the
//! execution's `logUri`, where lines that arrived later are found.

use std::fmt::Write as _;

use reqwest::Method;
use sandcastle_core::staging::parse_rfc3339;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{CloudRunJobs, Execution, REREAD, SETTLE, SETTLE_MAX};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entries {
    #[serde(default)]
    entries: Vec<Value>,
    next_page_token: Option<String>,
}

/// An entry's line.
fn line(entry: &Value) -> String {
    match (&entry["textPayload"], &entry["jsonPayload"]) {
        (Value::String(text), _) => text.trim_end_matches('\n').to_owned(),
        (_, Value::Null) => String::new(),
        (_, json) => json.to_string(),
    }
}

impl CloudRunJobs {
    /// Every line Cloud Logging holds now of `execution` of `job`.
    async fn entries(&self, job: &str, execution: &Execution) -> anyhow::Result<Vec<String>> {
        let mut filter = format!(
            "resource.type=\"cloud_run_job\" AND resource.labels.job_name=\"{job}\" AND labels.\"run.googleapis.com/execution_name\"=\"{}\"",
            execution.id()
        );
        if let Some(created) = &execution.create_time {
            let _ = write!(filter, " AND timestamp>=\"{created}\"");
        }
        let url = format!("{}/v2/entries:list", self.logging);
        let mut body = json!({
            "resourceNames": [self.view],
            "filter": filter,
            "orderBy": "timestamp asc",
            "pageSize": 1000,
        });
        let mut lines = Vec::new();
        loop {
            let page: Entries = self.call(Method::POST, &url, Some(&body)).await?;
            lines.extend(page.entries.iter().map(line));
            match page.next_page_token.filter(|t| !t.is_empty()) {
                Some(token) => body["pageToken"] = json!(token),
                None => return Ok(lines),
            }
        }
    }

    /// The output kept of the completed `execution` of `job`, read again
    /// while it may still grow when it `failed`.
    pub(super) async fn output(
        &self,
        job: &str,
        execution: &Execution,
        failed: bool,
    ) -> anyhow::Result<String> {
        // The window counts from the execution's end as Cloud Run stamped
        // it, not from when it was seen to end.
        let completed = execution.completion_time.as_deref().and_then(parse_rfc3339);
        let deadline = completed.unwrap_or_else(|| self.clock.now()) + SETTLE_MAX;
        let mut reads = vec![(self.clock.now(), self.entries(job, execution).await?)];
        while failed && self.clock.now() < deadline {
            self.clock
                .sleep(REREAD.min(deadline.saturating_sub(self.clock.now())))
                .await;
            let now = self.clock.now();
            if now > deadline {
                // A wake late past the window reads nothing more.
                break;
            }
            let lines = self.entries(job, execution).await?;
            let before = reads.iter().rev().find(|(at, _)| *at + SETTLE <= now);
            let settled = before.is_some_and(|(_, earlier)| *earlier == lines);
            reads.push((now, lines));
            if settled {
                break;
            }
        }
        let (_, lines) = reads.pop().expect("one read at least");
        let mut output = String::new();
        for line in lines {
            let _ = writeln!(output, "{line}");
        }
        let _ = writeln!(
            output,
            "The whole output of the execution {}, with lines that arrived later: {}",
            execution.id(),
            execution.log_uri
        );
        Ok(output)
    }
}
