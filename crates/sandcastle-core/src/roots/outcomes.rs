//! What the applies of a PR's roots have recorded, published on the PR's
//! record or not yet. An apply run writes each root's outcome before it
//! begins the next root, and that outcome counts from then on: whatever
//! takes the PR's selection again, or records it merged by hand, reads it
//! here.

use crate::{
    basis::Basis,
    ops::{OpError, Ops},
    store::{Store, StoreError},
};

use super::{
    ApplyState, RootPr, Unmerged,
    admission::{admission_of, stopped},
    apply::apply_read,
    lock::{RootLocks, locks_read},
    put, read,
    run::saved_set,
};

/// `pr` with the applies of its sets as recorded now.
///
/// # Errors
///
/// When the Store fails or a record does not parse.
pub(super) fn recorded(store: &dyn Store, mut pr: RootPr) -> Result<RootPr, StoreError> {
    for set in pr.approved.iter_mut().flat_map(|a| &mut a.sets) {
        if let Some((_, apply)) = apply_read(store, &set.id)? {
            set.apply = Some(apply.view());
        }
    }
    Ok(pr)
}

/// The roots applied on a merge commit the base never reached, were the
/// selection of `pr` ([`recorded`]) taken again now: those of its earlier
/// approvals, also one whose apply went on after its approval went void
/// (the PR holds the root by that apply still), and those applied under its
/// current one unless Sandcastle recorded it merged; a root's latest apply
/// wins.
///
/// # Errors
///
/// When the Store fails or a record does not parse.
pub(super) fn carried(
    store: &dyn Store,
    pr: &RootPr,
    locks: &RootLocks,
) -> Result<Vec<Unmerged>, StoreError> {
    let mut unmerged = pr.unmerged.clone();
    let mut add = |one: Unmerged| {
        unmerged.retain(|u| u.root != one.root);
        unmerged.push(one);
    };
    late(store, pr, locks)?.into_iter().for_each(&mut add);
    let current = (pr.approved.as_ref())
        .filter(|a| !a.merged && pr.approval.as_deref() == Some(a.id.as_str()));
    for set in current.iter().flat_map(|a| &a.sets) {
        if let Some(view) = &set.apply {
            for root in view.roots.iter().filter(|r| r.state == ApplyState::Applied) {
                add(Unmerged {
                    root: root.root.clone(),
                    set: set.id.clone(),
                    merge: set.merge.clone(),
                    by: view.by.clone(),
                    link: root.link.clone(),
                });
            }
        }
    }
    Ok(unmerged)
}

/// The roots `pr` holds by an apply of no current approval of it that
/// applied them, its record not showing so.
fn late(store: &dyn Store, pr: &RootPr, locks: &RootLocks) -> Result<Vec<Unmerged>, StoreError> {
    let mut found = Vec::new();
    for (root, lock) in &locks.roots {
        let Some(hold) = lock.hold.as_ref().filter(|h| h.pr == pr.basis) else {
            continue;
        };
        let shown = |u: &Unmerged| u.root == *root && u.set == hold.set;
        if pr.unmerged.iter().any(shown) {
            continue;
        }
        let (Some((_, apply)), Some(set)) = (
            admission_of(store, &hold.set)?,
            saved_set(store, &hold.set)?,
        ) else {
            continue;
        };
        let applied = (apply.roots.iter())
            .find(|r| r.root == *root && r.state == ApplyState::Applied)
            .filter(|_| pr.approval.as_ref() != Some(&apply.admission.approval));
        if let Some(applied) = applied {
            found.push(Unmerged {
                root: root.clone(),
                set: hold.set.clone(),
                merge: set.merge,
                by: apply.admission.by,
                link: applied.link.clone(),
            });
        }
    }
    Ok(found)
}

impl Ops {
    /// Shows on `basis`'s record what an apply voided by a push or a moved
    /// base recorded since the PR's selection was taken: a root it applied
    /// reads `applied_unmerged`. A root it applied, failed or left interrupted that
    /// the selection left out is selected again with the PR's own.
    pub(super) async fn late_outcomes(&self, basis: &Basis) -> Result<Vec<String>, OpError> {
        let Some((generation, mut pr)) = read(&*self.store, basis)? else {
            return Ok(Vec::new());
        };
        let (_, locks) = locks_read(&*self.store, &basis.repo)?;
        let late = late(&*self.store, &pr, &locks)?;
        let held = stopped(&*self.store, &pr.basis, &locks)?;
        let Some(config) = self.current()? else {
            return Ok(Vec::new());
        };
        // a root the config has no more is never selected
        let known = |r: &String| config.roots.all().iter().any(|root| &root.name == r);
        let mut names = late.iter().map(|u| &u.root).chain(held.keys());
        let line = format!("{}: an apply of a void approval ended: ", pr.basis);
        if names.any(|r| known(r) && !pr.roots.contains(r)) {
            let taken = self.select(&config, basis, &pr.head, Some(generation));
            let taken = taken.await?;
            let line = line + "its roots are selected again";
            return Ok(taken.then_some(line).into_iter().collect());
        }
        if late.is_empty() {
            return Ok(Vec::new());
        }
        pr.unmerged = carried(
            &*self.store,
            &RootPr {
                approved: None,
                ..pr.clone()
            },
            &locks,
        )?;
        if !put(&*self.store, basis, &pr, generation)? {
            return Ok(Vec::new());
        }
        self.roots_reply(basis, &pr).await?;
        Ok(vec![line + "what it applied reads applied_unmerged"])
    }
}
