//! The plan sets of ended root runs, put on their PRs by a pass of `serve`
//! or `sandcastle reconcile`.
//!
//! A root run saves its set and ends: it reads GitHub with a token that
//! reads contents alone, and cannot see the PR. The pass, on the App's
//! side, reads the PR's live head, and puts the set on the PR's record only
//! while that head, the approval and the merge commit the run was given are
//! still the PR's current ones. A head pushed whose delivery has not come
//! yet publishes nothing: its delivery voids the approval, and the set
//! stays saved, shown nowhere.

use crate::{
    basis::Basis,
    ops::{OpError, Ops},
    store::StoreError,
};

use super::{PLAN_SETS, PlanSet, put, read, run::run_read};

impl Ops {
    /// Puts the set of `basis`'s ended root run on its record and makes its
    /// reply show it, when the PR is still the one the run planned: a line
    /// then.
    pub(super) async fn publish_plan(&self, basis: &Basis) -> Result<Option<String>, OpError> {
        let Some((generation, mut pr)) = read(&*self.store, basis)? else {
            return Ok(None);
        };
        let Some(approved) = pr.approved.as_ref().filter(|a| a.plan.is_none()) else {
            return Ok(None);
        };
        if pr.approval.as_deref() != Some(approved.id.as_str()) {
            return Ok(None);
        }
        let Some((_, run)) = run_read(&*self.store, &approved.id)? else {
            return Ok(None);
        };
        let Some(id) = run.set.as_ref() else {
            return Ok(None);
        };
        if approved.merge.as_deref() != Some(run.merge.as_str()) || run.head != pr.head {
            return Ok(None);
        }
        let key = format!("{PLAN_SETS}{id}");
        let Some(saved) = self.store.get(&key)? else {
            return Ok(None);
        };
        let set: PlanSet = serde_json::from_slice(&saved.value)
            .map_err(|e| OpError::from(StoreError::Io(format!("{key}: {e}"))))?;
        // the live head: a push whose delivery has not come shows nothing
        let live = self.snapshot(basis).await?;
        if live.is_none_or(|(revision, _)| revision.head != pr.head) {
            return Ok(None);
        }
        pr.approved.as_mut().expect("approved").plan = Some(set);
        if !put(&*self.store, basis, &pr, generation)? {
            return Ok(None);
        }
        self.roots_reply(basis, &pr).await?;
        Ok(Some(format!("{}: published the plan set {id}", pr.basis)))
    }
}
