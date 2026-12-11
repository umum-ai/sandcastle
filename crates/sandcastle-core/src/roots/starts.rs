//! Whose the backend lock on a root's state is: a start of Sandcastle's own
//! that is dead and may lose it, one that may live, or anyone else's.
//!
//! Where a container's end is no proof ([`super::Holder::renews`]) each
//! start runs its tools under a user name of its own ([`user`]), which
//! `tofu` and `terraform` write into every lock they take, and keeps a
//! record of its own, `roots/run/starts/<launch key>`: its execution, and
//! its renewals for as long as its process works. The run's record tells
//! neither once a later start, or a later drift run, replaced it.

use std::future::ready;

use serde::{Deserialize, Serialize};

use crate::{
    again,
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
pub struct Started {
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

/// The generation of the record of the start `launch` (0: none yet).
pub(super) fn generation(store: &dyn Store, launch: &str) -> Result<u64, StoreError> {
    let start = read::<Started>(store, &format!("{ROOT_STARTS}{launch}"))?;
    Ok(start.map_or(0, |(generation, _)| generation))
}

/// Writes the record of the start `launch`, read at `generation`. The start
/// alone writes it: a write that came first is its own, as new.
pub(super) fn put(
    store: &dyn Store,
    launch: &str,
    start: &Started,
    generation: u64,
) -> Result<(), StoreError> {
    let key = format!("{ROOT_STARTS}{launch}");
    let value = serde_json::to_vec(start).expect("a record serializes");
    match store.put(&key, &value, generation) {
        Ok(_) | Err(StoreError::Conflict(_)) => Ok(()),
        Err(e) => Err(e),
    }
}

/// Whose the lock `who` (`<user>@<host>`) on the state of `root` (its
/// repository and name) is.
///
/// A start is dead once its last renewal is past the window and its
/// execution is not alive, whatever became of its run's record. These
/// questions may take minutes, so its renewal counts as it stands after the
/// last of the others. The lock of an apply goes only after an approver's
/// `unlock-root` released `root` from the very plan set it applied. An
/// `Executor` that does not tell shows nothing: the lock is kept.
///
/// # Errors
///
/// When the Store fails, as at any call of the run that asks
/// ([`again::stored`]).
pub async fn lock_owner(
    (store, executor, clock): (&dyn Store, &dyn Executor, &dyn Clock),
    (repo, root): (&str, &str),
    who: &str,
) -> Result<LockOwner, StoreError> {
    let key = who.split_once('@').and_then(|(u, _)| u.strip_prefix(USER));
    let Some(key) = key.filter(|k| valid_request_id(k)) else {
        return Ok(LockOwner::Kept);
    };
    let key_of_mark = format!("{LAUNCHES}{key}");
    let mark = || ready(read::<LaunchMark>(store, &key_of_mark));
    let Some((_, mark)) = again::stored("reading the mark of a lock's owner", mark).await? else {
        return Ok(LockOwner::Kept);
    };
    let key_of_start = format!("{ROOT_STARTS}{key}");
    let start = || ready(read::<Started>(store, &key_of_start));
    let start = || again::stored("reading the record of a lock's owner", start);
    // written before the start's first tool: without it nothing is shown
    let Some((_, owner)) = start().await? else {
        return Ok(LockOwner::Living);
    };
    if fresh(clock.now(), owner.renewed) {
        return Ok(LockOwner::Living);
    }
    match executor.alive(&owner.execution).await {
        Ok(false) => {}
        Ok(true) => return Ok(LockOwner::Living),
        Err(e) => {
            eprintln!("the lock of {who} on the state of {root}: {e:#}");
            return Ok(LockOwner::Kept);
        }
    }
    if mark.kind == Run::Apply {
        let locks = || ready(locks_read(store, repo));
        let (_, locks) = again::stored("reading the unlocks of the roots", locks).await?;
        let released = locks.unlocks.values().any(|answer| {
            matches!(answer, UnlockAnswer::Released(u) if u.root == root && u.set == mark.run)
        });
        if !released {
            return Ok(LockOwner::Kept);
        }
    }
    Ok(match start().await? {
        Some((_, owner)) if !fresh(clock.now(), owner.renewed) => LockOwner::Dead,
        _ => LockOwner::Living,
    })
}
