//! The migrations and probes of a run after its apply.

use std::fmt::Write as _;

use crate::{
    faults::during,
    logs,
    providers::{Exit, Probe},
    staging::rfc3339,
};

use super::{
    POLL, PROBE_ATTEMPT,
    converge::{Kept, ProbeFailed},
    run::Run,
};

impl Run<'_> {
    pub(super) async fn migrate(&self, job: &str) -> anyhow::Result<()> {
        let run = during!(
            self.c.faults,
            "mid-migration",
            self.c.jobs.run(self.name(), job)
        );
        let run = run.await?;
        let message = match run.exit {
            Exit::Code(0) => {
                self.keep(&run.output)?;
                return Ok(());
            }
            Exit::Code(code) => format!("migration job {job} exited with code {code}"),
            Exit::Signal => format!("migration job {job} was ended by a signal"),
            Exit::NoCode => format!("migration job {job} failed with no exit code"),
            Exit::Cancelled => format!("migration job {job} was cancelled"),
        };
        Err(Kept {
            message,
            link: self.keep_failed("migrate", &run.output),
            output: run.output,
        }
        .into())
    }

    pub(super) async fn probe_all(&self, probes: &[Probe]) -> anyhow::Result<()> {
        for probe in probes {
            self.probe(probe).await?;
        }
        Ok(())
    }

    /// Tries the probe until its condition holds or its timeout passes. Each
    /// attempt is bounded on the clock too, so a pending request cannot carry
    /// the probe past its deadline. Every attempt is kept as the probe's
    /// output.
    async fn probe(&self, probe: &Probe) -> anyhow::Result<()> {
        let clock = &self.c.clock;
        let deadline = clock.now() + probe.timeout;
        let mut attempts = String::new();
        loop {
            let at = rfc3339(clock.now());
            let bound = PROBE_ATTEMPT.min(deadline.saturating_sub(clock.now()));
            let attempt = tokio::select! {
                biased;
                () = clock.sleep(bound) => None,
                answer = self.c.prober.get(&probe.url) => Some(answer),
            };
            let (last, body) = match attempt {
                None => (
                    format!("no answer within {}s", bound.as_secs()),
                    String::new(),
                ),
                Some(Ok(r)) if !probe.status.contains(&r.status) => {
                    (format!("status {}", r.status), r.body)
                }
                Some(Ok(r)) => match &probe.contains {
                    Some(needle) if !r.body.contains(needle.as_str()) => (
                        format!("status {}, body without {needle:?}", r.status),
                        r.body,
                    ),
                    // an answer that arrives at or after the deadline is too late
                    _ if clock.now() < deadline => {
                        let _ = writeln!(
                            attempts,
                            "{at} GET {}: status {}\n{}",
                            probe.url, r.status, r.body
                        );
                        self.keep(&attempts)?;
                        return Ok(());
                    }
                    _ => (
                        format!("status {}, a matching answer after the deadline", r.status),
                        r.body,
                    ),
                },
                Some(Err(e)) => (format!("{e:#}"), String::new()),
            };
            let _ = writeln!(attempts, "{at} GET {}: {last}", probe.url);
            if !body.is_empty() {
                attempts.push_str(&body);
                attempts.push('\n');
            }
            let now = clock.now();
            if now < deadline {
                clock.sleep(POLL.min(deadline.saturating_sub(now))).await;
            }
            // at the deadline the last attempt's failure stands: no new attempt could still count
            if clock.now() >= deadline {
                let message = format!(
                    "{} did not answer {:?}{} within {}s; last: {last}",
                    probe.url,
                    probe.status,
                    probe
                        .contains
                        .as_ref()
                        .map_or(String::new(), |c| format!(" containing {c:?}")),
                    probe.timeout.as_secs()
                );
                let excerpt = logs::probe_excerpt(&format!("GET {}\n{last}", probe.url), &body);
                return Err(ProbeFailed {
                    message,
                    excerpt,
                    attempts,
                }
                .into());
            }
        }
    }
}
