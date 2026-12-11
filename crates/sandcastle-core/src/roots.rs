//! A pull request's long-lived roots (PRD §14): the roots its changed paths
//! select, its record and approval id, and the reply that shows them.
//!
//! A `pull_request` delivery (`opened`, `synchronize`) is read against the
//! config in effect (`config/current`, never a pending one): the PR's head
//! and base are read from GitHub, then its files at that head, read again
//! while the head moves, so that the head, the base and the paths recorded
//! describe one revision. The roots selected, in `depends_on` order, are
//! recorded in `roots/prs/<id>` ([`RootPr`]) with an approval id bound to the
//! head, the base's commit and the selection's number; a new head voids the
//! id. A delivery whose head is not the PR's current one, or whose head is
//! recorded already, changes nothing, and one whose record another wrote
//! after it was read is taken again.
//!
//! The PR's reply is one record of `replies/` (surface [`ROOTS`]), posted on
//! its first selection and edited in place after by the same publishers as
//! the replies to commands (`serve`, `sandcastle reconcile`): its body is
//! computed from the PR's record ([`body`]), so a refused write is
//! published again by the next pass, and each pass first makes every PR's
//! reply owe its record ([`owe_replies`]), so a record written without its
//! reply gets it.
//!
//! An approver approves the PR's current id by comment on the PR, over REST
//! or with the CLI ([`approve`]); the approval is recorded on the PR's
//! record ([`RootApproval`]). A pass of `serve` or `sandcastle reconcile`
//! then makes the PR's merge commit ([`merge`]): GitHub's test merge's tree,
//! taken only when its parents are the approved base commit and head, in a
//! commit of Sandcastle's own with those parents, created with the write
//! token; no branch moves. A root run then plans the roots with no selected
//! upstream root on it as a plan set ([`plan`]); an approver applies a set
//! by its id ([`apply`]), which a pass starts as an apply run
//! ([`applying`]); once a root's upstream roots are applied, a pass plans it
//! in a set of its own ([`start`]). A PR that never selected a root has no
//! reply.

use serde::{Deserialize, Serialize};

use crate::{
    basis::Basis,
    config::Root,
    replies::{self, Reply},
    store::{Store, StoreError},
};

mod admission;
mod advance;
mod apply;
mod applying;
mod approve;
mod drift;
mod drift_issue;
mod drift_output;
mod drift_plan;
mod drift_run;
mod event;
mod follow;
pub mod keys;
mod lease;
mod lock;
mod merge;
mod outcomes;
mod plan;
mod publish;
mod recovery;
mod reply;
mod run;
mod start;
mod starts;
mod status;
mod unlock;
mod waiting;

pub use apply::{
    Admission, ApplyRecord, ApplyState, ApplyView, Outcomes, PlanSetApplied, RootApply, admitted,
    apply_read,
};
pub use approve::RootsApproved;
pub use drift::{Drift, DriftState, Found, HandMerge, drift_read};
pub use drift_issue::{DRIFT_CONTEXT, DRIFT_MARK};
pub use drift_output::{DriftOutput, KEPT};
pub use drift_plan::{DriftPlanned, DriftRepo, DriftRun, drift_run_read};
pub use drift_run::DriftExecution;
pub(crate) use follow::Followed;
pub use follow::{Run, WATCH, led};
pub use keys::{ROOT_APPLIES, ROOT_DRIFT, ROOT_LOCKS, ROOT_PRS, ROOT_RUNS};
pub use lease::{Holder, LaunchMark};
pub use lock::{
    Hold, RootLock, RootLocks, RootUnlocked, UnlockAnswer, locks_read, reopened, waits,
};
pub(crate) use merge::Lagging;
pub use merge::{LAG, LAGS};
pub use plan::RootRun;
pub use reply::{COMMENT_LIMIT, body};
pub use run::{PlanSet, RootPlan, RunRecord, STARTS, lock_key, plan_key, run_read, set_id};
pub(crate) use starts::Started;
pub use starts::{LockOwner, lock_owner, user};
pub use status::{GitHubView, RootState, RootsStatus, SetState};

