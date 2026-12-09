//! A `pull_request` delivery: the PR's revision and files read from
//! GitHub, its roots selected and recorded, its reply written.

use crate::{
    basis::Basis,
    config::Config,
    faults::fault,
    ops::{OpError, Ops},
    providers::{PullFile, PullRevision},
    staging::rfc3339,
    webhook::PullRequest,
};

use super::{
    ApplyState, RootPr, Unmerged,
    admission::interrupted,
    approval_id,
    drift::drift_read,
    lock::{RootLocks, locks_read, waits},
    owe_reply, put, read, reply_id,
};

/// How many times a PR's files are read while its head or base moves.
const READS: usize = 5;

/// How many times a delivery is taken again when another write of the PR's
/// record came first.
const ATTEMPTS: usize = 3;

pub(super) fn unavailable(message: String) -> OpError {
    OpError {
        code: "github_unavailable".into(),
        message,
    }
}

/// The roots `old` applied on a merge commit the base never reached: those
/// of its earlier approvals, and those applied under its current one unless
/// Sandcastle recorded it merged; a root's latest apply wins.
fn carried(old: &RootPr) -> Vec<Unmerged> {
    let mut unmerged = old.unmerged.clone();
    let current = (old.approved.as_ref())
        .filter(|a| !a.merged && old.approval.as_deref() == Some(a.id.as_str()));
    for set in current.iter().flat_map(|a| &a.sets) {
        if let Some(view) = &set.apply {
            for root in view.roots.iter().filter(|r| r.state == ApplyState::Applied) {
                unmerged.retain(|u| u.root != root.root);
                unmerged.push(Unmerged {
                    root: root.root.clone(),
                    set: set.id.clone(),
                    merge: set.merge.clone(),
                    by: view.by.clone(),
                    link: root.link.clone(),
                });
            }
        }
    }
    unmerged
}

/// A revision of the PR as read in one go: its head, base branch and count
/// of files, and the base branch's commit.
pub(super) type Snapshot = (PullRevision, String);

impl Ops {
    /// Takes a `pull_request` delivery (`opened`, `synchronize`; `closed`
    /// and `reopened` record whether it is closed unmerged; any other
    /// action is ignored) on the config in effect: `true` when it recorded
    /// a new selection of the PR's roots that its reply shows (a head that
    /// selects no root of a PR that never selected one is recorded with
    /// no reply: `false`). A delivery whose head is not the
    /// PR's current one, or whose head is recorded already, changes
    /// nothing; nor does one with no config approved, or of a repository
    /// with no root and a PR with no record. When another write of the
    /// PR's record came first (a newer head's delivery), it is taken again
    /// from the start, and is then stale or handled.
    ///
    /// # Errors
    ///
    /// `github_unavailable` when GitHub cannot be read (or the head or the
    /// base kept moving while the files were read), `conflict` when other
    /// writes of the PR's record came first on each attempt, or the
    /// Store's failure: the delivery fails, and its redelivery takes it
    /// again.
    pub async fn pull_request_delivered(&self, event: &PullRequest) -> Result<bool, OpError> {
        let basis = Basis {
            repo: event.repository.full_name.clone(),
            number: event.number,
        };
        if matches!(event.action.as_str(), "closed" | "reopened") {
            return self.closed(&basis).await.map(|()| false);
        }
        if !matches!(event.action.as_str(), "opened" | "synchronize") {
            return Ok(false);
        }
        let Some(config) = self.current()? else {
            return Ok(false);
        };
        self.select(&config, &basis, &event.pull_request.head.sha, None)
            .await
    }

