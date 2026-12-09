//! A pull request's long-lived roots (PRD §14): the roots its changed paths
//! select, its record and approval id, and the reply that shows them.
//!
//! A `pull_request` delivery (`opened`, `synchronize`) is read against the
//! config in effect (`config/current`, never a pending one): the PR's head
//! and base are read from GitHub, then its files at that head, read again
//! while the head moves, so that the head, the base and the paths recorded
//! describe one revision. The roots selected, in `depends_on` order, are
//! recorded in `root-prs/<id>` ([`RootPr`]) with an approval id bound to the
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
//! token; no branch moves. Nothing is planned yet. A PR that never selected a root has no reply.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::{
    basis::Basis,
    ops::OpError,
    providers::PULL_FILES_LIMIT,
    replies::{self, Reply, yaml},
    store::{Store, StoreError},
};

mod approve;
mod event;
mod merge;

pub use approve::RootsApproved;

pub const ROOT_PRS: &str = "root-prs/";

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
    /// made.
    pub merge: Option<String>,
    /// GitHub reported the head cannot be merged onto the base: nothing is
    /// made.
    pub unmergeable: bool,
}

/// The approval id of `basis` at `head` onto the base commit `base_sha`.
///
/// It is the first 16 hex of SHA-256 over the three and the number of the
/// PR's selection, `selection`. The number keeps a head the PR returns to (a force-push back) from
/// getting an id a push made void.
#[must_use]
pub fn approval_id(basis: &str, head: &str, base_sha: &str, selection: u64) -> String {
    let text = format!("root-approval\n{basis}\n{head}\n{base_sha}\n{selection}\n");
    crate::assets::sha256(text.as_bytes())[..16].to_owned()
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
    let body = body(pr, &basis.repo);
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

/// The reply's body for the PR's record: the roots in `depends_on` order
/// waiting for approval under the id, the void ids; a fork's refusal; or,
/// once no root is selected any more, that, with no id.
#[must_use]
pub fn body(pr: &RootPr, repo: &str) -> String {
    let short = |sha: &str| sha.chars().take(12).collect::<String>();
    let mut text = String::from("**Sandcastle: long-lived roots**\n\n");
    if pr.fork && !pr.roots.is_empty() {
        text += &yaml::<()>(Err(OpError {
            code: "fork_pr".into(),
            message: format!(
                "{} is a pull request from a fork: its roots are not planned",
                pr.basis
            ),
        }));
        return text;
    }
    let (head, base) = (short(&pr.head), short(&pr.base_sha));
    let _ = writeln!(text, "Head `{head}` onto `{}` at `{base}`.\n", pr.base);
    if pr.roots.is_empty() {
        text += "No root is selected any more: this pull request changes no root's paths at its head.\n";
    } else {
        if pr.cut {
            let _ = writeln!(
                text,
                "GitHub lists at most {PULL_FILES_LIMIT} of a pull request's files, fewer than this one changes: every root of `{repo}` is selected.\n"
            );
        }
        text += "Selected roots, in `depends_on` order:\n\n";
        for (i, root) in pr.roots.iter().enumerate() {
            let _ = writeln!(text, "{}. `{root}`", i + 1);
        }
        approval_text(&mut text, pr);
    }
    if !pr.void.is_empty() {
        let void: Vec<String> = pr.void.iter().map(|id| format!("~~`{id}`~~")).collect();
        let _ = writeln!(
            text,
            "\nVoid, made so by a push or a moved base: {}.",
            void.join(", ")
        );
    }
    text
}

/// The part of the reply that says where the PR's approval id stands:
/// waiting for an approver; approved, its merge commit to be made; made,
/// the roots waiting for their plan; or the PR unmergeable.
fn approval_text(text: &mut String, pr: &RootPr) {
    let Some(id) = &pr.approval else { return };
    let base = format!("`{}` at `{}`", pr.base, pr.base_sha);
    let _ = match &pr.approved {
        None => writeln!(
            text,
            "\nWaiting for an approver's approval under the id `{id}`."
        ),
        Some(a) if a.unmergeable => writeln!(
            text,
            "\nApproved by `{}` under the id `{id}`, but this pull request cannot be merged onto {base}: \
             GitHub reports a conflict. Nothing is planned: a push that resolves it asks for a new approval.",
            a.by
        ),
        Some(a) => match &a.merge {
            None => writeln!(
                text,
                "\nApproved by `{}` under the id `{id}`: Sandcastle makes the merge commit of the head \
                 `{}` onto {base}.",
                a.by, pr.head
            ),
            Some(merge) => writeln!(
                text,
                "\nApproved by `{}` under the id `{id}`. Merge commit `{merge}` of the head `{}` onto \
                 {base}; the base branch is not moved.\n\nThe roots wait for their plan: nothing is planned yet.",
                a.by, pr.head
            ),
        },
    };
}
