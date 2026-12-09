//! An approver's apply of a plan set (`apply <plan-set id>` by comment on
//! the PR, over REST and with the CLI; never over MCP): admitted by one
//! write of `root-applies/<set id>`, only when absent, the only authority
//! for it. A pass then starts its apply run ([`super::start`]) and
//! publishes what it records ([`super::publish`]): the PR's record and its
//! reply are derived from this record, never written by the admission.

use serde::{Deserialize, Serialize};

use crate::{
    basis::Basis,
    faults::fault,
    ops::{OpError, Ops},
    staging::rfc3339,
    store::{Store, StoreError},
};

use super::{approve::holder, read, run::saved_set};

pub const ROOT_APPLIES: &str = "root-applies/";

/// The record of a plan set's apply: its admission, then its one apply run
/// (its journal and its lease) and each root's outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyRecord {
    /// The plan set.
    pub set: String,
    /// `owner/repo#N` of the PR, and the approval the set is of.
    pub basis: String,
    pub approval: String,
    /// The approver who applied it, and when.
    pub by: String,
    pub at: String,
    /// The command that admitted it (`<surface>-<request id>`, a comment's
    /// `comment-<id>`): its retry answers this admission again.
    pub request: String,
    /// The process that claimed its run and the key of its one start; none
    /// while admitted and not claimed.
    pub launcher: Option<String>,
    pub key: Option<String>,
    /// The execution the Executor started, once its start returned.
    pub started: Option<String>,
    /// The execution holding its lease, once taken.
    pub execution: Option<String>,
    /// Each root of the set, in `depends_on` order, and where its apply
    /// stands.
    pub roots: Vec<RootApply>,
    /// The run ended (every root has its outcome) or was found dead: no
    /// pass starts it again.
    pub ended: bool,
}

/// One root of an apply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RootApply {
    pub root: String,
    pub state: ApplyState,
    /// The end of its apply's output, and the link to the whole, once it
    /// ran.
    pub excerpt: String,
    pub link: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApplyState {
    /// Admitted, its apply not begun.
    Pending,
    /// Its apply begun.
    Applying,
    Applied,
    Failed,
    /// Its run died before its outcome: it waits for an approver.
    Interrupted,
}

impl ApplyState {
    /// Its apply has no outcome yet: admitted, or begun.
    #[must_use]
    pub const fn unsettled(self) -> bool {
        matches!(self, Self::Pending | Self::Applying)
    }
}

/// A set's apply as the PR's record shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyView {
    pub by: String,
    pub roots: Vec<RootApply>,
}

impl ApplyRecord {
    #[must_use]
    pub fn view(&self) -> ApplyView {
        ApplyView {
            by: self.by.clone(),
            roots: self.roots.clone(),
        }
    }

    /// The answer of its admission, as its command got it.
    #[must_use]
    pub fn answer(&self) -> PlanSetApplied {
        PlanSetApplied {
            id: self.set.clone(),
            basis: self.basis.clone(),
            roots: self.roots.iter().map(|r| r.root.clone()).collect(),
            by: self.by.clone(),
        }
    }
}

/// The answer of the apply of `set` that the command `request` of `actor`
/// admitted, whatever happened since; none when another command admitted
/// it or none did.
///
/// # Errors
///
/// When the Store fails or the record does not parse.
pub fn admitted(
    store: &dyn Store,
    set: &str,
    request: &str,
    actor: &str,
) -> Result<Option<PlanSetApplied>, StoreError> {
    let apply = apply_read(store, set)?.map(|(_, a)| a);
    Ok(apply
        .filter(|a| a.request == request && a.by == actor)
        .map(|a| a.answer()))
}

/// What an apply of a plan set answers: the set, its PR and its roots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlanSetApplied {
    /// The plan set's id.
    pub id: String,
    /// The PR, `owner/repo#N`.
    pub basis: String,
    /// The roots it applies, in `depends_on` order.
    pub roots: Vec<String>,
    /// The approver who applied it.
    pub by: String,
}

/// The apply of the plan set `set` and its generation, if admitted.
///
/// # Errors
///
/// When the Store fails or the record does not parse.
pub fn apply_read(store: &dyn Store, set: &str) -> Result<Option<(u64, ApplyRecord)>, StoreError> {
    let key = format!("{ROOT_APPLIES}{set}");
    let Some(record) = store.get(&key)? else {
        return Ok(None);
    };
    let apply =
        serde_json::from_slice(&record.value).map_err(|e| StoreError::Io(format!("{key}: {e}")))?;
    Ok(Some((record.generation, apply)))
}