/// The surface of a PR's roots reply ([`crate::replies::Reply::surface`]).
pub const ROOTS: &str = "roots";

/// A PR's id among the records: `<owner>.<number>.<repo>` (an owner has no
/// `.`, a number only digits).
#[must_use]
pub fn pr_id(basis: &Basis) -> String {
    let (owner, repo) = basis.repo.split_once('/').unwrap_or(("", &basis.repo));
    format!("{owner}.{}.{repo}", basis.number)
}

/// The id of the PR's roots reply, its record's key under `replies/`.
#[must_use]
pub fn reply_id(basis: &Basis) -> String {
    format!("{ROOTS}-{}", pr_id(basis))
}

/// The record of a PR's roots: the revision they were selected at and its
/// approval id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RootPr {
    /// `owner/repo#N`.
    pub basis: String,
    /// The head commit the selection is of.
    pub head: String,
    /// The base branch, and its commit when the head was read.
    pub base: String,
    pub base_sha: String,
    /// The number of this selection among the PR's records, from 1.
    pub selection: u64,
    /// The roots selected, in `depends_on` order.
    pub roots: Vec<String>,
    /// Their definitions as the config in effect gave them at this
    /// selection: an approval plans these, whatever a later config says.
    pub defined: Vec<Root>,
    /// GitHub listed fewer files than the PR changes: every root of the
    /// repository is selected.
    pub cut: bool,
    /// The head lives in a fork: refused `fork_pr`, no approval id.
    pub fork: bool,
    /// The approval id of this head and base, while roots are selected
    /// (and the PR is no fork's).
    pub approval: Option<String>,
    /// The ids a push made void, oldest first.
    pub void: Vec<String>,
    /// A selection of the PR selected a root: it has a reply. A PR that
    /// never did has a record (so that an older head's delivery loses its
    /// write to a newer head's) and no reply.
    pub replied: bool,
    /// The approval of [`RootPr::approval`], once an approver gave it; a new
    /// selection (a push, a moved base) has none.
    pub approved: Option<RootApproval>,
    /// The plan sets a new selection made void, oldest first.
    pub void_sets: Vec<String>,
    /// The roots applied under an earlier approval of the PR whose merge
    /// commit the base branch never reached (it moved first): each reads
    /// `applied_unmerged` until an apply of the current approval, and is
    /// selected again with every later selection.
    pub unmerged: Vec<Unmerged>,
    /// The approval of an earlier selection when the base moved: carried
    /// to the current id once the hold its roots waited for ends, or by an
    /// approver's unlock of a root this PR held, if the head is still its
    /// head and the selection holds no root it did not ([`Carry`]).
    pub carry: Option<Carry>,
    /// When a live revision read the PR closed without merging, while it
    /// is: its base is never advanced, and its holds stay.
    pub closed: Option<String>,
}

/// An approval waiting to be carried by the end of a hold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Carry {
    /// The approval id approved, its approver, the head and the roots it
    /// approved.
    pub approval: String,
    pub by: String,
    pub head: String,
    pub roots: Vec<String>,
    /// The PR whose hold its roots waited for, `owner/repo#N`: the end of
    /// that hold carries it. None: only an approver's unlock of a root
    /// this PR held carries it.
    pub holder: Option<String>,
}

/// A root applied on a merge commit the base branch never reached.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unmerged {
    pub root: String,
    /// The plan set applied, now void, and the merge commit it was planned
    /// on.
    pub set: String,
    pub merge: String,
    /// The approver who applied it, and the link to its apply's output.
    pub by: String,
    pub link: String,
}