    /// Records whether the PR, as GitHub reads it now, was merged by hand
    /// ([`super::drift`]) or is closed without merging (a `closed` or
    /// `reopened` delivery, or a pass's look): closed, its reply says so, its
    /// base is never advanced, and its holds stay. It selects nothing anew.
    async fn closed(&self, basis: &Basis) -> Result<(), OpError> {
        let Some((generation, mut pr)) = read(&*self.store, basis)? else {
            return Ok(());
        };
        let Some(revision) = self.revision(basis).await? else {
            return Ok(());
        };
        self.hand_merged(basis, Some(&pr), &pr.roots, &revision)?;
        if !pr.replied || revision.closed == pr.closed.is_some() {
            return Ok(());
        }
        pr.closed = revision.closed.then(|| rfc3339(self.clock.now()));
        if put(&*self.store, basis, &pr, generation)? {
            self.roots_reply(basis, &pr).await?;
        }
        Ok(())
    }

    /// A pass's look at a PR that selects roots and is neither recorded
    /// merged nor closed, approved or not ([`Self::closed`]): its merge by
    /// hand is found though no delivery of it came.
    pub(super) async fn look_merged(&self, basis: &Basis) -> Result<Vec<String>, OpError> {
        let Some((_, pr)) = read(&*self.store, basis)? else {
            return Ok(Vec::new());
        };
        let recorded =
            (pr.approved.iter()).any(|a| a.merged && pr.approval.as_deref() == Some(a.id.as_str()));
        let settled = pr.roots.is_empty() || pr.fork || pr.closed.is_some() || recorded;
        if self.runs_roots() && !settled {
            let (_, drift) = drift_read(&*self.store, &basis.repo)?;
            if !drift.merges.contains_key(&pr.basis) {
                self.closed(basis).await?;
            }
        }
        Ok(Vec::new())
    }

    /// Selects the PR's roots at the head `delivered`, taken again while
    /// another write of its record comes first ([`Self::select_roots`]).
    /// `again`: the head is the recorded one, whose base moved, and its
    /// files are read again all the same, the record taken again only
    /// while it is at this generation (a pass's read of it: a write since,
    /// a merge recorded or another pass's selection, leaves it be).
    pub(super) async fn select(
        &self,
        config: &Config,
        basis: &Basis,
        delivered: &str,
        again: Option<u64>,
    ) -> Result<bool, OpError> {
        for _ in 0..ATTEMPTS {
            if let Some(taken) = self.select_roots(config, basis, delivered, again).await? {
                return Ok(taken);
            }
        }
        Err(OpError {
            code: "conflict".into(),
            message: format!(
                "{}#{}: its record was written meanwhile on each of {ATTEMPTS} attempts",
                basis.repo, basis.number
            ),
        })
    }

