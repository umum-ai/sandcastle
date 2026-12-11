//! The read of a PR's roots outside its reply (`GET
//! /v1/roots/{owner}/{repo}/{number}`, `sandcastle roots <owner/repo#N>`):
//! its approval, each selected root's state, its plan sets and Sandcastle's
//! merge record, beside what GitHub shows of the PR now.

use serde::Serialize;

use crate::{
    basis::Basis,
    ops::{OpError, Ops},
};

use super::{
    ApplyState, PlanSet, RootPr,
    admission::stopped,
    lock::{locks_read, waits},
    read,
    run::upstream_applied,
};

/// A PR's roots as Sandcastle holds them, and GitHub's view of the PR.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RootsStatus {
    /// `owner/repo#N`, the head the selection is of, and the base branch
    /// with the commit the selection was made on.
    pub basis: String,
    pub head: String,
    pub base: String,
    pub base_sha: String,
    /// The current approval id (none: no root selected, or a fork's PR),
    /// whether an approver approved it, and who.
    pub approval: Option<String>,
    pub approved: bool,
    pub approved_by: Option<String>,
    /// Each selected root in `depends_on` order.
    pub roots: Vec<RootState>,
    /// The plan sets of the current approval in the order published, then
    /// those a new selection made void.
    pub sets: Vec<SetState>,
    /// Sandcastle's merge commit of the current approval (or the base's
    /// commit the roots were planned on, when it held the head already),
    /// and whether Sandcastle recorded the PR merged on it.
    pub merge_commit: Option<String>,
    pub merged: bool,
    /// The PR as GitHub shows it now: its `merged`, and its base branch's
    /// tip; none when GitHub could not be read.
    pub github: Option<GitHubView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RootState {
    pub root: String,
    /// `waiting_for_approval`, `waiting_for_plan`, `planned`,
    /// `waiting_for_upstream`, `waiting_for_holder`, `applying`, `applied`,
    /// `failed`, `apply_interrupted` or `applied_unmerged`.
    pub state: &'static str,
    /// The PR holding it (`owner/repo#N`), this one or another, if any,
    /// and its page on GitHub's web.
    pub holder: Option<String>,
    pub holder_url: Option<String>,
    /// The PR whose hold it waits for (`waiting_for_holder`): the holder
    /// of it, or of a root it follows; and its page.
    pub waits_for: Option<String>,
    pub waits_for_url: Option<String>,
    /// Why it is `failed`: the end of its plan's or its apply's output (a
    /// state locked by another says whose lock), or, when no plan of it was
    /// saved, that its root run died on each of its starts.
    pub cause: Option<String>,
    /// The plan set it is of, and the merge commit that set was planned
    /// on (for `applied_unmerged`, the void set it was applied from).
    pub set: Option<String>,
    pub merge_commit: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SetState {
    pub id: String,
    /// `to_apply` (the one an approver applies now), `applying`, `applied`
    /// (its apply run ended, whatever each root's outcome), `nothing_to_apply`
    /// (a plan of it failed) or `void`.
    pub state: &'static str,
    /// Its roots, none for a set a new selection made void.
    pub roots: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GitHubView {
    pub merged: bool,
    pub base_tip: String,
}

impl Ops {
    /// The roots of `basis` ([`super::status`]); the caller is an approver
    /// or an account of `allow`, checked by the route.
    ///
    /// # Errors
    ///
    /// `not_found` when no roots of the PR are recorded, or the Store's
    /// failure.
    pub async fn roots_status(&self, basis: &Basis) -> Result<RootsStatus, OpError> {
        let shown = format!("{}#{}", basis.repo, basis.number);
        let (_, locks) = locks_read(&*self.store, &basis.repo)?;
        let Some((_, pr)) = read(&*self.store, basis)? else {
            return Err(OpError {
                code: "not_found".into(),
                message: format!("{shown}: no roots of it are recorded"),
            });
        };
        // GitHub's view as read now: a failure leaves Sandcastle's alone
        let github = match self.snapshot(basis).await {
            Ok(Some((revision, base_tip))) => Some(GitHubView {
                merged: revision.merged,
                base_tip,
            }),
            _ => None,
        };
        let current =
            (pr.approved.as_ref()).filter(|a| pr.approval.as_deref() == Some(a.id.as_str()));
        let sets: &[PlanSet] = current.map_or(&[], |a| &a.sets);
        let last = sets.len().saturating_sub(1);
        let waiting = waits(&pr, &locks);
        let stopped = stopped(&*self.store, &pr.basis, &locks)?;
        let failed = super::recovery::failed_run(&*self.store, &pr)?.map(|(_, r)| r);
        let mut shown_sets: Vec<SetState> = (sets.iter().enumerate())
            .map(|(i, s)| SetState {
                id: s.id.clone(),
                state: set_state(s, i < last),
                roots: s.roots.iter().map(|r| r.root.clone()).collect(),
            })
            .collect();
        shown_sets.extend(pr.void_sets.iter().map(|id| SetState {
            id: id.clone(),
            state: "void",
            roots: Vec::new(),
        }));
        Ok(RootsStatus {
            roots: (pr.roots.iter())
                .map(|r| {
                    let mut state = root_state(&pr, r, sets);
                    state.holder = locks.hold(r).map(|h| h.pr.clone());
                    state.holder_url = state.holder.as_deref().map(|p| self.pull_url(p));
                    state.waits_for = waiting.get(r).cloned();
                    state.waits_for_url = state.waits_for.as_deref().map(|p| self.pull_url(p));
                    if state.waits_for.is_some() && !matches!(state.state, "applied" | "applying") {
                        state.state = "waiting_for_holder";
                    }
                    if let Some(run) = failed
                        .as_ref()
                        .filter(|f| f.plan.iter().any(|p| p.name == *r))
                    {
                        (state.state, state.cause) = ("failed", run.failed.clone());
                    }
                    if let Some((set, how)) = stopped.get(r).filter(|_| state.state != "applied") {
                        state.state = apply_state(*how);
                        state.set = Some(set.clone());
                    }
                    state
                })
                .collect(),
            basis: pr.basis.clone(),
            head: pr.head.clone(),
            base: pr.base.clone(),
            base_sha: pr.base_sha.clone(),
            approval: pr.approval.clone(),
            approved: current.is_some(),
            approved_by: current.map(|a| a.by.clone()),
            sets: shown_sets,
            merge_commit: current.and_then(|a| a.merge.clone()),
            merged: current.is_some_and(|a| a.merged),
            github,
        })
    }
}

impl Ops {
    /// The page of the PR `pr` (`owner/repo#N`) on GitHub's web
    /// (`github.web`, else `github.url`).
    pub(super) fn pull_url(&self, pr: &str) -> String {
        self.web(&pr.replacen('#', "/pull/", 1))
    }
}

const fn apply_state(state: ApplyState) -> &'static str {
    match state {
        ApplyState::Pending | ApplyState::Applying => "applying",
        ApplyState::Applied => "applied",
        ApplyState::Failed => "failed",
        ApplyState::Interrupted => "apply_interrupted",
    }
}

fn set_state(set: &PlanSet, void: bool) -> &'static str {
    let roots = set.apply.iter().flat_map(|v| &v.roots);
    if void {
        "void"
    } else if !set.applicable() {
        "nothing_to_apply"
    } else if set.apply.is_none() {
        "to_apply"
    } else if roots.clone().any(|r| r.state.unsettled()) {
        "applying"
    } else {
        "applied"
    }
}

