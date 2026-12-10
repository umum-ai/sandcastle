//! A root's lock: the one PR that holds it, from the admission of an apply
//! of a set holding it to that PR's recorded merge, or an approver's
//! `unlock`.
//!
//! The holds of a repository's roots are one record,
//! `roots/holds/<owner>.<repo>`, so an admission takes every root of its set
//! in one write conditional on the generation read: two admissions sharing a
//! root never both hold it, and a refused or stopped one holds none. A PR's
//! roots are all of its own repository. Each root also counts the
//! admissions that ever took it ([`RootLock::taken`]): a plan made before
//! another admission took one of its roots is stale and never applied.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{
    ops::OpError,
    store::{Store, StoreError},
};

use super::{ApplyState, RootPr, keys::ROOT_LOCKS};

/// The holds of one repository's roots.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RootLocks {
    pub roots: BTreeMap<String, RootLock>,
    /// The answer of each approver's `unlock` of a root here, by its
    /// approver and command ([`RootLocks::answer`]): a release is written
    /// with it, a refusal before it is answered, so the command replayed
    /// answers it again and changes nothing.
    #[serde(default)]
    pub unlocks: BTreeMap<String, UnlockAnswer>,
}

/// The first answer of an `unlock` of a root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnlockAnswer {
    Released(RootUnlocked),
    /// Refused as the holds then stood (`root_not_held`, `root_applying`).
    Refused {
        code: String,
        message: String,
    },
}

impl UnlockAnswer {
    /// The answer as the command gives it.
    ///
    /// # Errors
    ///
    /// The refusal recorded.
    pub fn given(&self) -> Result<RootUnlocked, OpError> {
        match self {
            Self::Released(unlocked) => Ok(unlocked.clone()),
            Self::Refused { code, message } => Err(OpError {
                code: code.clone(),
                message: message.clone(),
            }),
        }
    }
}

/// One root's lock.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RootLock {
    /// How many admissions took it and unlocks released it: a plan records
    /// the count it was made at, and one made before a later admission or
    /// unlock is stale (its set id never comes again).
    pub taken: u64,
    /// The PR holding it, if one does.
    pub hold: Option<Hold>,
    /// The last approver's `unlock` of it, if any.
    #[serde(default)]
    pub released: Option<RootUnlocked>,
}

/// What an approver's `unlock` of a root released, its answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RootUnlocked {
    /// The root's repository and name.
    pub repo: String,
    pub root: String,
    /// The PR that held it (`owner/repo#N`) and the plan set whose
    /// admission took it.
    pub pr: String,
    pub set: String,
    /// The approver, and when.
    pub by: String,
    pub at: String,
    /// The PR is open and its apply of the root failed or was interrupted,
    /// or it reads `applied_unmerged`: the root is planned again for it, the
    /// unlock being the approver's authority.
    pub replanned: bool,
    /// The PR's approval id when it was released: an approval of an
    /// earlier id is carried to it when only the base moved.
    pub approval: Option<String>,
}

/// A PR's hold of a root, taken by the admission of an apply of `set`.
///
/// It holds the admission itself (its command, approver and time), so the
/// one write of the holds is its commit point and the apply's record is
/// made from it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hold {
    /// `owner/repo#N` of the PR holding it.
    pub pr: String,
    /// The plan set whose admission took it.
    pub set: String,
    /// The approval the set is of, and the roots the admission took, in
    /// `depends_on` order.
    pub approval: String,
    pub roots: Vec<String>,
    pub request: String,
    pub by: String,
    pub at: String,
}

impl RootLocks {
    /// The first answer of the `unlock` `request` (`<surface>-<request
    /// id>`) of the approver `by`, if it was answered.
    #[must_use]
    pub fn answer(&self, by: &str, request: &str) -> Option<&UnlockAnswer> {
        self.unlocks.get(&unlock_key(by, request))
    }

    /// The hold of `root`, if any.
    #[must_use]
    pub fn hold(&self, root: &str) -> Option<&Hold> {
        self.roots.get(root).and_then(|l| l.hold.as_ref())
    }

    /// The hold of `root` by another PR than `pr`, if any.
    #[must_use]
    pub fn other(&self, root: &str, pr: &str) -> Option<&Hold> {
        self.hold(root).filter(|h| h.pr != pr)
    }