/// An approver's approval of a PR's current approval id, and what came of
/// it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RootApproval {
    pub id: String,
    /// The approver's login.
    pub by: String,
    pub at: String,
    /// Sandcastle's merge commit of the head onto the base's commit, once
    /// made; or, for a PR whose base branch held its head already (merged on
    /// GitHub by someone else's move), the base's commit itself.
    pub merge: Option<String>,
    /// GitHub reported the head cannot be merged onto the base: nothing is
    /// made.
    pub unmergeable: bool,
    /// The plan sets its root runs saved on the merge commit, in the order
    /// published, each published while this approval, its head and merge
    /// commit were the PR's current ones, with its apply as a pass last
    /// published it: the first holds every selected root with no selected
    /// upstream root, each later one the roots whose upstream roots were
    /// all applied by the sets before. Only the last is applied: a newer set
    /// voids every older one.
    pub sets: Vec<PlanSet>,
    /// Sandcastle recorded the PR merged: every selected root applied, the
    /// base branch found at [`RootApproval::merge`] (advanced there by
    /// Sandcastle, or holding it already). It stays when later commits
    /// advance the base.
    pub merged: bool,
    /// The process whose pass is advancing the base, while one is: the
    /// others leave the write to it while it lives.
    pub advancer: Option<String>,
    /// The PR whose hold a root of this approval waits for, while one does
    /// (a pass records it): a moved base then carries the approval
    /// ([`Carry`]).
    pub waited: Option<String>,
    /// The PR whose hold's end carried this approval from an earlier id,
    /// when it was carried.
    pub carried: Option<String>,
    /// The approver's unlock of a root that carried this approval from an
    /// earlier id (the root), when it was carried so.
    #[serde(default)]
    pub unlocked: Option<String>,
}

/// The approval id of `basis` at `head` onto the base commit `base_sha`.
///
/// It is the first 16 hex of SHA-256 over the three and the number of the
/// PR's selection, `selection`. The number keeps a head the PR returns to (a force-push back) from
/// getting an id a push made void.
#[must_use]
pub fn approval_id(basis: &str, head: &str, base_sha: &str, selection: u64) -> String {
    let text = format!("root-approval\n{basis}\n{head}\n{base_sha}\n{selection}\n");
    hex16(&text)
}

/// The first 16 hex of SHA-256 over `text`.
pub(crate) fn hex16(text: &str) -> String {
    let digest = crate::assets::sha256(text.as_bytes());
    digest.trim_start_matches("sha256:")[..16].to_owned()
}

/// The PR's record and its generation; `None` when it has none.
///
/// # Errors
///
/// When the Store fails or the record does not parse.
pub fn read(store: &dyn Store, basis: &Basis) -> Result<Option<(u64, RootPr)>, StoreError> {
    let key = format!("{ROOT_PRS}{}", pr_id(basis));
    let Some(record) = store.get(&key)? else {
        return Ok(None);
    };
    let pr =
        serde_json::from_slice(&record.value).map_err(|e| StoreError::Io(format!("{key}: {e}")))?;
    Ok(Some((record.generation, pr)))
}

