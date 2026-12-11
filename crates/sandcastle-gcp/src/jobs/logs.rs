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
//! its end (its `completionTime`), on the clock: after that only the first
//! read of an end seen late, and no repeat after a fault. The output kept
//! ends with a line naming the execution's `logUri`, where lines that arrived
//! later are found.
//!
//! A page of a succeeded execution's output that cannot be read fails the
//! migration. A failed one's ends the reading: the output keeps the lines read
//! until then and says what was not read, and the failure stays the
//! migration's own.

use std::{fmt::Write as _, time::Duration};

use sandcastle_core::{
    again::{read, read_until},
    staging::parse_rfc3339,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{CloudRunJobs, Execution, REREAD, SETTLE, SETTLE_MAX, parsed};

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

/// `lines` and the line naming where the whole output of `execution` is.
fn kept(lines: &[String], execution: &Execution) -> String {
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
    output
}

impl CloudRunJobs {
    /// Adds to `lines` every line Cloud Logging holds now of `execution` of
    /// `job`, each page a read of its own, none repeated past `end`.
    async fn entries(
        &self,
        job: &str,
        execution: &Execution,
        end: Option<Duration>,
        lines: &mut Vec<String>,
    ) -> anyhow::Result<()> {
        let mut filter = format!(
            "resource.type=\"cloud_run_job\" AND resource.labels.job_name=\"{job}\" AND labels.\"run.googleapis.com/execution_name\"=\"{}\"",
            execution.id()
        );
        if let Some(created) = &execution.create_time {
            let _ = write!(filter, " AND timestamp>=\"{created}\"");
        }
        let what = format!("reading the output of the execution {}", execution.id());
        let url = format!("{}/v2/entries:list", self.logging);
        let mut body = json!({
            "resourceNames": [self.view],
            "filter": filter,
            "orderBy": "timestamp asc",
            "pageSize": 1000,
        });
        loop {
            let page = || async { parsed::<Entries>(&url, &self.ask(&url, Some(&body)).await?) };
            let page = match end {
                Some(end) => read_until(&what, end, page).await?,
                None => read(&what, page).await?,
            };
            lines.extend(page.entries.iter().map(line));
            match page.next_page_token.filter(|t| !t.is_empty()) {
                Some(token) => body["pageToken"] = json!(token),
                None => return Ok(()),
            }
        }
    }

    /// The output of the succeeded `execution` of `job`.
    pub(super) async fn output(&self, job: &str, execution: &Execution) -> anyhow::Result<String> {
        let mut lines = Vec::new();
        self.entries(job, execution, None, &mut lines).await?;
        Ok(kept(&lines, execution))
    }

    /// The output kept of the failed `execution` of `job`, read again while
    /// it may still grow; what of it could not be read is said in it, and
    /// `unread` too.
    pub(super) async fn failed_output(
        &self,
        job: &str,
        execution: &Execution,
        unread: Option<String>,
    ) -> String {
        // The window counts from the execution's end as Cloud Run stamped
        // it, not from when it was seen to end.
        let completed = execution.completion_time.as_deref().and_then(parse_rfc3339);
        let deadline = completed.unwrap_or_else(|| self.clock.now()) + SETTLE_MAX;
        // each whole reading: when it ended, and its lines
        let mut reads: Vec<(Duration, Vec<String>)> = Vec::new();
        let mut notes: Vec<String> = unread.into_iter().collect();
        loop {
            let (now, mut lines) = (self.clock.now(), Vec::new());
            let read = self.entries(job, execution, Some(deadline), &mut lines);
            if let Err(e) = read.await {
                let most = reads.pop().map_or_else(Vec::new, |(_, lines)| lines);
                let lines = if lines.len() > most.len() {
                    lines
                } else {
                    most
                };
                notes.push(if lines.is_empty() {
                    format!("None of its output could be read: {e:#}")
                } else {
                    format!("Not all of its output could be read: {e:#}")
                });
                reads.push((now, lines));
                break;
            }
            let before = reads.iter().rev().find(|(at, _)| *at + SETTLE <= now);
            let settled = before.is_some_and(|(_, earlier)| *earlier == lines);
            reads.push((self.clock.now(), lines));
            if settled || self.clock.now() >= deadline {
                break;
            }
            let wait = REREAD.min(deadline.saturating_sub(self.clock.now()));
            self.clock.sleep(wait).await;
            if self.clock.now() > deadline {
                // A wake late past the window reads nothing more.
                break;
            }
        }
        let (_, mut lines) = reads.pop().unwrap_or_default();
        lines.extend(notes);
        kept(&lines, execution)
    }
}
