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
    providers::Advance,
};

use super::{
    ApplyState, RootPr,
    event::unavailable,
    merge::{Done, writable},
    read,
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
        let line = format!(
            "{shown}: every root of approval {id} is applied: the pull request is merged, its base {} at \
             the merge commit {merge}",
            pr.base
        );
        if revision.base == pr.base && base_sha == merge {
            pr.approved.as_mut().expect("due").merged = true;
            return lines(self.record(basis, &pr, generation, line).await);
        }
        if revision.base != pr.base || base_sha != pr.base_sha {
            return self.unmerged(basis, &pr, &base_sha).await;
        }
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
                pr.approved.as_mut().expect("due").merged = true;
                lines(self.record(basis, &pr, generation, line).await)
            }
            Advance::Moved => {
                let Some((_, base_sha)) = self.snapshot(basis).await? else {
                    return Ok(Vec::new());
                };
                self.unmerged(basis, &pr, &base_sha).await
            }
            refused @ (Advance::NotFastForward | Advance::Forbidden) => Err(unavailable(format!(
                "{what} from {} to {merge}: refused ({refused:?})",
                pr.base_sha
            ))),
        }
    }

    /// `pr`'s base moved to `base_sha` before Sandcastle's merge: the branch
    /// is left there, and the selection taken again on it, the roots
    /// applied before reading `applied_unmerged`.
    async fn unmerged(
        &self,
        basis: &Basis,
        pr: &RootPr,
        base_sha: &str,
    ) -> Result<Vec<String>, OpError> {
        let Some(config) = self.current()? else {
            return Ok(Vec::new());
        };
        self.select(&config, basis, &pr.head, true).await?;
        let id = pr.approval.as_deref().unwrap_or_default();
        Ok(vec![format!(
            "{}: its base {} moved to {base_sha} before Sandcastle's merge: the roots applied under \
             approval {id} read applied_unmerged, and are selected again",
            pr.basis, pr.base
        )])
    }
}

fn lines(done: Result<Done, OpError>) -> Result<Vec<String>, OpError> {
    Ok(match done? {
        Done::Line(line) => vec![line],
        Done::Nothing => Vec::new(),
    })
}

/// The current approval of `pr` and its merge commit when every selected
/// root is applied by its sets and Sandcastle has not recorded it merged.
fn due(pr: &RootPr) -> Option<(String, String)> {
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