/// Writes `pr` if its record is still at `generation` (0: only if absent):
/// `false` when another write came first.
fn put(store: &dyn Store, basis: &Basis, pr: &RootPr, generation: u64) -> Result<bool, StoreError> {
    let key = format!("{ROOT_PRS}{}", pr_id(basis));
    let value = serde_json::to_vec(pr).expect("a record serializes");
    match store.put(&key, &value, generation) {
        Ok(_) => Ok(true),
        Err(StoreError::Conflict(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Makes the PR's reply owe what `pr` shows: its record is made (unclaimed,
/// not shown) when it has none, else given the body of `pr` and marked not
/// shown when it shows another; a publisher then posts or edits it. Only a
/// record that selected a root once ([`RootPr::replied`]) is given one.
///
/// # Errors
///
/// When the Store fails.
pub(crate) fn owe_reply(
    store: &dyn Store,
    basis: &Basis,
    pr: &RootPr,
    now: &str,
) -> Result<(), StoreError> {
    let id = reply_id(basis);
    let body = reply_body(store, pr, &basis.repo)?;
    // a write that lost to another is left to the publisher, which
    // computes the body again from the PR's record
    for _ in 0..3 {
        let written = match replies::read(store, &id)? {
            None => replies::put(store, &fresh(&id, pr, body.clone(), now), 0)?,
            Some((_, reply)) if reply.body == body => return Ok(()),
            Some((generation, mut reply)) => {
                (reply.body, reply.shown) = (body.clone(), false);
                replies::put(store, &reply, generation)?
            }
        };
        if written.is_some() {
            return Ok(());
        }
    }
    Ok(())
}

/// The body of `pr`'s reply ([`body`]), with the holds of its repository's
/// roots as the Store holds them now.
///
/// # Errors
///
/// When the Store fails.
pub fn reply_body(store: &dyn Store, pr: &RootPr, repo: &str) -> Result<String, StoreError> {
    let (_, locks) = locks_read(store, repo)?;
    let mut body = body(pr, repo, &locks);
    for (root, (set, how)) in admission::stopped(store, &pr.basis, &locks)? {
        // a set of the current approval shows its own
        let shown = (pr.approved.iter().flat_map(|a| &a.sets)).any(|s| s.id == set);
        if !shown && pr.roots.contains(&root) {
            let _ = std::fmt::Write::write_fmt(
                &mut body,
                format_args!(
                    "\n`{root}`: **apply {}** (plan set `{set}`): it is not planned again, and keeps this \
                     pull request from merging, until an approver's `sandcastle unlock-root {repo} {root}`.\n",
                    reply::stopped(how)
                ),
            );
        }
    }
    if let Some((_, run)) = recovery::failed_run(store, pr)? {
        let roots: Vec<String> = run.plan.iter().map(|r| format!("`{}`", r.name)).collect();
        let id = pr.approval.as_deref().unwrap_or_default();
        let _ = std::fmt::Write::write_fmt(
            &mut body,
            format_args!(
                "\n{}: **plan failed**: {}. An approver's `sandcastle approve {id}` again, or a push, \
                 starts it afresh.\n",
                roots.join(", "),
                run.failed.unwrap_or_default()
            ),
        );
    }
    Ok(body)
}

/// A PR's roots reply, not posted yet. Its actor is none: no one command
/// is answered.
fn fresh(id: &str, pr: &RootPr, body: String, now: &str) -> Reply {
    Reply {
        request_id: id.to_owned(),
        actor: String::new(),
        surface: ROOTS.into(),
        basis: pr.basis.clone(),
        command: String::new(),
        issued_at: now.to_owned(),
        body,
        comment: None,
        staging: None,
        run: None,
        ended: false,
        shown: false,
        holder: None,
        posting: None,
        again: false,
    }
}

/// Makes every PR's reply owe its record ([`owe_reply`]), in each pass of
/// the publishers before the replies are listed: a selection recorded whose
/// reply was not (`serve` stopped between the two writes) is published by
/// the next pass, a first one posted, a later one edited in place.
///
/// # Errors
///
/// When the Store fails to list the records; a record that cannot be read
/// or owed is told and left to the next pass.
pub(crate) fn owe_replies(store: &dyn Store, now: &str) -> Result<(), StoreError> {
    // shortcut: reads every PR's record on each pass; index the PRs whose
    // reply is behind once an instance keeps many thousands of them.
    for key in store.list(ROOT_PRS)? {
        let owed = store.get(&key).and_then(|record| {
            let Some(record) = record else { return Ok(()) };
            let pr: RootPr = serde_json::from_slice(&record.value)
                .map_err(|e| StoreError::Io(format!("{key}: {e}")))?;
            if !pr.replied {
                return Ok(());
            }
            let basis = Basis::parse(&pr.basis)
                .map_err(|e| StoreError::Io(format!("{key}: {}", e.message)))?;
            owe_reply(store, &basis, &pr, now)
        });
        if let Err(e) = owed {
            eprintln!("{key}: {e}");
        }
    }
    Ok(())
}
