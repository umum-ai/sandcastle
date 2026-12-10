//! Whose the backend lock on a root's state is: a start of Sandcastle's own
//! that is dead and may lose it, one that may live, or anyone else's.
//!
//! Where a container's end is no proof ([`super::Holder::renews`]) each
//! start runs its tools under a user name of its own ([`user`]), which
//! `tofu` and `terraform` write into every lock they take, and keeps a
//! record of its own, `roots/run/starts/<launch key>`: its execution, and
//! its renewals for as long as its process works. The run's record tells
//! neither once a later start, or a later drift run, replaced it.

use serde::{Deserialize, Serialize};

use crate::{
    clock::Clock,
    providers::Executor,
    receipts::valid_request_id,
    store::{Store, StoreError},
};

use super::{
    LaunchMark, Run,
    keys::{LAUNCHES, ROOT_STARTS},
    lease::fresh,
    lock::{UnlockAnswer, locks_read},
};

/// How the user name of a start begins; its launch key follows.
const USER: &str = "sandcastle-";

/// The user name the start `launch` runs its tools under.
#[must_use]
pub fn user(launch: &str) -> String {
    format!("{USER}{launch}")
}

/// The record a start keeps of itself.
#[derive(Serialize, Deserialize)]
pub(super) struct Started {
    pub execution: String,
    /// Its last renewal, in seconds on the clock; none once its work failed.
    pub renewed: Option<u64>,
}

/// Whose a lock is, for a run that is to use the root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockOwner {
    /// No start of this instance, or a dead apply whose root no approver
    /// unlocked: never released.
    Kept,
    /// A start of this instance not shown dead.
    Living,
    /// A dead start whose lock may go.
    Dead,
}

fn read<T: for<'de> Deserialize<'de>>(
    store: &dyn Store,
    key: &str,
) -> Result<Option<(u64, T)>, StoreError> {
    let Some(record) = store.get(key)? else {
        return Ok(None);
    };
    let value =
        serde_json::from_slice(&record.value).map_err(|e| StoreError::Io(format!("{key}: {e}")))?;
    Ok(Some((record.generation, value)))
}

/// Writes the record of the start `launch`, which alone writes it.
pub(super) fn put(store: &dyn Store, launch: &str, start: &Started) -> Result<(), StoreError> {
    let key = format!("{ROOT_STARTS}{launch}");
    let generation = read::<Started>(store, &key)?.map_or(0, |(generation, _)| generation);
    let value = serde_json::to_vec(start).expect("a record serializes");
    store.put(&key, &value, generation).map(|_| ())
}

/// Whose the lock `who` (`<user>@<host>`) on the state of `root` (its
/// repository and name) is.
///
/// A start is dead once its last renewal is past the window and its
/// execution is not alive, whatever became of its run's record. The lock of
/// an apply goes only after an approver's `unlock-root` released `root`
/// from the very plan set it applied.
///
/// # Errors
///
/// When the Store or the `Executor` fails: nothing is shown then.
pub async fn lock_owner(
    (store, executor, clock): (&dyn Store, &dyn Executor, &dyn Clock),
    (repo, root): (&str, &str),
    who: &str,
) -> Result<LockOwner, StoreError> {
    let key = who.split_once('@').and_then(|(u, _)| u.strip_prefix(USER));
    let Some(key) = key.filter(|k| valid_request_id(k)) else {
        return Ok(LockOwner::Kept);
    };
    let Some((_, mark)) = read::<LaunchMark>(store, &format!("{LAUNCHES}{key}"))? else {
        return Ok(LockOwner::Kept);
    };
    // written before the start's first tool: without it nothing is shown
    let Some((_, start)) = read::<Started>(store, &format!("{ROOT_STARTS}{key}"))? else {
        return Ok(LockOwner::Living);
    };
    if fresh(clock.now(), start.renewed) {
        return Ok(LockOwner::Living);
    }
    let alive = executor.alive(&start.execution).await;
    if alive.map_err(|e| StoreError::Io(format!("whether {} lives: {e:#}", start.execution)))? {
        return Ok(LockOwner::Living);
    }
    if mark.kind != Run::Apply {
        return Ok(LockOwner::Dead);
    }
    let (_, locks) = locks_read(store, repo)?;
    let released = locks.unlocks.values().any(
        |answer| matches!(answer, UnlockAnswer::Released(u) if u.root == root && u.set == mark.run),
    );
    Ok(if released {
        LockOwner::Dead
    } else {
        LockOwner::Kept
    })
}