    /// One attempt at the delivery: `None` when another write of the PR's
    /// record came first. The record is read before GitHub is: a write
    /// after it (a newer head's, or this head's by a delivery taken twice)
    /// makes this one's conditional write fail, so that a revision read
    /// earlier never replaces a later one.
    async fn select_roots(
        &self,
        config: &Config,
        basis: &Basis,
        delivered: &str,
        again: Option<u64>,
    ) -> Result<Option<bool>, OpError> {
        let (generation, old) =
            read(&*self.store, basis)?.map_or((0, None), |(g, pr)| (g, Some(pr)));
        if again.is_some_and(|g| g != generation) {
            return Ok(Some(false));
        }
        let ours = config.roots.all().iter().any(|r| r.repo == basis.repo);
        if !ours && old.is_none() {
            return Ok(Some(false));
        }
        let recorded = (old.as_ref().map(|pr| pr.head.as_str())).filter(|_| again.is_none());
        let reading = self.files(basis, delivered, recorded);
        let Some(((revision, base_sha), files)) = reading.await? else {
            return Ok(Some(false));
        };
        let cut = (files.len() as u64) < revision.changed_files;
        let paths: Vec<String> = files
            .into_iter()
            .flat_map(
                |PullFile {
                     filename,
                     previous_filename,
                 }| { std::iter::once(filename).chain(previous_filename) },
            )
            .collect();
        // the roots applied before on a merge commit the base never
        // reached are selected again with the PR's own
        let unmerged = old.as_ref().map(carried).unwrap_or_default();
        let mut names: std::collections::BTreeSet<String> =
            unmerged.iter().map(|u| u.root.clone()).collect();
        // and so are those it holds whose apply was interrupted, which keep
        // it from merging until their unlock
        let (_, locks) = locks_read(&*self.store, &basis.repo)?;
        let shown = format!("{}#{}", basis.repo, basis.number);
        names.extend(interrupted(&*self.store, &shown, &locks)?.into_keys());
        names.extend(config.roots.select(&basis.repo, &paths, cut));
        let roots = config.roots.ordered(&names);
        let defined = (roots.iter())
            .filter_map(|name| config.roots.all().iter().find(|r| &r.name == name))
            .cloned()
            .collect();
        self.hand_merged(basis, old.as_ref(), &roots, &revision)?;
        // a number of its own, so that a head the PR returns to gets an id
        // none of its void ones is
        let selection = old.as_ref().map_or(1, |pr| pr.selection + 1);
        let approval = (!roots.is_empty() && !revision.fork)
            .then(|| approval_id(&shown, &revision.head, &base_sha, selection));
        // a head that selects nothing is recorded too, with no reply, so
        // that an older head's delivery read before it loses its write
        let replied = !roots.is_empty() || old.as_ref().is_some_and(|pr| pr.replied);
        // a new selection voids the old id, and the sets of its approval
        let void_sets = old.as_ref().map(|pr| {
            let sets = pr
                .approved
                .iter()
                .flat_map(|a| a.sets.iter().map(|s| s.id.clone()));
            pr.void_sets.iter().cloned().chain(sets).collect()
        });
        let carry = old.as_ref().and_then(|old| carry_of(old, &locks));
        let void = old.map(|pr| pr.void.into_iter().chain(pr.approval).collect());
        let pr = RootPr {
            basis: shown,
            head: revision.head,
            base: revision.base,
            base_sha,
            selection,
            roots,
            defined,
            cut,
            fork: revision.fork,
            approval,
            void: void.unwrap_or_default(),
            replied,
            approved: None,
            void_sets: void_sets.unwrap_or_default(),
            unmerged,
            carry,
            closed: revision.closed.then(|| rfc3339(self.clock.now())),
        };
        fault!(self.faults, "before-root-pr-record");
        if !put(&*self.store, basis, &pr, generation)? {
            return Ok(None);
        }
        fault!(self.faults, "after-root-pr-record");
        if !pr.replied {
            return Ok(Some(false));
        }
        self.roots_reply(basis, &pr).await?;
        Ok(Some(true))
    }

    /// The PR's files at one revision, and that revision: its head, base
    /// branch and base commit read before the files and again after, the
    /// files read again while any of them moved. `None` when the delivery
    /// changes nothing: the PR is gone, its head is not `delivered`, or it
    /// is `recorded` already.
    async fn files(
        &self,
        basis: &Basis,
        delivered: &str,
        recorded: Option<&str>,
    ) -> Result<Option<(Snapshot, Vec<PullFile>)>, OpError> {
        let Some(mut seen) = self.snapshot(basis).await? else {
            return Ok(None);
        };
        if seen.0.head != delivered {
            return Ok(None);
        }
        for _ in 0..READS {
            if recorded == Some(seen.0.head.as_str()) {
                return Ok(None);
            }
            let what = format!("the files of {}#{}", basis.repo, basis.number);
            let files = self.bounded(&what, self.github.pull_files(&basis.repo, basis.number));
            let files = files.await.map_err(|e| unavailable(format!("{e:#}")))?;
            let Some(again) = self.snapshot(basis).await? else {
                return Ok(None);
            };
            if again == seen {
                return Ok(Some((seen, files)));
            }
            seen = again;
        }
        Err(unavailable(format!(
            "the head or the base of {}#{} moved on each of {READS} reads of its files",
            basis.repo, basis.number
        )))
    }

