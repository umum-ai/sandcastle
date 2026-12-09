//! The publisher of a repository's drift ([`super::drift`]): its one drift
//! issue, opened once, pinned and edited in place, and the status of each
//! commit a hand merge put on a base.
//!
//! One process writes at a time (a claim on the record, taken over from a
//! dead one), and the body is rendered from the record, so a body GitHub
//! shows never loses an entry. A body is recorded before it is sent, so a
//! write whose answer was lost is settled by a later pass whatever was found
//! meanwhile. Such a write may land late: no other is sent before
//! [`POST_GRACE`] has passed since it began, as for a reply. The issue
//! carries a mark of its own: when the answer lost was its creation's, each
//! pass looks for it by the mark among the issues the App opened. A pin
//! GitHub refuses is asked again by each later pass.

use std::{fmt::Write as _, time::Duration};

use crate::{
    ops::{OpError, Ops},
    providers::{CommitStatus, Refused},
    replies::POST_GRACE,
};

use super::{
    drift::{Drift, DriftState, HandMerge, ROOT_DRIFT, drift_read, update},
    event::unavailable,
};

/// The context of the status on a commit a hand merge put on a base.
pub const DRIFT_CONTEXT: &str = "sandcastle/roots";

/// The mark of the drift issue, its body's first line.
pub const DRIFT_MARK: &str = "<!-- sandcastle: drift of the long-lived roots -->";

const TITLE: &str = "Sandcastle: drift of the long-lived roots";

/// The most entries of resolved hand merges the body keeps, the latest.
const RESOLVED: usize = 20;

/// GitHub takes a status's description of at most 140 characters.
const DESCRIPTION: usize = 140;

impl Ops {
    /// Publishes each repository's drift to GitHub, as far as GitHub does
    /// not show it yet: a line per thing written. A repository that fails
    /// is told on stderr and left to a later pass.
    ///
    /// # Errors
    ///
    /// When the Store fails to list the records.
    pub(crate) async fn publish_drift(&self, done: &mut Vec<String>) -> Result<(), OpError> {
        if !self.runs_roots() {
            return Ok(());
        }
        for key in self.store.list(ROOT_DRIFT)? {
            let repo = key[ROOT_DRIFT.len()..].replacen('.', "/", 1);
            if let Err(e) = self.publish_drift_of(&repo, done).await {
                eprintln!("the drift of the roots of {repo}: {e}");
            }
        }
        Ok(())
    }

    async fn publish_drift_of(&self, repo: &str, done: &mut Vec<String>) -> Result<(), OpError> {
        let (_, drift) = drift_read(&*self.store, repo)?;
        if !self.owes(&drift) {
            return Ok(());
        }
        if self.publishing(&drift).await {
            return Ok(());
        }
        let before = drift.publisher.clone();
        let claimed = update(&*self.store, repo, |d| {
            if d.publisher == before {
                d.publisher = Some(self.me.clone());
            }
        })?;
        if claimed.publisher.as_deref() != Some(self.me.as_str()) {
            return Ok(());
        }
        let _claim = Publishing { ops: self, repo };
        // a status is owed whatever the issue's writes do
        let issue = self.write_issue(repo, done).await;
        let statuses = self.write_statuses(repo, done).await;
        issue.and(statuses)
    }

    /// Whether a live process writes `drift` to GitHub now.
    pub(super) async fn publishing(&self, drift: &Drift) -> bool {
        let Some(holder) = &drift.publisher else {
            return false;
        };
        *holder == self.me || !matches!(self.executor.alive(holder).await, Ok(false))
    }

    /// Whether GitHub does not show `drift` yet.
    fn owes(&self, drift: &Drift) -> bool {
        let issue = reported(drift)
            && (drift.issue.is_none() || !drift.pinned || drift.bodies != [self.drift_body(drift)]);
        let status =
            |(pr, m): (&String, &HandMerge)| m.status != Some(shown(&self.status(drift, pr, m)));
        issue || drift.merges.iter().any(status)
    }

    /// Opens, edits and pins the issue, as far as each is owed.
    async fn write_issue(&self, repo: &str, done: &mut Vec<String>) -> Result<(), OpError> {
        let (_, drift) = drift_read(&*self.store, repo)?;
        if !reported(&drift) {
            return Ok(());
        }
        let body = self.drift_body(&drift);
        let number = match drift.issue {
            Some(number) => number,
            None => match self.find_or_open(repo, &drift, &body, done).await? {
                Some(number) => number,
                None => return Ok(()),
            },
        };
        let (_, drift) = drift_read(&*self.store, repo)?;
        if drift.bodies != [body.as_str()] && !self.may_land(drift.writing) {
            self.sending(repo, &body)?;
            let what = format!("the drift issue {repo}#{number}");
            let edited = self.bounded(&what, self.github.edit_issue(repo, number, &body));
            if !edited
                .await
                .map_err(|e| self.unsent(repo, &e, |d| d.writing = None))?
            {
                // deleted, or hidden from the App for now: a later pass looks
                // for it by its mark, then opens another
                update(&*self.store, repo, |d| {
                    (d.issue, d.pinned, d.writing) = (None, false, None);
                })?;
                return Err(unavailable(format!("{what}: it is gone")));
            }
            update(&*self.store, repo, |d| {
                (d.bodies, d.writing) = (vec![body.clone()], None);
            })?;
            done.push(format!("{repo}: edited its drift issue #{number}"));
        }
        let (_, drift) = drift_read(&*self.store, repo)?;
        if !drift.pinned {
            let what = format!("the pin of the drift issue {repo}#{number}");
            let pinned = self.bounded(&what, self.github.pin_issue(repo, number));
            if pinned.await.map_err(|e| unavailable(format!("{e:#}")))? {
                update(&*self.store, repo, |d| d.pinned = true)?;
                done.push(format!("{repo}: pinned its drift issue #{number}"));
            }
        }
        Ok(())
    }