/// Writes `apply` if its record is still at `generation` (0: only if
/// absent): `false` when another write came first.
pub(super) fn apply_put(
    store: &dyn Store,
    apply: &ApplyRecord,
    generation: u64,
) -> Result<bool, StoreError> {
    let key = format!("{ROOT_APPLIES}{}", apply.set);
    let value = serde_json::to_vec(apply).expect("a record serializes");
    match store.put(&key, &value, generation) {
        Ok(_) => Ok(true),
        Err(StoreError::Conflict(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

fn refused(code: &str, message: String) -> OpError {
    OpError {
        code: code.into(),
        message,
    }
}

impl Ops {
    /// Applies the plan set `id` as the approver `actor` by the command
    /// `request` (`<surface>-<request id>`); `on` is the issue or PR a
    /// comment gave it on, none over REST and the CLI. The command that
    /// admitted it, retried, answers that admission again, whatever
    /// happened since. Refused,
    /// changing nothing: `not_approver`; `unknown_plan_set` for an id no PR
    /// shows (so every id on Google Cloud, where no set exists);
    /// `void_plan_set` for a set a push or a moved base made void, or one
    /// a newer plan set of its PR voided;
    /// `wrong_basis` for a comment on another issue or PR than the set's;
    /// `nothing_to_apply` for a set whose plan failed; `plan_set_applied`
    /// for one whose apply run was started (applying, applied, failed or
    /// interrupted). Else its admission is written, only when absent (an
    /// admission not started yet answers the same again), and the
    /// background loop runs a pass at once.
    ///
    /// # Errors
    ///
    /// As above, or the Store's failure.
    pub async fn apply_set(
        &self,
        actor: &str,
        id: &str,
        on: Option<&Basis>,
        request: &str,
    ) -> Result<PlanSetApplied, OpError> {
        if !self.approver(actor) {
            return Err(refused(
                "not_approver",
                format!("{actor} is not an approver of this instance"),
            ));
        }
        if let Some(answer) = admitted(&*self.store, id, request, actor)? {
            return Ok(answer);
        }
        let unknown = || {
            refused(
                "unknown_plan_set",
                format!("no pull request shows a plan set {id}"),
            )
        };
        let Some(saved) = saved_set(&*self.store, id)? else {
            return Err(unknown());
        };
        let Some(basis) = holder(&*self.store, &saved.approval)? else {
            return Err(unknown());
        };
        let Some((_, pr)) = read(&*self.store, &basis)? else {
            return Err(unknown());
        };
        let shown = format!("{}#{}", basis.repo, basis.number);
        let set = (pr.approved.as_ref())
            .filter(|a| pr.approval.as_deref() == Some(a.id.as_str()))
            .and_then(|a| a.sets.iter().find(|s| s.id == id));
        let Some(set) = set else {
            if pr.approval.as_deref() != Some(saved.approval.as_str())
                || pr.void_sets.iter().any(|v| v == id)
            {
                return Err(refused(
                    "void_plan_set",
                    format!(
                        "the plan set {id} is void: {shown} moved since (a push, or its base); apply a set its \
                         reply shows under its current approval"
                    ),
                ));
            }
            return Err(unknown());
        };
        let sets = pr.approved.iter().flat_map(|a| &a.sets);
        if sets.last().is_some_and(|last| last.id != id) {
            return Err(refused(
                "void_plan_set",
                format!(
                    "the plan set {id} is void: a newer plan set of {shown} was published; apply a set its \
                     reply shows under its current approval"
                ),
            ));
        }
        if let Some(on) = on.filter(|on| **on != basis) {
            return Err(refused(
                "wrong_basis",
                format!(
                    "the plan set {id} is of {shown}: apply it on that pull request, not on {}#{}",
                    on.repo, on.number
                ),
            ));
        }
        if !set.applicable() {
            return Err(refused(
                "nothing_to_apply",
                format!("the plan set {id} of {shown} has nothing to apply: a plan of it failed"),
            ));
        }
        let admission = ApplyRecord {
            set: id.into(),
            basis: shown.clone(),
            approval: set.approval.clone(),
            by: actor.into(),
            at: rfc3339(self.clock.now()),
            request: request.into(),
            launcher: None,
            key: None,
            started: None,
            execution: None,
            roots: (set.roots.iter())
                .map(|r| RootApply {
                    root: r.root.clone(),
                    state: ApplyState::Pending,
                    excerpt: String::new(),
                    link: String::new(),
                })
                .collect(),
            ended: false,
        };
        // the one write that admits it, the only authority for it
        if !apply_put(&*self.store, &admission, 0)? {
            return lost(&*self.store, id, request, actor, &shown);
        }
        fault!(self.faults, "after-apply-admission");
        self.merge_due.notify_one();
        Ok(admission.answer())
    }
}

/// The answer of the command `request` of `actor` whose admission of the set
/// `id` of `shown` found one written: its own (a retry wrote it first),
/// another not started yet, else `plan_set_applied`.
fn lost(
    store: &dyn Store,
    id: &str,
    request: &str,
    actor: &str,
    shown: &str,
) -> Result<PlanSetApplied, OpError> {
    let Some((_, admitted)) = apply_read(store, id)? else {
        return Err(refused(
            "unknown_plan_set",
            format!("no pull request shows a plan set {id}"),
        ));
    };
    // its own, retried while the write was under way, whatever became of it
    // since; another's while no pass claimed its run
    if (admitted.request == request && admitted.by == actor) || admitted.launcher.is_none() {
        return Ok(admitted.answer());
    }
    Err(refused(
        "plan_set_applied",
        format!(
            "the plan set {id} of {shown} was applied already by {}: its reply shows its outcome",
            admitted.by
        ),
    ))
}
