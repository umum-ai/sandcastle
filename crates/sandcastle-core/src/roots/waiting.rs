//! A PR whose roots wait for another PR's hold ([`super::lock`]): a pass
//! records the holder on its current approval while a root waits, and an
//! approval carried over a moved base ([`super::Carry`]) is recorded once
//! the hold ends, or once an approver's unlock released a root this PR
//! held at its current id, with no new command.

use crate::{
    basis::Basis,
    ops::{OpError, Ops},
    staging::rfc3339,
};

use super::{
    RootApproval,
    lock::{locks_read, waits},
    put, read,
};

impl Ops {
    /// Records whom `basis`'s current approval waits for, and carries an
    /// approval once the hold it waited for ended: a line when one was.
    pub(super) async fn hold_waits(&self, basis: &Basis) -> Result<Vec<String>, OpError> {
        let Some((generation, mut pr)) = read(&*self.store, basis)? else {
            return Ok(Vec::new());
        };
        let (_, locks) = locks_read(&*self.store, &basis.repo)?;
        let holder = waits(&pr, &locks).into_values().next();
        if let Some(carry) = pr.carry.clone() {
            let Some(id) = pr.approval.clone().filter(|_| pr.approved.is_none()) else {
                return Ok(Vec::new());
            };
            // carried by the end of the hold it waited for, or by an
            // approver's unlock of a root this PR held, made at this id
            let unlock = (pr.roots.iter())
                .filter_map(|r| locks.roots.get(r)?.released.as_ref())
                .find(|u| u.pr == pr.basis && u.approval.as_ref() == Some(&id));
            let by = match (&carry.holder, unlock) {
                (_, Some(u)) => format!("the unlock of `{}` by `{}`", u.root, u.by),
                (Some(h), None) if holder.is_none() => format!("the end of the hold of {h}"),
                _ => return Ok(Vec::new()),
            };
            // carried only to the head it approved, and a selection
            // holding no root it did not
            let same = carry.head == pr.head && pr.roots.iter().all(|r| carry.roots.contains(r));
            pr.carry = None;
            let line = if same {
                let (approver, carried, unlocked) = match unlock {
                    Some(u) => (u.by.clone(), None, Some(u.root.clone())),
                    None => (carry.by.clone(), carry.holder.clone(), None),
                };
                pr.approved = Some(RootApproval {
                    id: id.clone(),
                    by: approver.clone(),
                    at: rfc3339(self.clock.now()),
                    merge: None,
                    unmergeable: false,
                    sets: Vec::new(),
                    merged: false,
                    advancer: None,
                    waited: None,
                    carried,
                    unlocked,
                });
                format!(
                    "{}: {by}: the approval {} is carried to {id}, by `{approver}`",
                    pr.basis, carry.approval
                )
            } else {
                format!(
                    "{}: {by}: a push or a new root since the approval {} asks for a new one",
                    pr.basis, carry.approval
                )
            };
            if !put(&*self.store, basis, &pr, generation)? {
                return Ok(Vec::new());
            }
            self.roots_reply(basis, &pr).await?;
            self.merge_due.notify_one();
            return Ok(vec![line]);
        }
        let Some(approved) = pr.approved.as_ref() else {
            return Ok(Vec::new());
        };
        let current = pr.approval.as_deref() == Some(approved.id.as_str()) && !approved.merged;
        if !current || approved.waited == holder {
            return Ok(Vec::new());
        }
        if holder.is_none() {
            // the hold ended: a merge of the holder moved the base before
            // its hold was released, so a moved base is found first and
            // carries the approval
            if let Some(lines) = self.moved(basis, &pr, generation).await? {
                return Ok(lines);
            }
        }
        pr.approved.as_mut().expect("approved").waited = holder;
        put(&*self.store, basis, &pr, generation)?;
        Ok(Vec::new())
    }
}