    /// The PR's revision as GitHub shows it now, and its base branch's
    /// commit; `None` when it has no such PR. Both are read twice: a head
    /// pushed, a base changed, its branch moved or the PR merged between the
    /// reads is never paired with what was read before it. The PR's own
    /// `base.sha` says nothing here: GitHub leaves it at an older commit of
    /// the branch, for an open PR as for a merged one.
    pub(crate) async fn snapshot(&self, basis: &Basis) -> Result<Option<Snapshot>, OpError> {
        let Some(mut seen) = self.revision_and_tip(basis).await? else {
            return Ok(None);
        };
        for _ in 0..READS {
            let Some(again) = self.revision_and_tip(basis).await? else {
                return Ok(None);
            };
            if again == seen {
                return Ok(Some(seen));
            }
            seen = again;
        }
        Err(unavailable(format!(
            "the head or the base of {}#{} moved on each of {READS} reads of its base branch",
            basis.repo, basis.number
        )))
    }

    /// One read of the PR, then of its base branch's commit.
    async fn revision_and_tip(&self, basis: &Basis) -> Result<Option<Snapshot>, OpError> {
        let Some(revision) = self.revision(basis).await? else {
            return Ok(None);
        };
        let what = format!("the branch {} of {}", revision.base, basis.repo);
        let tip = self.bounded(&what, self.github.branch(&basis.repo, &revision.base));
        let tip = tip.await.map_err(|e| unavailable(format!("{e:#}")))?;
        let tip = tip.ok_or_else(|| unavailable(format!("{what}: no such branch")))?;
        Ok(Some((revision, tip)))
    }

    /// The PR's revision as GitHub shows it now; `None` when it has no such
    /// PR.
    async fn revision(&self, basis: &Basis) -> Result<Option<PullRevision>, OpError> {
        let what = format!("pull request {}#{}", basis.repo, basis.number);
        let read = self.bounded(&what, self.github.pull_revision(&basis.repo, basis.number));
        read.await.map_err(|e| unavailable(format!("{e:#}")))
    }

    /// Makes the PR's reply owe what `pr` shows ([`owe_reply`]) and writes
    /// it now if no live holder does; what cannot be written now is left
    /// to the pass, which computes the body again from the PR's record.
    pub(super) async fn roots_reply(&self, basis: &Basis, pr: &RootPr) -> Result<(), OpError> {
        let id = reply_id(basis);
        owe_reply(&*self.store, basis, pr, &rfc3339(self.clock.now()))?;
        let written = match self.claim(&id).await {
            Ok(Some(_claim)) => self.advance(&id, false).await.map(drop),
            Ok(None) => Ok(()),
            Err(e) => Err(e),
        };
        if let Err(e) = written {
            eprintln!("the reply to {}: {e:#}", pr.basis);
        }
        Ok(())
    }
}

/// The approval a new selection of `old` carries ([`super::Carry`]): its
/// current approval, with the holder when a root of it waited for another
/// PR's hold or it was carried by a hold's end and made nothing yet (else
/// only an unlock carries it); or the one it carried already, not recorded
/// yet.
fn carry_of(old: &RootPr, locks: &RootLocks) -> Option<super::Carry> {
    let Some(a) = &old.approved else {
        return old.carry.clone();
    };
    let current = old.approval.as_deref() == Some(a.id.as_str()) && !a.merged;
    if !current {
        return None;
    }
    let waiting = || waits(old, locks).into_values().next();
    // an approval carried already and acted on in nothing yet (no merge
    // commit) is carried again by a base moved before its merge commit
    let carried = || a.carried.clone().filter(|_| a.merge.is_none());
    let holder = a.waited.clone().or_else(waiting).or_else(carried);
    Some(super::Carry {
        approval: a.id.clone(),
        by: a.by.clone(),
        head: old.head.clone(),
        roots: old.roots.clone(),
        holder,
    })
}
