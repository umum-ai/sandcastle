//! The base branch of a PR whose selected roots are all applied, advanced
//! to Sandcastle's merge commit by a pass of `serve` or `sandcastle
//! reconcile`, the only holders of the write token.
//!
//! Once every root the current approval selects is applied, the pass reads
//! the PR's live revision:
//!
//! - its base branch at the merge commit: Sandcastle records the PR merged
//!   with no write (the answer of its write was lost, a pass stopped before
//!   recording it, or the roots were planned on a base holding the head);
//! - at the base commit the plans were made on: the branch is moved to the
//!   merge commit, fast-forward only from that commit, with the write
//!   token, and the PR recorded merged once the move is answered;
//! - at another commit of the very tree the roots were applied from, GitHub
//!   reading the PR merged: someone merged it once everything was applied,
//!   and it is recorded merged there with no write;
//! - anywhere else, or the move refused because the branch moved: the
//!   branch is left where it is, and the PR's selection is taken again on
//!   it, with the roots applied before, which read `applied_unmerged`.
//!
//! A recorded merge stays when later commits advance the base: no pass
//! looks at the PR's roots again.

use crate::{
    basis::Basis,
    faults::fault,
    ops::{OpError, Ops},
    providers::{Advance, PullRevision},
    staging::rfc3339,
};

use super::{
    ApplyState, RootPr,
    event::unavailable,
    lock::release,
    merge::{Done, writable},
    put, read,
};

impl Ops {
    /// Advances `basis`'s base branch to its merge commit once every
    /// selected root is applied ([`super::advance`]): a line when something
    /// was done.
    pub(super) async fn advance_base(&self, basis: &Basis) -> Result<Vec<String>, OpError> {
        let Some((generation, mut pr)) = read(&*self.store, basis)? else {
            return Ok(Vec::new());
        };
        let Some((id, merge)) = due(&pr) else {
            return Ok(Vec::new());
        };
        let Some(config) = self.current()? else {
            return Ok(Vec::new());
        };
        let shown = pr.basis.clone();
        let Some((revision, base_sha)) = self.snapshot(basis).await? else {
            return Ok(Vec::new());
        };
        if revision.head != pr.head {
            // a push whose delivery has not come: it voids the id
            return Ok(Vec::new());
        }
        if revision.closed != pr.closed.is_some() {
            // closed without merging: its base is never advanced, its holds
            // stay; reopened, it goes on
            pr.closed = revision.closed.then(|| rfc3339(self.clock.now()));
            let state = if revision.closed {
                "closed without merging: its base is not advanced"
            } else {
                "reopened"
            };
            let line = format!("{shown}: {state}");
            return lines(self.record(basis, &pr, generation, line).await);
        }
        if pr.closed.is_some() {
            return Ok(Vec::new());
        }
        let line = format!(
            "{shown}: every root of approval {id} is applied: the pull request is merged, its base {} at \
             the merge commit {merge}",
            pr.base
        );
        if revision.base == pr.base && base_sha == merge {
            return self.merged(basis, pr, generation, line).await;
        }
        if revision.base != pr.base || base_sha != pr.base_sha {
            return self
                .moved_on(basis, pr, generation, &revision, base_sha)
                .await;
        }
        // one pass at a time submits the write: the others leave it to it
        let Some((_claim, generation)) = self.claim_advance(basis, &mut pr, generation).await?
        else {
            return Ok(Vec::new());
        };
        let what = format!("the write token of {shown}");
        let writable = writable(&config);
        let token = self.bounded(&what, self.github.write_token(&basis.repo, &writable));
        let token = token.await.map_err(|e| unavailable(format!("{e:#}")))?;
        // the mint took time: a record written meanwhile (a push delivered)
        // is left to the next pass; nothing is awaited between this read
        // and the write
        if read(&*self.store, basis)?.map(|(g, _)| g) != Some(generation) {
            return Ok(Vec::new());
        }
        let what = format!("the advance of the base {} of {shown}", pr.base);
        let advance =
            self.github
                .advance_branch(&basis.repo, &pr.base, &pr.base_sha, &merge, &token);
        let advance = self.bounded(&what, advance);
        match advance.await.map_err(|e| unavailable(format!("{e:#}")))? {
            Advance::Advanced => {
                fault!(self.faults, "after-base-advance");
                self.merged(basis, pr, generation, line).await
            }
            Advance::Moved => {
                // judged by the tip it moved to: at the merge commit, it is
                // a write of Sandcastle's whose answer was lost
                let Some((revision, base_sha)) = self.snapshot(basis).await? else {
                    return Ok(Vec::new());
                };
                if (&revision.head, &revision.base, &base_sha) == (&pr.head, &pr.base, &merge) {
                    return self.merged(basis, pr, generation, line).await;
                }
                self.moved_on(basis, pr, generation, &revision, base_sha)
                    .await
            }
            refused @ (Advance::NotFastForward | Advance::Forbidden) => Err(unavailable(format!(
                "{what} from {} to {merge}: refused ({refused:?})",
                pr.base_sha
            ))),
        }
    }