/// The state of the selected root `name` of `pr`, whose current approval
/// has the plan sets `sets`.
fn root_state(pr: &RootPr, name: &str, sets: &[PlanSet]) -> RootState {
    let state = |state, set: Option<&str>, merge: Option<&str>| RootState {
        root: name.to_owned(),
        state,
        set: set.map(str::to_owned),
        merge_commit: merge.map(str::to_owned),
        holder: None,
        holder_url: None,
        waits_for: None,
        waits_for_url: None,
        cause: None,
    };
    if let Some(set) = sets
        .iter()
        .rev()
        .find(|s| s.roots.iter().any(|r| r.root == name))
    {
        let planned = set.roots.iter().find(|r| r.root == name);
        let ok = planned.is_some_and(|r| r.ok);
        let applied = set
            .apply
            .iter()
            .flat_map(|v| &v.roots)
            .find(|r| r.root == name);
        let shown = match (ok, applied) {
            (false, _) => "failed",
            (true, None) => "planned",
            (true, Some(r)) => apply_state(r.state),
        };
        let output = if ok {
            applied.map(|r| &r.excerpt)
        } else {
            planned.map(|r| &r.excerpt)
        };
        return RootState {
            cause: output.filter(|_| shown == "failed").cloned(),
            ..state(shown, Some(&set.id), Some(&set.merge))
        };
    }
    if let Some(u) = pr.unmerged.iter().find(|u| u.root == name) {
        return state("applied_unmerged", Some(&u.set), Some(&u.merge));
    }
    let current = (pr.approved.as_ref()).filter(|a| pr.approval.as_deref() == Some(a.id.as_str()));
    if current.is_none() {
        return state("waiting_for_approval", None, None);
    }
    let defined = pr.defined.iter().find(|r| r.name == name);
    if defined.is_some_and(|r| !upstream_applied(pr, r)) {
        return state("waiting_for_upstream", None, None);
    }
    state("waiting_for_plan", None, None)
}
