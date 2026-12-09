//! A pull request's long-lived roots (PRD §14): the roots its changed paths
//! select, its record and approval id, and the reply that shows them.
//!
//! A `pull_request` delivery (`opened`, `synchronize`) is read against the
//! config in effect (`config/current`, never a pending one): the PR's head
//! and base are read from GitHub, then its files at that head, read again
//! while the head moves, so that the head, the base and the paths recorded
//! describe one revision. The roots selected, in `depends_on` order, are
//! recorded in `root-prs/<id>` ([`RootPr`]) with an approval id bound to the
//! head and the base's commit; a new head voids the id. A delivery whose
//! head is not the PR's current one, or whose head is recorded already,
//! changes nothing.
//!
//! The PR's reply is one record of `replies/` (surface [`ROOTS`]), posted on
//! its first selection and edited in place after by the same publishers as
//! the replies to commands (`serve`, `sandcastle reconcile`): its body is
//! computed from the PR's record ([`body`]), so a refused write is
//! published again by the next pass. A PR that never selected a root has
//! no reply.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::{
    basis::Basis,
    ops::OpError,
    providers::PULL_FILES_LIMIT,
    replies::yaml,
    store::{Store, StoreError},
};

mod event;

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
}

/// The approval id of `basis` at `head` onto the base commit `base_sha`:
/// the first 16 hex of SHA-256 over the three.
#[must_use]
pub fn approval_id(basis: &str, head: &str, base_sha: &str) -> String {
    let digest =
        crate::assets::sha256(format!("root-approval\n{basis}\n{head}\n{base_sha}\n").as_bytes());
    digest[..16].to_owned()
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
        if let Some(id) = &pr.approval {
            let _ = writeln!(
                text,
                "\nWaiting for an approver's approval under the id `{id}`."
            );
        }
    }
    if !pr.void.is_empty() {
        let void: Vec<String> = pr.void.iter().map(|id| format!("~~`{id}`~~")).collect();
        let _ = writeln!(text, "\nVoid, made so by a push: {}.", void.join(", "));
    }
    text
}
