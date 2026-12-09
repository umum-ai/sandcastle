//! The drift of a repository's long-lived roots (PRD §14): the PRs merged
//! by hand before their roots were applied, and what the daily drift plan
//! found of each root.
//!
//! Both reporters write the one record of the repository,
//! `root-drift/<owner>.<repo>`, each write conditional on the generation
//! read, so overlapping reports keep every entry; one publisher
//! ([`super::drift_issue`]) renders the repository's drift issue and the
//! commits' statuses from it. Nothing is recorded on Google Cloud, where no
//! root runs.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use serde::{Deserialize, Serialize};

use crate::{
    basis::Basis,
    ops::{OpError, Ops},
    providers::PullRevision,
    staging::rfc3339,
    store::{Store, StoreError},
};

use super::{ApplyState, RootPr, drift_output::links, read};

pub const ROOT_DRIFT: &str = "root-drift/";

/// What Sandcastle reports of one repository's roots.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Drift {
    /// `owner/name`.
    pub repo: String,
    /// The PRs merged by hand before their roots were applied, by PR
    /// (`owner/repo#N`).
    pub merges: BTreeMap<String, HandMerge>,
    /// What the last drift plans found, by root.
    pub plans: BTreeMap<String, Found>,
    /// The repository's drift issue, once opened, and whether GitHub pinned
    /// it.
    pub issue: Option<u64>,
    pub pinned: bool,
    /// The bodies GitHub may show: the one last known there, and each sent
    /// since whose answer did not come (the write may have landed). Some and
    /// no `issue`: one may have been opened.
    pub bodies: Vec<String>,
    /// When the issue's creation or edit began, on the injected clock, while
    /// its outcome is unknown: it may land until
    /// [`crate::replies::POST_GRACE`] after.
    pub writing: Option<Duration>,
    /// The outputs of drift plans the issue links no more, by key, each
    /// with when GitHub answered the write that removed its last link.
    #[serde(default)]
    pub unlinked: BTreeMap<String, Duration>,
    /// The process writing to GitHub, while one is: the others leave it to
    /// it while it lives.
    pub publisher: Option<String>,
}

impl Drift {
    /// GitHub answered at `now` that its issue shows `body` alone (none: it
    /// has no issue): the outputs linked by the bodies before it and not by
    /// it are linked no more from now on.
    pub(super) fn shows(&mut self, body: Option<&str>, now: Duration) {
        let before = std::mem::replace(
            &mut self.bodies,
            body.map(str::to_owned).into_iter().collect(),
        );
        (self.unlinked).extend(before.iter().flat_map(|b| links(b)).map(|key| (key, now)));
        for key in body.into_iter().flat_map(links) {
            self.unlinked.remove(&key);
        }
        self.writing = None;
    }
}

/// A PR merged by someone other than Sandcastle while a root it selects was
/// not applied.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandMerge {
    /// The commit that merge put on the base, whose status is set.
    pub commit: String,
    pub at: String,
    /// The roots not applied then, each with whether it was since.
    pub roots: BTreeMap<String, bool>,
    /// The status last set on the commit, as rendered
    /// ([`super::drift_issue`]); none before the first.
    pub status: Option<String>,
    /// When a write of the status began, while its outcome is unknown, as
    /// [`Drift::writing`].
    pub writing: Option<Duration>,
}

impl HandMerge {
    /// The roots still not applied.
    #[must_use]
    pub fn open(&self) -> Vec<&str> {
        let open = self.roots.iter().filter(|(_, applied)| !**applied);
        open.map(|(root, _)| root.as_str()).collect()
    }
}

/// What a drift plan found of a root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Found {
    pub state: DriftState,
    /// The day of the plan that first found it so (`YYYY-MM-DD`), the
    /// commit it planned and its run; a plan that finds the same changes
    /// nothing here.
    pub day: String,
    pub commit: String,
    pub run: String,
    /// The PR holding it, for a root skipped.
    pub held: Option<String>,
    /// The digest of its output, its lines in no order.
    pub digest: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriftState {
    Clear,
    Drifted,
    Failed,
    /// A PR held it: not planned.
    Skipped,
}

fn key(repo: &str) -> String {
    format!("{ROOT_DRIFT}{}", repo.replacen('/', ".", 1))
}