    /// Releases the holds of `basis` once its merge is recorded (by
    /// Sandcastle's advance, or found at the base's tip): a line when one
    /// was released. Each pass does it, so a pass stopped between the
    /// merge's record and the release leaves it to the next.
    pub(super) fn release_merged(&self, basis: &Basis) -> Result<Vec<String>, OpError> {
        let Some((_, pr)) = read(&*self.store, basis)? else {
            return Ok(Vec::new());
        };
        let current = (pr.approved.as_ref())
            .filter(|a| a.merged && pr.approval.as_deref() == Some(a.id.as_str()));
        if current.is_none() || !release(&*self.store, &basis.repo, &pr.basis)? {
            return Ok(Vec::new());
        }
        Ok(vec![format!(
            "{}: its merge is recorded: the holds of its roots are released",
            pr.basis
        )])
    }

    /// Records `pr`, read at `generation`, merged, its claim released.
    async fn merged(
        &self,
        basis: &Basis,
        mut pr: RootPr,
        generation: u64,
        line: String,
    ) -> Result<Vec<String>, OpError> {
        let approved = pr.approved.as_mut().expect("due");
        (approved.merged, approved.advancer) = (true, None);
        lines(self.record(basis, &pr, generation, line).await)
    }

    /// Claims the advance of `pr`, read at `generation`, for this process:
    /// the claim and the generation of the record it wrote; none when a
    /// live pass holds it (this process's own, another task's), or the
    /// record was written since. The claim is released when dropped.
    async fn claim_advance(
        &self,
        basis: &Basis,
        pr: &mut RootPr,
        generation: u64,
    ) -> Result<Option<(Advancing<'_>, u64)>, OpError> {
        let approved = pr.approved.as_mut().expect("due");
        if let Some(holder) = &approved.advancer
            && (*holder == self.me || !matches!(self.executor.alive(holder).await, Ok(false)))
        {
            return Ok(None);
        }
        approved.advancer = Some(self.me.clone());
        if !put(&*self.store, basis, pr, generation)? {
            return Ok(None);
        }
        let claim = Advancing {
            ops: self,
            basis: basis.clone(),
        };
        let mine =
            |pr: &RootPr| pr.approved.as_ref().and_then(|a| a.advancer.as_ref()) == Some(&self.me);
        let now = read(&*self.store, basis)?.filter(|(_, pr)| mine(pr));
        Ok(now.map(|(generation, _)| (claim, generation)))
    }