    /// The number of the issue, none recorded: the one a creation whose
    /// answer was lost opened, else one opened now with `body`. None while
    /// such a creation may still land, and when it did not and nothing is
    /// left to report.
    async fn find_or_open(
        &self,
        repo: &str,
        drift: &Drift,
        body: &str,
        done: &mut Vec<String>,
    ) -> Result<Option<u64>, OpError> {
        let what = format!("the issues of {repo}");
        let listed = self.bounded(&what, self.github.issues(repo)).await;
        let listed = listed.map_err(|e| unavailable(format!("{e:#}")))?;
        let bot = self.comments.as_ref().map(|c| c.login());
        let found = (listed.into_iter())
            .filter(|i| i.body.starts_with(DRIFT_MARK) && bot.is_none_or(|b| b == i.login))
            .min_by_key(|i| i.number);
        let (number, shown) = if let Some(found) = found {
            (found.number, found.body)
        } else if self.may_land(drift.writing) {
            return Ok(None);
        } else if !found_drift(drift) {
            update(&*self.store, repo, |d| {
                (d.bodies, d.writing) = (Vec::new(), None);
            })?;
            return Ok(None);
        } else {
            self.sending(repo, body)?;
            let what = format!("the drift issue of {repo}");
            let opened = self.bounded(&what, self.github.open_issue(repo, TITLE, body));
            let opened = opened.await;
            let opened = opened.map_err(|e| self.unsent(repo, &e, |d| d.writing = None))?;
            done.push(format!("{repo}: opened its drift issue #{opened}"));
            (opened, body.to_owned())
        };
        update(&*self.store, repo, |d| {
            (d.issue, d.pinned) = (Some(number), false);
            (d.bodies, d.writing) = (vec![shown.clone()], None);
        })?;
        Ok(Some(number))
    }

    /// Whether a write that began at `writing`, its answer lost, may still
    /// land.
    fn may_land(&self, writing: Option<Duration>) -> bool {
        writing.is_some_and(|began| self.clock.now() < began + POST_GRACE)
    }

    /// Records `body` before it is sent: GitHub may show it from then on.
    fn sending(&self, repo: &str, body: &str) -> Result<(), OpError> {
        let now = self.clock.now();
        update(&*self.store, repo, |d| {
            d.writing = Some(now);
            if !d.bodies.iter().any(|b| b == body) {
                d.bodies.push(body.to_owned());
            }
        })?;
        Ok(())
    }

    /// The error of a write GitHub did not answer as made: a refusal says
    /// nothing was, so `settle` forgets that one began and the next pass
    /// may write at once.
    fn unsent(&self, repo: &str, e: &anyhow::Error, settle: impl Fn(&mut Drift)) -> OpError {
        if e.downcast_ref::<Refused>().is_some()
            && let Err(e) = update(&*self.store, repo, settle)
        {
            return e.into();
        }
        unavailable(format!("{e:#}"))
    }

    /// Sets the status of each hand merge's commit that GitHub does not
    /// show yet.
    async fn write_statuses(&self, repo: &str, done: &mut Vec<String>) -> Result<(), OpError> {
        let (_, drift) = drift_read(&*self.store, repo)?;
        for (pr, merge) in &drift.merges {
            let status = self.status(&drift, pr, merge);
            if merge.status == Some(shown(&status)) {
                continue;
            }
            let what = format!("the status of {} of {repo}", merge.commit);
            let set = self.bounded(&what, self.github.combined_status(repo, &merge.commit));
            let set = set.await.map_err(|e| unavailable(format!("{e:#}")))?;
            // an earlier write whose answer was lost is not made again
            if !set.statuses.contains(&status) {
                if self.may_land(merge.writing) {
                    // it would hide one set now
                    continue;
                }
                let writing = |d: &mut Drift, at: Option<Duration>| {
                    if let Some(m) = d.merges.get_mut(pr) {
                        m.writing = at;
                    }
                };
                let now = self.clock.now();
                update(&*self.store, repo, |d| writing(d, Some(now)))?;
                let set = self.github.set_status(repo, &merge.commit, &status);
                let set = self.bounded(&what, set).await;
                set.map_err(|e| self.unsent(repo, &e, |d| writing(d, None)))?;
                done.push(format!("{pr}: {what}: {}", status.state));
            }
            update(&*self.store, repo, |d| {
                if let Some(m) = d.merges.get_mut(pr) {
                    (m.status, m.writing) = (Some(shown(&status)), None);
                }
            })?;
        }
        Ok(())
    }