/// The drift recorded of `repo`'s roots and its generation (0: none).
///
/// # Errors
///
/// When the Store fails or the record does not parse.
pub fn drift_read(store: &dyn Store, repo: &str) -> Result<(u64, Drift), StoreError> {
    let key = key(repo);
    let Some(record) = store.get(&key)? else {
        let repo = repo.to_owned();
        return Ok((
            0,
            Drift {
                repo,
                ..Drift::default()
            },
        ));
    };
    let drift =
        serde_json::from_slice(&record.value).map_err(|e| StoreError::Io(format!("{key}: {e}")))?;
    Ok((record.generation, drift))
}

/// Changes `repo`'s record by `change`, taken again on a record another
/// write changed first: the record as written. Nothing is written when
/// `change` changes nothing.
pub(super) fn update(
    store: &dyn Store,
    repo: &str,
    change: impl Fn(&mut Drift),
) -> Result<Drift, StoreError> {
    loop {
        let (generation, old) = drift_read(store, repo)?;
        let mut drift = old.clone();
        change(&mut drift);
        if drift == old {
            return Ok(drift);
        }
        let value = serde_json::to_vec(&drift).expect("a record serializes");
        match store.put(&key(repo), &value, generation) {
            Ok(_) => return Ok(drift),
            Err(StoreError::Conflict(_)) => {}
            Err(e) => return Err(e),
        }
    }
}

/// Whether the root `name` is applied by `pr`'s current approval.
fn applied(pr: &RootPr, name: &str) -> bool {
    let current = (pr.approved.iter()).filter(|a| pr.approval.as_deref() == Some(a.id.as_str()));
    (current
        .flat_map(|a| &a.sets)
        .filter_map(|s| s.apply.as_ref()))
    .flat_map(|v| &v.roots)
    .any(|r| r.root == name && r.state == ApplyState::Applied)
}

impl Ops {
    /// Whether long-lived roots run on this instance's adapter: never on
    /// Google Cloud, where nothing of drift is recorded or published.
    pub(super) fn runs_roots(&self) -> bool {
        self.settings.cloud.gcp.is_none()
    }

    /// Records `basis` merged by hand at `revision`'s merge commit when a
    /// root of `selected` is not applied by its current approval (`old`, its
    /// record): Sandcastle itself merges a PR only once every one is. A PR
    /// recorded already stays as it is.
    pub(super) fn hand_merged(
        &self,
        basis: &Basis,
        old: Option<&RootPr>,
        selected: &[String],
        revision: &PullRevision,
    ) -> Result<(), OpError> {
        let Some(commit) = revision.merge_commit.as_ref().filter(|_| revision.merged) else {
            return Ok(());
        };
        let recorded = |pr: &RootPr| {
            let current =
                (pr.approved.iter()).any(|a| a.merged && pr.approval == Some(a.id.clone()));
            current || selected.iter().all(|r| applied(pr, r))
        };
        if !self.runs_roots() || selected.is_empty() || revision.fork || old.is_some_and(recorded) {
            return Ok(());
        }
        let entry = HandMerge {
            commit: commit.clone(),
            at: rfc3339(self.clock.now()),
            roots: (selected.iter())
                .filter(|r| !old.is_some_and(|pr| applied(pr, r)))
                .map(|r| (r.clone(), false))
                .collect(),
            status: None,
            writing: None,
        };
        let pr = format!("{}#{}", basis.repo, basis.number);
        update(&*self.store, &basis.repo, |drift| {
            drift
                .merges
                .entry(pr.clone())
                .or_insert_with(|| entry.clone());
        })?;
        self.merge_due.notify_one();
        Ok(())
    }

    /// Marks each root of `basis`'s hand merge applied once the PR's
    /// current approval applied it: a line when one was.
    pub(super) fn drift_applied(&self, basis: &Basis) -> Result<Vec<String>, OpError> {
        let Some((_, pr)) = read(&*self.store, basis)? else {
            return Ok(Vec::new());
        };
        let (_, drift) = drift_read(&*self.store, &basis.repo)?;
        let now: BTreeSet<String> = (drift.merges.get(&pr.basis).into_iter())
            .flat_map(HandMerge::open)
            .filter(|r| applied(&pr, r))
            .map(str::to_owned)
            .collect();
        if now.is_empty() {
            return Ok(Vec::new());
        }
        update(&*self.store, &basis.repo, |drift| {
            if let Some(merge) = drift.merges.get_mut(&pr.basis) {
                merge.roots.extend(now.iter().map(|r| (r.clone(), true)));
            }
        })?;
        let roots: Vec<&str> = now.iter().map(String::as_str).collect();
        Ok(vec![format!(
            "{}: merged by hand, its roots {} are applied since",
            pr.basis,
            roots.join(", ")
        )])
    }
}
