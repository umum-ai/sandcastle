//! An approver's apply of a plan set (`apply <plan-set id>` by comment on
//! the PR, over REST and with the CLI; never over MCP): admitted by one
//! write of `roots/applies/<set id>`, only when absent, the only authority
//! for it: what its run records (`roots/run/applies/<set id>`) counts with
//! this admission alone. A pass then starts its apply run ([`super::start`]) and
//! publishes what it records ([`super::publish`]): the PR's record and its
//! reply are derived from this record, never written by the admission.

use serde::{Deserialize, Serialize};

use crate::{
    basis::Basis,
    ops::{OpError, Ops},
    staging::rfc3339,
    store::{Store, StoreError},
};

use super::{
    admission::admission_of,
    approve::holder,
    keys::{APPLY_RUNS, ROOT_APPLIES},
    lease::Leased,
    read,
    run::saved_set,
};

/// An approver's apply of a plan set: what the service alone writes of it
/// (`roots/applies/<set>`), its admission and the claim of its one run. It
/// outlives the holds it took.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Admission {
    /// The plan set.
    pub set: String,
    /// `owner/repo#N` of the PR, and the approval the set is of.
    pub basis: String,
    pub approval: String,
    /// The roots it applies, in `depends_on` order.
    pub roots: Vec<String>,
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
    /// When its launcher got an error for it instead
    /// ([`super::RunRecord::unanswered`]).
    pub unanswered: Option<u64>,
    /// Its approval went void before a pass claimed its run: none starts it
    /// any more, its roots read interrupted.
    pub withdrawn: bool,
}

/// What an apply run writes (`roots/run/applies/<set>`): its lease and each
/// root's outcome, or the end a pass gave one found dead. It counts only as
/// the start its admission names ([`apply_read`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcomes {
    /// The launch key of the start.
    pub key: String,
    /// The execution holding its lease, once taken, and when it renewed it
    /// last ([`super::RunRecord::renewed`]).
    pub execution: Option<String>,
    pub renewed: Option<u64>,
    pub roots: Vec<RootApply>,
    /// The run ended (every root has its outcome) or was found dead.
    pub ended: bool,
}

/// An admission with the outcomes of the run it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyRecord {
    pub admission: Admission,
    /// Each root admitted, in `depends_on` order, and where its apply
    /// stands.
    pub roots: Vec<RootApply>,
    /// The execution holding its run's lease, once taken, and its last
    /// renewal.
    pub execution: Option<String>,
    pub renewed: Option<u64>,
    /// No run of it goes on, and no pass starts one.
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
    /// The tool's error, or its saved plan gone stale: it waits for an
    /// approver.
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

    /// Its apply ended without applying it, failed or interrupted: what it
    /// changed is unknown, and only an approver's unlock plans it again.
    #[must_use]
    pub const fn stopped(self) -> bool {
        matches!(self, Self::Failed | Self::Interrupted)
    }
}

/// A set's apply as the PR's record shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyView {
    pub by: String,
    pub roots: Vec<RootApply>,
}

impl Admission {
    /// The answer of it, as its command got it.
    #[must_use]
    pub fn answer(&self) -> PlanSetApplied {
        PlanSetApplied {
            id: self.set.clone(),
            basis: self.basis.clone(),
            roots: self.roots.clone(),
            by: self.by.clone(),
        }
    }
}

impl ApplyRecord {
    /// `admission` with `recorded`, which counts only under the key it
    /// names; a root without an outcome there is pending.
    pub(super) fn new(admission: Admission, recorded: Option<Outcomes>) -> Self {
        let recorded = recorded.filter(|o| admission.key.as_ref() == Some(&o.key));
        let state = if admission.withdrawn {
            ApplyState::Interrupted
        } else {
            ApplyState::Pending
        };
        let outcome = |name: &String| {
            let found = recorded.iter().flat_map(|o| &o.roots);
            found.clone().find(|r| r.root == *name).cloned()
        };
        Self {
            roots: (admission.roots.iter())
                .map(|name| outcome(name).unwrap_or_else(|| RootApply::new(name, state)))
                .collect(),
            ended: admission.withdrawn || recorded.as_ref().is_some_and(|o| o.ended),
            renewed: recorded.as_ref().and_then(|o| o.renewed),
            execution: recorded.and_then(|o| o.execution),
            admission,
        }
    }

    #[must_use]
    pub fn view(&self) -> ApplyView {
        ApplyView {
            by: self.admission.by.clone(),
            roots: self.roots.clone(),
        }
    }
}

impl RootApply {
    /// `root` in `state`, with no output.
    pub(super) fn new(root: &str, state: ApplyState) -> Self {
        Self {
            root: root.into(),
            state,
            excerpt: String::new(),
            link: String::new(),
        }
    }
}

