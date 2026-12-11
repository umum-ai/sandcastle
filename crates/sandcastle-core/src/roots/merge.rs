//! The merge commits of approved PRs, made by a pass of `serve` or
//! `sandcastle reconcile`, the only holders of the write token.
//!
//! For a PR whose current approval id an approver approved and that has no
//! merge commit yet, the pass reads GitHub: the PR's head and base branch
//! with that branch's commit, then its test merge. A head other than the
//! recorded one (a push whose delivery has not come) makes nothing: its
//! delivery voids the id. A base moved since the id makes nothing under it:
//! the PR's selection is taken again on the moved base. A mergeability not
//! computed yet, or a test merge whose parents are not the approved base
//! commit and head (GitHub lags behind a move), is waited for: a later pass
//! takes the PR up again, and the pass goes on meanwhile; on gcp, whose tick
//! is far, its execution makes one every [`LAG`] for [`LAGS`] ([`Ops::goes_on`]). An unmergeable PR
//! is recorded so. Else, the write token in hand and the PR's live head
//! and base, then its record, read again unchanged after those reads,
//! Sandcastle creates its own commit of the test merge's tree with those
//! two parents and that token, and records its SHA: no branch moves.

use std::{
    collections::BTreeMap,
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use crate::{
    basis::Basis,
    config::Config,
    ops::{OpError, Ops},
    providers::NewCommit,
};

use super::{ROOT_PRS, RootPr, event::unavailable, put, read};

/// How soon, on gcp, a pass follows one that found GitHub computing a test
/// merge.
pub const LAG: Duration = Duration::from_secs(3);

/// How long those passes follow for one approval, from the first such read.
pub const LAGS: Duration = Duration::from_mins(1);

/// The approval ids whose test merge the last pass found GitHub computing
/// still, each with when a pass found it so first.
pub type Lagging = Mutex<BTreeMap<String, Duration>>;

/// What a pass did of one PR's approval.
pub(super) enum Done {
    /// Nothing to do, or waiting on GitHub: a later pass looks again.
    Nothing,
    /// Waiting for the test merge GitHub computes for this approval id.
    Lags(String),
    Line(String),
}

impl Ops {
    /// Makes the merge commit of each approved PR that waits for one
    /// ([`super::merge`]): one line per thing done. A PR that fails is told
    /// on stderr and left to a later pass; the others go on.
    ///
    /// # Errors
    ///
    /// When the Store fails to list the PRs' records.
    pub(crate) async fn merge_commits(&self, done: &mut Vec<String>) -> Result<(), OpError> {
        let keys = self.store.list(ROOT_PRS)?;
        let Some(config) = self.current()? else {
            return Ok(());
        };
        let writable = writable(&config);
        let mut lagging = BTreeMap::new();
        for key in keys {
            let pr = read_key(&*self.store, &key);
            let Some(basis) = pr.and_then(|pr| Basis::parse(&pr.basis).ok()) else {
                continue;
            };
            match self.merge_commit(&config, &basis, &writable).await {
                Ok(Done::Line(line)) => done.push(line),
                Ok(Done::Nothing) => {}
                Ok(Done::Lags(id)) => {
                    let since = self.lagging().get(&id).copied();
                    lagging.insert(id, since.unwrap_or_else(|| self.clock.now()));
                }
                Err(e) => eprintln!("the merge commit of {}#{}: {e}", basis.repo, basis.number),
            }
        }
        *self.lagging() = lagging;
        Ok(())
    }

    fn lagging(&self) -> MutexGuard<'_, BTreeMap<String, Duration>> {
        // each write of it is whole
        (self.lagging.lock()).unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the last pass found GitHub computing a test merge it has
    /// waited for less than [`LAGS`].
    pub(crate) fn lags(&self) -> bool {
        let now = self.clock.now();
        self.lagging().values().any(|since| now < *since + LAGS)
    }

    async fn merge_commit(
        &self,
        config: &Config,
        basis: &Basis,
        writable: &[String],
    ) -> Result<Done, OpError> {
        let Some((generation, mut pr)) = read(&*self.store, basis)? else {
            return Ok(Done::Nothing);
        };
        let Some(id) = pending(&pr).map(str::to_owned) else {
            return Ok(Done::Nothing);
        };
        let shown = pr.basis.clone();
        let Some((revision, base_sha)) = self.snapshot(basis).await? else {
            return Ok(Done::Nothing);
        };
        if revision.head != pr.head {
            // a push whose delivery has not come: it voids the id
            return Ok(Done::Nothing);
        }
        if revision.base != pr.base || base_sha != pr.base_sha {
            self.select(config, basis, &pr.head, Some(generation))
                .await?;
            return Ok(Done::Line(format!(
                "{shown}: its base {} moved to {base_sha}: nothing is made under approval {id}, its roots \
                 are selected again",
                revision.base
            )));
        }
        if revision.merged {
            // merged on GitHub by someone else's move: once, so the base's
            // commit now is compared
            let what = format!("the base {} of {shown} against its head", pr.base);
            // a squash or a rebase holds no head: the commit its merge put
            // on the base is what the base holds
            let put = revision.merge_commit.as_deref().unwrap_or(&pr.head);
            let holds = self.github.contains(&basis.repo, &base_sha, put);
            let holds = self.bounded(&what, holds);
            if !holds.await.map_err(|e| unavailable(format!("{e:#}")))? {
                // moved off the head since: GitHub makes no test merge of
                // a merged PR, so nothing is made
                return Ok(Done::Nothing);
            }
            // its base branch holds the head: no test merge is read and no
            // commit made, the roots are planned on the base's commit itself
            pr.approved.as_mut().expect("pending").merge = Some(base_sha.clone());
            let line = format!(
                "{shown}: its base {} holds its merge at {base_sha}: the roots of approval {id} are planned there",
                pr.base
            );
            return self.record(basis, &pr, generation, line).await;
        }
        let what = format!("the test merge of {shown}");
        let merge = self.bounded(&what, self.github.test_merge(&basis.repo, basis.number));
        let merge = merge.await.map_err(|e| unavailable(format!("{e:#}")))?;
        let Some(merge) = merge.filter(|m| m.head == pr.head) else {
            return Ok(Done::Nothing);
        };
        let (approved, parents) = (
            pr.approved.as_mut().expect("pending"),
            [base_sha, pr.head.clone()],
        );
        let commit = match (merge.mergeable, merge.commit) {
            (Some(false), _) => {
                approved.unmergeable = true;
                return self
                    .record(
                        basis,
                        &pr,
                        generation,
                        format!("{shown}: cannot be merged onto its base"),
                    )
                    .await;
            }
            (Some(true), Some(commit)) => commit,
            // GitHub computes it
            _ => return Ok(Done::Lags(id)),
        };
        let what = format!("the test merge commit {commit} of {shown}");
        let test = self.bounded(&what, self.github.git_commit(&basis.repo, &commit));
        let test = test.await.map_err(|e| unavailable(format!("{e:#}")))?;
        let Some(test) = test.filter(|t| t.parents == parents) else {
            // a test merge of an older base or head: GitHub lags behind
            return Ok(Done::Lags(id));
        };
        // the write token first: its mint takes time too
        let what = format!("the write token of {shown}");
        let token = self.bounded(&what, self.github.write_token(&basis.repo, writable));
        let token = token.await.map_err(|e| unavailable(format!("{e:#}")))?;
        // the reads above took time: a push delivered or made meanwhile
        // voids the id, so the live PR, then the record, are read again;
        // nothing is awaited between the record's read and the create (what
        // lands during the create, the conditional write below still keeps
        // off the record)
        let snapshot = self.snapshot(basis).await?;
        let same = snapshot
            .is_some_and(|(r, sha)| r.head == pr.head && r.base == pr.base && sha == parents[0]);
        let now = read(&*self.store, basis)?.map(|(g, _)| g);
        if now != Some(generation) || !same {
            return Ok(Done::Nothing);
        }
        let message = format!(
            "Merge {} onto {} ({shown}, approval {id})",
            pr.head, pr.base
        );
        let new = NewCommit {
            message: &message,
            tree: &test.tree,
            parents: &parents,
        };
        let what = format!("the merge commit of {shown}");
        let made = self.bounded(&what, self.github.create_commit(&basis.repo, &new, &token));
        let made = made.await.map_err(|e| unavailable(format!("{e:#}")))?;
        approved.merge = Some(made.clone());
        let line = format!("{shown}: made the merge commit {made} under approval {id}");
        self.record(basis, &pr, generation, line).await
    }

    /// Writes `pr` if its record is still at `generation`, and its reply:
    /// `line` when written; else nothing (a push came meanwhile, and the
    /// commit made, if any, stays on no branch).
    pub(super) async fn record(
        &self,
        basis: &Basis,
        pr: &RootPr,
        generation: u64,
        line: String,
    ) -> Result<Done, OpError> {
        if !put(&*self.store, basis, pr, generation)? {
            return Ok(Done::Nothing);
        }
        self.roots_reply(basis, pr).await?;
        Ok(Done::Line(line))
    }
}

/// The write token's repositories: every root's, of the PR's installation
/// alone (the client keeps those).
pub(super) fn writable(config: &Config) -> Vec<String> {
    let mut writable: Vec<String> = config.roots.all().iter().map(|r| r.repo.clone()).collect();
    writable.sort_unstable();
    writable.dedup();
    writable
}

/// The record under `key`, if it reads.
fn read_key(store: &dyn crate::store::Store, key: &str) -> Option<RootPr> {
    let record = store.get(key).ok()??;
    serde_json::from_slice(&record.value).ok()
}

/// The id of `pr`'s approval waiting for its merge commit: approved, the
/// current id, no merge commit made and not unmergeable.
fn pending(pr: &RootPr) -> Option<&str> {
    let approved = pr.approved.as_ref()?;
    let current = pr.approval.as_deref() == Some(approved.id.as_str());
    (current && approved.merge.is_none() && !approved.unmergeable).then_some(&approved.id)
}