    /// The status of the commit `merge` put on the base: failing while a
    /// root is not applied.
    fn status(&self, drift: &Drift, pr: &str, merge: &HandMerge) -> CommitStatus {
        let open = merge.open();
        let (state, text) = if open.is_empty() {
            ("success", format!("The roots of {pr} are applied"))
        } else {
            (
                "failure",
                format!("Merged before its roots were applied: {}", open.join(", ")),
            )
        };
        let cut = text.chars().count() > DESCRIPTION;
        let description = if cut {
            text.chars().take(DESCRIPTION - 1).chain(['…']).collect()
        } else {
            text
        };
        CommitStatus {
            state: state.into(),
            context: DRIFT_CONTEXT.into(),
            description,
            url: self.web(&drift.issue.map_or_else(
                || format!("{}/issues", drift.repo),
                |n| format!("{}/issues/{n}", drift.repo),
            )),
        }
    }

    /// `path` on GitHub's web (`github.web`, else `github.url`).
    pub(super) fn web(&self, path: &str) -> String {
        let github = &self.settings.github;
        let web = github.web.as_deref().unwrap_or(&github.url);
        format!("{}/{path}", web.trim_end_matches('/'))
    }

    /// The issue's body, from the record alone.
    fn drift_body(&self, drift: &Drift) -> String {
        let repo = &drift.repo;
        let mut text = format!(
            "{DRIFT_MARK}\n**Drift of the long-lived roots of `{repo}`**, as Sandcastle finds it; this issue \
             is edited in place.\n\n### Pull requests merged before their roots were applied\n\n"
        );
        let names = |roots: &[&str]| {
            let names: Vec<String> = roots.iter().map(|r| format!("`{r}`")).collect();
            names.join(", ")
        };
        let (resolved, open): (Vec<_>, Vec<_>) =
            (drift.merges.iter()).partition(|(_, m)| m.open().is_empty());
        for (pr, m) in &open {
            let _ = writeln!(
                text,
                "- **not applied**: {} of {pr}, merged at {} ({}): an approver's approval and apply on that \
                 pull request resolves it.",
                names(&m.open()),
                m.commit,
                m.at
            );
        }
        let mut resolved = resolved;
        resolved.sort_by(|a, b| b.1.at.cmp(&a.1.at));
        for (pr, m) in resolved.iter().take(RESOLVED) {
            let roots: Vec<&str> = m.roots.keys().map(String::as_str).collect();
            let _ = writeln!(
                text,
                "- **resolved**: {} of {pr}, merged at {} ({}), applied since.",
                names(&roots),
                m.commit,
                m.at
            );
        }
        if drift.merges.is_empty() {
            text += "None.\n";
        }
        text += "\n### The daily drift plan\n\n";
        if drift.plans.is_empty() {
            text += "No root was planned yet.\n";
        }
        for (root, f) in &drift.plans {
            let link = format!(
                "{}/v1/drift-plans/{}/{root}",
                self.settings.public_url.trim_end_matches('/'),
                f.run
            );
            let on = format!("{} on {}", f.day, f.commit);
            let _ = match f.state {
                DriftState::Clear => writeln!(text, "- `{root}`: clear since {on}."),
                DriftState::Drifted => writeln!(
                    text,
                    "- `{root}`: **drifted** since {on}: its [plan]({link}) shows changes."
                ),
                DriftState::Failed => writeln!(
                    text,
                    "- `{root}`: **plan failed** since {on}: its [output]({link})."
                ),
                DriftState::Skipped => writeln!(
                    text,
                    "- `{root}`: not planned since {}: {} holds it.",
                    f.day,
                    f.held.as_deref().unwrap_or("a pull request")
                ),
            };
        }
        text += "\nA plan's output is read with an access token of this Sandcastle, by an account of its \
                 config's `allow` (`sandcastle drift-plan <run> <root>`).\n";
        text
    }
}

/// Whether there is something to report: an issue is opened only then.
fn found_drift(drift: &Drift) -> bool {
    let found = |f: &super::drift::Found| f.state != DriftState::Clear;
    !drift.merges.is_empty() || drift.plans.values().any(found)
}

/// Whether the issue is there, may be, or is to be opened.
fn reported(drift: &Drift) -> bool {
    drift.issue.is_some() || !drift.bodies.is_empty() || found_drift(drift)
}

/// A status as its hand merge records it set.
fn shown(status: &CommitStatus) -> String {
    format!("{}: {} ({})", status.state, status.description, status.url)
}

/// A pass's claim of a repository's publication, released when dropped.
struct Publishing<'a> {
    ops: &'a Ops,
    repo: &'a str,
}

impl Drop for Publishing<'_> {
    fn drop(&mut self) {
        let released = update(&*self.ops.store, self.repo, |d| {
            if d.publisher.as_ref() == Some(&self.ops.me) {
                d.publisher = None;
            }
        });
        if let Err(e) = released {
            eprintln!("the drift issue of {}: its claim's release: {e}", self.repo);
        }
    }
}