    /// How many admissions took `root`.
    #[must_use]
    pub fn taken(&self, root: &str) -> u64 {
        self.roots.get(root).map_or(0, |l| l.taken)
    }
}

/// The key of an `unlock` among [`RootLocks::unlocks`]: a login holds no
/// space.
pub(super) fn unlock_key(by: &str, request: &str) -> String {
    format!("{by} {request}")
}

fn key(repo: &str) -> String {
    format!("{ROOT_LOCKS}{}", repo.replacen('/', ".", 1))
}

/// The holds of `repo`'s roots and their generation (0: none recorded).
///
/// # Errors
///
/// When the Store fails or the record does not parse.
pub fn locks_read(store: &dyn Store, repo: &str) -> Result<(u64, RootLocks), StoreError> {
    let key = key(repo);
    let Some(record) = store.get(&key)? else {
        return Ok((0, RootLocks::default()));
    };
    let locks =
        serde_json::from_slice(&record.value).map_err(|e| StoreError::Io(format!("{key}: {e}")))?;
    Ok((record.generation, locks))
}

/// Writes `locks` if the record is still at `generation` (0: only if
/// absent): `false` when another write came first.
pub(super) fn locks_put(
    store: &dyn Store,
    repo: &str,
    locks: &RootLocks,
    generation: u64,
) -> Result<bool, StoreError> {
    let value = serde_json::to_vec(locks).expect("a record serializes");
    match store.put(&key(repo), &value, generation) {
        Ok(_) => Ok(true),
        Err(StoreError::Conflict(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Releases every hold of `pr` (`owner/repo#N`) in `repo`: whether one was
/// released. Its merge was recorded; a write that lost is read again.
///
/// # Errors
///
/// When the Store fails.
pub(super) fn release(store: &dyn Store, repo: &str, pr: &str) -> Result<bool, StoreError> {
    loop {
        let (generation, mut locks) = locks_read(store, repo)?;
        let mut released = false;
        for lock in locks.roots.values_mut() {
            if lock.hold.as_ref().is_some_and(|h| h.pr == pr) {
                (lock.hold, released) = (None, true);
            }
        }
        if !released || locks_put(store, repo, &locks, generation)? {
            return Ok(released);
        }
    }
}

/// The selected roots of `pr` an approver's unlock released from it to be
/// planned again: its last apply of each failed or was interrupted (the
/// latest set with an apply holding it reads so) and the unlock came after.
#[must_use]
pub fn reopened(pr: &RootPr, locks: &RootLocks) -> Vec<String> {
    let sets = pr.approved.iter().flat_map(|a| &a.sets);
    let last_apply = |name: &str| {
        (sets.clone().filter_map(|s| s.apply.as_ref()))
            .filter_map(|v| v.roots.iter().find(|r| r.root == name))
            .next_back()
            .map(|r| r.state)
    };
    (pr.roots.iter())
        .filter(|r| {
            let lock = locks.roots.get(*r);
            let released = lock.and_then(|l| l.released.as_ref());
            released.is_some_and(|u| u.pr == pr.basis && u.replanned)
                && lock
                    .and_then(|l| l.hold.as_ref())
                    .is_none_or(|h| h.pr != pr.basis)
                && last_apply(r).is_some_and(ApplyState::stopped)
        })
        .cloned()
        .collect()
}

/// The selected roots of `pr` that wait for another PR's hold, each with
/// that PR (`owner/repo#N`).
///
/// A root another PR holds, not applied by the PR's current approval,
/// waits, and so does every selected root following one that waits.
#[must_use]
pub fn waits(pr: &RootPr, locks: &RootLocks) -> BTreeMap<String, String> {
    let applied = |name: &str| {
        let sets = pr.approved.iter().flat_map(|a| &a.sets);
        (sets.filter_map(|s| s.apply.as_ref()))
            .flat_map(|v| &v.roots)
            .any(|r| r.root == name && r.state == ApplyState::Applied)
    };
    let mut waits = BTreeMap::new();
    // `defined` is in `depends_on` order: an upstream root comes first
    for root in &pr.defined {
        if applied(&root.name) {
            continue;
        }
        let holder = (locks.other(&root.name, &pr.basis).map(|h| h.pr.clone()))
            .or_else(|| (root.depends_on.iter()).find_map(|u| waits.get(u)).cloned());
        if let Some(holder) = holder {
            waits.insert(root.name.clone(), holder);
        }
    }
    waits
}
