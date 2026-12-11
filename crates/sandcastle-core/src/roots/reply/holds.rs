//! What a PR's reply says of the roots' holds ([`crate::roots::lock`]): the
//! roots that wait for another PR's hold, the roots this PR holds, and an
//! approval carried, or to be carried, by a hold's end.

use std::fmt::Write as _;

use super::Waits;
use crate::roots::{RootPr, lock::RootLocks};

/// The roots of `pr` waiting for another PR's hold, the roots it holds
/// itself, and how its approval was carried.
pub(super) fn text(text: &mut String, pr: &RootPr, locks: &RootLocks, waits: &Waits) {
    for (root, holder) in waits {
        let why = if locks.other(root, &pr.basis).is_some() {
            "which holds it"
        } else {
            "which holds a root it follows"
        };
        let _ = writeln!(
            text,
            "\n`{root}`: waits for {holder}, {why}: it is planned once that hold ends (its merge recorded, \
             or an approver's unlock), with no new command."
        );
    }
    let merged = pr.approved.as_ref().is_some_and(|a| a.merged);
    let held: Vec<String> = (pr.roots.iter())
        .filter(|r| locks.hold(r).is_some_and(|h| h.pr == pr.basis))
        .map(|r| format!("`{r}`"))
        .collect();
    if !held.is_empty() && !merged {
        let _ = writeln!(
            text,
            "\nHeld by this pull request since an approver's apply of them was admitted: {}. Another \
             pull request selecting one waits until this one's merge is recorded, or an approver unlocks \
             it.",
            held.join(", ")
        );
    }
    for root in &pr.roots {
        let lock = locks.roots.get(root);
        let Some(u) = lock
            .and_then(|l| l.released.as_ref())
            .filter(|u| u.pr == pr.basis)
        else {
            continue;
        };
        if lock
            .and_then(|l| l.hold.as_ref())
            .is_some_and(|h| h.pr == pr.basis)
        {
            continue;
        }
        let again = if u.replanned {
            ": it is planned again for this pull request on its current merge commit, with no new \
             command"
        } else {
            ""
        };
        let _ = writeln!(
            text,
            "\n`{root}`: released from this pull request by `{}`'s unlock at {}{again}.",
            u.by, u.at
        );
    }
    if pr.closed.is_some() {
        let _ = writeln!(
            text,
            "\nThis pull request was closed without merging: its base branch is not advanced, and the \
             roots it holds stay held until an approver unlocks them."
        );
    }
    if let Some(root) = pr.approved.as_ref().and_then(|a| a.unlocked.as_ref()) {
        let _ = writeln!(
            text,
            "\nThe approval was carried to this id by an approver's unlock of `{root}`: its head is the \
             one approved, and it selects no root that approval did not."
        );
    }
    if let Some(holder) = pr.approved.as_ref().and_then(|a| a.carried.as_ref()) {
        let _ = writeln!(
            text,
            "\nThe approval was carried to this id by the end of the hold of {holder}: its head is the \
             one approved, and it selects no root that approval did not."
        );
    }
}

/// The approval of an earlier id of `pr`, to be carried to its id `id`
/// once the hold its roots wait for ends: no new approval is asked for.
pub(super) fn carried(text: &mut String, pr: &RootPr, id: &str) {
    let Some((carry, holder)) = (pr.carry.as_ref()).and_then(|c| Some((c, c.holder.as_ref()?)))
    else {
        return;
    };
    let _ = writeln!(
        text,
        "\nApproved by `{}` under the id `{}`; the base moved since, while its roots waited for the hold \
         of {}. Once that hold ends, the approval is carried to the id `{id}` if the head is still `{}` \
         and no root is added; else an approver's approval is asked for.",
        carry.by, carry.approval, holder, carry.head
    );
}