    /// `pr`, every root of it applied, when someone else moved its base to
    /// `base_sha`. GitHub reads it merged and the base holds the very tree
    /// the roots were applied from: a merge by hand of all that is applied,
    /// recorded there. Else the base moved ([`Self::unmerged`]).
    async fn moved_on(
        &self,
        basis: &Basis,
        mut pr: RootPr,
        generation: u64,
        revision: &PullRevision,
        base_sha: String,
    ) -> Result<Vec<String>, OpError> {
        if revision.merged && revision.base == pr.base {
            let (id, merge) = due(&pr).expect("every root applied");
            let what = format!("the trees of {merge} and {base_sha} of {}", pr.basis);
            let trees = async {
                let applied = self.github.git_commit(&basis.repo, &merge).await?;
                let base = self.github.git_commit(&basis.repo, &base_sha).await?;
                anyhow::Ok(applied.zip(base).is_some_and(|(a, b)| a.tree == b.tree))
            };
            let same = self.bounded(&what, trees).await;
            if same.map_err(|e| unavailable(format!("{e:#}")))? {
                let line = format!(
                    "{}: merged by hand once every root of approval {id} was applied: recorded at {base_sha}",
                    pr.basis
                );
                pr.approved.as_mut().expect("due").merge = Some(base_sha);
                return self.merged(basis, pr, generation, line).await;
            }
        }
        self.unmerged(basis, &pr, generation, &base_sha).await
    }

    /// `pr`'s base moved to `base_sha` before Sandcastle's merge: the branch
    /// is left there, and the selection taken again on it, the roots
    /// applied before reading `applied_unmerged`, if the record is still at
    /// `generation`.
    async fn unmerged(
        &self,
        basis: &Basis,
        pr: &RootPr,
        generation: u64,
        base_sha: &str,
    ) -> Result<Vec<String>, OpError> {
        let Some(config) = self.current()? else {
            return Ok(Vec::new());
        };
        if !self
            .select(&config, basis, &pr.head, Some(generation))
            .await?
        {
            return Ok(Vec::new());
        }
        let id = pr.approval.as_deref().unwrap_or_default();
        Ok(vec![format!(
            "{}: its base {} moved to {base_sha} before Sandcastle's merge: the roots applied under \
             approval {id} read applied_unmerged, and are selected again",
            pr.basis, pr.base
        )])
    }
}

/// A pass's claim of a PR's advance ([`Ops::claim_advance`]): released when
/// dropped, if the record still names this process (a merge recorded, a
/// new selection, names none).
struct Advancing<'a> {
    ops: &'a Ops,
    basis: Basis,
}

impl Drop for Advancing<'_> {
    fn drop(&mut self) {
        let store = &*self.ops.store;
        let released = read(store, &self.basis).and_then(|record| match record {
            Some((generation, mut pr))
                if (pr.approved.as_ref()).and_then(|a| a.advancer.as_ref())
                    == Some(&self.ops.me) =>
            {
                pr.approved.as_mut().expect("claimed").advancer = None;
                put(store, &self.basis, &pr, generation).map(drop)
            }
            _ => Ok(()),
        });
        if let Err(e) = released {
            eprintln!(
                "the advance of {}#{}: its release: {e}",
                self.basis.repo, self.basis.number
            );
        }
    }
}

fn lines(done: Result<Done, OpError>) -> Result<Vec<String>, OpError> {
    Ok(match done? {
        Done::Line(line) => vec![line],
        Done::Nothing | Done::Lags(_) => Vec::new(),
    })
}

/// The current approval of `pr` and its merge commit when every selected
/// root is applied by its sets and Sandcastle has not recorded it merged.
pub(super) fn due(pr: &RootPr) -> Option<(String, String)> {
    let approved = pr.approved.as_ref()?;
    if pr.approval.as_deref() != Some(approved.id.as_str()) || approved.merged {
        return None;
    }
    let merge = approved.merge.clone()?;
    let applied = |name: &String| {
        (approved.sets.iter().filter_map(|s| s.apply.as_ref()))
            .flat_map(|v| &v.roots)
            .any(|r| &r.root == name && r.state == ApplyState::Applied)
    };
    pr.roots
        .iter()
        .all(applied)
        .then(|| (approved.id.clone(), merge))
}
