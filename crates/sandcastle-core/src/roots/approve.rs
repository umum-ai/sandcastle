//! An approver's approval of a PR's root approval id (`approve <id>` by
//! comment on the PR, over REST and with the CLI; never over MCP): recorded
//! on the PR's record, whose merge commit a pass then makes.

use serde::Serialize;

use crate::{
    basis::Basis,
    ops::{OpError, Ops},
    staging::rfc3339,
    store::{Store, StoreError},
};

use super::{ROOT_PRS, RootApproval, RootPr, put, read};

/// How many times an approval is recorded again when another write of the
/// PR's record came first.
const ATTEMPTS: usize = 3;

/// What an approval of a PR's root approval id answers: the PR's selection
/// it approved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RootsApproved {
    /// The approval id.
    pub id: String,
    /// The PR, `owner/repo#N`.
    pub basis: String,
    /// The head approved, and the base branch and its commit it goes onto.
    pub head: String,
    pub base: String,
    pub base_sha: String,
    /// The roots selected, in `depends_on` order.
    pub roots: Vec<String>,
    /// The approver.
    pub by: String,
}

fn refused(code: &str, message: String) -> OpError {
    OpError {
        code: code.into(),
        message,
    }
}

/// The PR whose record holds `id`, current or void.
///
/// shortcut: reads every PR's record; index the ids once an instance keeps
/// many thousands of PRs.
pub(super) fn holder(store: &dyn Store, id: &str) -> Result<Option<Basis>, StoreError> {
    for key in store.list(ROOT_PRS)? {
        let Some(record) = store.get(&key)? else {
            continue;
        };
        let pr: RootPr = serde_json::from_slice(&record.value)
            .map_err(|e| StoreError::Io(format!("{key}: {e}")))?;
        if pr.approval.as_deref() == Some(id) || pr.void.iter().any(|v| v == id) {
            let basis = Basis::parse(&pr.basis);
            return basis
                .map(Some)
                .map_err(|e| StoreError::Io(format!("{key}: {}", e.message)));
        }
    }
    Ok(None)
}

impl Ops {
    /// Approves `id` as the approver `actor` when it is a PR's root approval
    /// id (current or void): `None` when it is none, for the trust approval
    /// to take. `on` is the issue or PR a comment gave it on; none over
    /// REST and the CLI. Refused, changing nothing: `roots_unsupported` on
    /// an instance on Google Cloud, `void_approval` for an id a push or a
    /// moved base made void, `wrong_basis` for a comment on another issue
    /// or PR than the id's. Else the approval is recorded on the PR's record
    /// (again: the same answer, nothing new), its reply shows it, and the
    /// background loop runs a pass at once, which makes its merge commit.
    ///
    /// # Errors
    ///
    /// As above, `conflict` when other writes of the PR's record came first
    /// on each attempt, or the Store's failure.
    pub(crate) async fn approve_roots(
        &self,
        actor: &str,
        id: &str,
        on: Option<&Basis>,
    ) -> Result<Option<RootsApproved>, OpError> {
        let Some(basis) = holder(&*self.store, id)? else {
            return Ok(None);
        };
        let shown = format!("{}#{}", basis.repo, basis.number);
        if self.settings.cloud.gcp.is_some() {
            return Err(refused(
                "roots_unsupported",
                format!(
                    "{id} is the root approval id of {shown}: long-lived roots do not run on Google Cloud yet, \
                     so nothing is approved"
                ),
            ));
        }
        for _ in 0..ATTEMPTS {
            let Some((generation, mut pr)) = read(&*self.store, &basis)? else {
                return Ok(None);
            };
            if pr.approval.as_deref() != Some(id) {
                return Err(refused(
                    "void_approval",
                    format!(
                        "{id} is void: {shown} moved since (a push, or its base), and its roots wait for an \
                         approval under its current id"
                    ),
                ));
            }
            if let Some(on) = on.filter(|on| **on != basis) {
                return Err(refused(
                    "wrong_basis",
                    format!(
                        "{id} is the root approval id of {shown}: approve it on that pull request, not on {}#{}",
                        on.repo, on.number
                    ),
                ));
            }
            let answer = |pr: &RootPr, by: &str| RootsApproved {
                id: id.into(),
                basis: shown.clone(),
                head: pr.head.clone(),
                base: pr.base.clone(),
                base_sha: pr.base_sha.clone(),
                roots: pr.roots.clone(),
                by: by.into(),
            };
            if let Some(approved) = &pr.approved {
                // the same answer; a root run that gave up starts afresh
                if super::recovery::afresh(&*self.store, &pr)? {
                    self.roots_reply(&basis, &pr).await?;
                    self.merge_due.notify_one();
                }
                return Ok(Some(answer(&pr, &approved.by)));
            }
            pr.approved = Some(RootApproval {
                id: id.into(),
                by: actor.into(),
                at: rfc3339(self.clock.now()),
                merge: None,
                unmergeable: false,
                advancer: None,
                sets: Vec::new(),
                merged: false,
                waited: None,
                carried: None,
                unlocked: None,
            });
            // an approval of the current id: none of an earlier one carried
            pr.carry = None;
            if put(&*self.store, &basis, &pr, generation)? {
                self.roots_reply(&basis, &pr).await?;
                self.merge_due.notify_one();
                return Ok(Some(answer(&pr, actor)));
            }
        }
        Err(refused(
            "conflict",
            format!("{shown}: its record was written meanwhile on each of {ATTEMPTS} attempts"),
        ))
    }
}