impl Leased for Outcomes {
    fn read(store: &dyn Store, set: &str) -> Result<Option<(u64, Self)>, StoreError> {
        let (generation, found) = outcomes_read(store, set)?;
        Ok(found.map(|o| (generation, o)))
    }

    /// Not once the set's admission names another start.
    fn admitted(&self, store: &dyn Store, set: &str) -> Result<bool, StoreError> {
        let admission = admission_read(store, set)?;
        Ok(admission.is_some_and(|(_, a)| a.key.as_ref() == Some(&self.key)))
    }

    fn put(&self, store: &dyn Store, set: &str, generation: u64) -> Result<bool, StoreError> {
        outcomes_put(store, set, self, generation)
    }

    fn lease(&mut self) -> (&str, &mut Option<String>, &mut Option<u64>) {
        (&self.key, &mut self.execution, &mut self.renewed)
    }

    fn open(&self) -> bool {
        !self.ended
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
    let apply = admission_of(store, set)?.map(|(_, a)| a);
    Ok(apply
        .map(|a| a.admission)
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

/// The apply of the plan set `set` and its admission's generation, if
/// admitted: outcomes no admission names are none.
///
/// # Errors
///
/// When the Store fails or a record does not parse.
pub fn apply_read(store: &dyn Store, set: &str) -> Result<Option<(u64, ApplyRecord)>, StoreError> {
    let Some((generation, admission)) = admission_read(store, set)? else {
        return Ok(None);
    };
    let (_, recorded) = outcomes_read(store, set)?;
    Ok(Some((generation, ApplyRecord::new(admission, recorded))))
}

/// The admission of `set`'s apply and its generation, if admitted.
pub(super) fn admission_read(
    store: &dyn Store,
    set: &str,
) -> Result<Option<(u64, Admission)>, StoreError> {
    let key = format!("{ROOT_APPLIES}{set}");
    let Some(record) = store.get(&key)? else {
        return Ok(None);
    };
    let admission =
        serde_json::from_slice(&record.value).map_err(|e| StoreError::Io(format!("{key}: {e}")))?;
    Ok(Some((record.generation, admission)))
}

/// The record of `set`'s apply run and its generation (0: none), whatever
/// start wrote it.
pub(super) fn outcomes_read(
    store: &dyn Store,
    set: &str,
) -> Result<(u64, Option<Outcomes>), StoreError> {
    let key = format!("{APPLY_RUNS}{set}");
    let Some(record) = store.get(&key)? else {
        return Ok((0, None));
    };
    let outcomes =
        serde_json::from_slice(&record.value).map_err(|e| StoreError::Io(format!("{key}: {e}")))?;
    Ok((record.generation, Some(outcomes)))
}

/// Writes `outcomes` if the record is still at `generation` (0: only if
/// absent): `false` when another write came first.
pub(super) fn outcomes_put(
    store: &dyn Store,
    set: &str,
    outcomes: &Outcomes,
    generation: u64,
) -> Result<bool, StoreError> {
    write(store, &format!("{APPLY_RUNS}{set}"), outcomes, generation)
}

/// Writes `admission` as [`outcomes_put`] does.
pub(super) fn admission_put(
    store: &dyn Store,
    admission: &Admission,
    generation: u64,
) -> Result<bool, StoreError> {
    let key = format!("{ROOT_APPLIES}{}", admission.set);
    write(store, &key, admission, generation)
}

fn write(
    store: &dyn Store,
    key: &str,
    record: &impl Serialize,
    generation: u64,
) -> Result<bool, StoreError> {
    let value = serde_json::to_vec(record).expect("a record serializes");
    match store.put(key, &value, generation) {
        Ok(_) => Ok(true),
        Err(StoreError::Conflict(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

pub(super) fn refused(code: &str, message: String) -> OpError {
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
    /// shows;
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
        let admission = Admission {
            set: id.into(),
            basis: shown.clone(),
            approval: pr.approval.clone().unwrap_or_default(),
            roots: set.roots.iter().map(|r| r.root.clone()).collect(),
            by: actor.into(),
            at: rfc3339(self.clock.now()),
            request: request.into(),
            launcher: None,
            key: None,
            started: None,
            unanswered: None,
            withdrawn: false,
        };
        self.admit(&basis, admission, &shown).await
    }
}

/// The answer of the command `request` of `actor` whose admission of the set
/// `id` of `shown` found one written: its own (a retry wrote it first),
/// another not started yet, else `plan_set_applied`.
pub(super) fn lost(
    store: &dyn Store,
    id: &str,
    request: &str,
    actor: &str,
    shown: &str,
) -> Result<PlanSetApplied, OpError> {
    let Some((
        _,
        ApplyRecord {
            admission: admitted,
            ..
        },
    )) = apply_read(store, id)?
    else {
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
