//! The holds of a sweep record and the steps of a removal: judged against
//! the live references, marked, deleted, finished.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use crate::{
    bundles,
    staging::{BuildRef, JOURNALS, Journal, Status},
    store::{Store, StoreError},
};

use super::{REGISTRY_ANSWER, Record, Removal, put, read, records};

/// What a [`hold`] came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Held {
    Taken,
    /// A reuse refused: the artifact is to be taken as absent and made anew.
    Refused,
    /// An asset being deleted from the registry: nothing landed, and the
    /// holder waits until the record is gone.
    Deleting,
}

/// How a hold comes by its artifact.
#[derive(Debug, Clone, Copy)]
pub enum Take<'a> {
    /// The `builds/` entry or the bundle `key`, read at `generation`.
    Reuse(&'a str, u64),
    /// Made anew (a build, with the tag it issued, or a bundle written).
    Made(Option<&'a str>),
}

/// Takes the hold of `by` on the record `key` of `artifact`.
///
/// It clears the time the artifact was found unreferenced. A reuse is refused when no
/// record is left, or when a removal took exactly what it read. What is
/// made anew always gets its hold, and outlives a removal, which removes
/// only what it saw: its tag is taken off the removal's. No hold lands on a
/// record *deleting*.
///
/// # Errors
///
/// When the Store fails or the record does not parse.
pub fn hold(
    store: &dyn Store,
    key: &str,
    artifact: &str,
    by: &BuildRef,
    take: Take,
) -> Result<Held, StoreError> {
    loop {
        let (generation, mut record) = match (read(store, key)?, take) {
            (Some((_, record)), _) if record.deleting.is_some() => return Ok(Held::Deleting),
            (Some(found), _) => found,
            // only a removal that finished leaves none behind a reusable key
            (None, Take::Reuse(..)) => return Ok(Held::Refused),
            (None, Take::Made(_)) => {
                let artifact = artifact.to_owned();
                (
                    0,
                    Record {
                        artifact,
                        ..Record::default()
                    },
                )
            }
        };
        match take {
            Take::Reuse(k, g) => {
                let taken = record.removing.as_ref().and_then(|r| r.keys.get(k)) == Some(&g);
                // Read after the record: a removal deletes `k` only after its
                // mark, which the put below then loses. Changed or gone, it is
                // no longer what was read (a removal ended, and the record is
                // one made anew since).
                if taken || store.get(k)?.map(|v| v.generation) != Some(g) {
                    return Ok(Held::Refused);
                }
            }
            Take::Made(tag) => {
                if let Some(tag) = tag {
                    record.tags.insert(tag.to_owned());
                    if let Some(removal) = &mut record.removing {
                        removal.tags.remove(tag);
                    }
                }
            }
        }
        record.since = None;
        let seq = record.holds.entry(by.name.clone()).or_default();
        *seq = (*seq).max(by.seq);
        record.last = Some(by.clone());
        if put(store, key, &record, generation)? {
            return Ok(Held::Taken);
        }
    }
}

/// What a live incarnation references, read once per pass from its
/// journal.
#[derive(Default)]
pub(super) struct Live {
    /// The newest seq of it that ended `ready`: a hold of an earlier seq no
    /// longer counts.
    ready: u64,
    pub(super) bundles: BTreeSet<String>,
    pub(super) images: BTreeSet<String>,
    pub(super) assets: BTreeSet<String>,
}

impl Live {
    /// Every staging not destroyed: its incarnation and what it references
    /// (the bundles its journal lists, and what they name).
    pub(super) fn read(store: &dyn Store) -> Result<BTreeMap<String, Self>, StoreError> {
        let mut live = BTreeMap::new();
        for key in store.list(JOURNALS)? {
            let Some(record) = store.get(&key)? else {
                continue;
            };
            let journal: Journal = serde_json::from_slice(&record.value)
                .map_err(|e| StoreError::Io(format!("{key}: {e}")))?;
            if journal.result.status == Status::Destroyed {
                continue;
            }
            let inc = journal.incarnation();
            let mut refs = Self {
                ready: journal.ready,
                ..Self::default()
            };
            let pending = journal.pending.iter().map(|p| &p.bundle);
            for digest in journal.bundles.iter().chain(&journal.good).chain(pending) {
                if refs.bundles.insert(digest.clone())
                    && let Ok(bundle) = bundles::read(store, &inc, digest)
                {
                    refs.images.extend(bundle.inputs.images.into_values());
                    refs.assets.extend(bundle.inputs.assets.into_values());
                }
            }
            live.insert(inc, refs);
        }
        Ok(live)
    }

    /// Named by the journal (`by_journal`), or held by a seq no later seq
    /// that ended `ready` supersedes.
    fn referenced(&self, record: &Record, by_journal: &BTreeSet<String>) -> bool {
        by_journal.contains(&record.artifact) || record.holds.values().any(|s| *s >= self.ready)
    }
}

/// The incarnation one part of a sweep works on: what it references while
/// it lives; destroyed, everything of it goes at once.
pub(super) struct Of<'a> {
    pub(super) inc: &'a str,
    pub(super) live: Option<&'a Live>,
}

impl Of<'_> {
    pub(super) const fn verb(&self) -> &'static str {
        if self.live.is_some() {
            "swept"
        } else {
            "removed"
        }
    }

    /// Whose a line says it was: its last holder, or the destroyed
    /// incarnation.
    pub(super) fn whose(&self, last: Option<&BuildRef>) -> String {
        if self.live.is_some() {
            return holder(last);
        }
        match self.inc.rsplit_once('-') {
            Some((name, seq)) => format!("of staging {name} created at seq {seq}"),
            None => format!("of {}", self.inc),
        }
    }

    pub(super) fn refs(
        &self,
        pick: fn(&Live) -> &BTreeSet<String>,
    ) -> Option<(&Live, &BTreeSet<String>)> {
        self.live.map(|l| (l, pick(l)))
    }
}

/// Whether the record `key` is to be removed now (unreferenced for more
/// than `grace`, or of a destroyed incarnation: `live` is `None`), or is
/// being removed (by a pass that may not have finished); else it records
/// what it found: the time it was first found unreferenced, or that it is
/// referenced again.
pub(super) fn judge(
    store: &dyn Store,
    key: &str,
    live: Option<(&Live, &BTreeSet<String>)>,
    now: Duration,
    grace: Duration,
) -> Result<Option<(u64, Record)>, StoreError> {
    let Some((generation, mut record)) = read(store, key)? else {
        return Ok(None);
    };
    if record.removing.is_some() {
        return Ok(Some((generation, record)));
    }
    let Some((live, by_journal)) = live else {
        return Ok(Some((generation, record)));
    };
    if live.referenced(&record, by_journal) {
        if record.since.take().is_some() {
            put(store, key, &record, generation)?;
        }
        return Ok(None);
    }
    match record.since {
        None => {
            // No hold counts: none ever will again.
            record.holds.clear();
            record.since = Some(now);
            put(store, key, &record, generation)?;
            Ok(None)
        }
        Some(since) if now.saturating_sub(since) > grace => Ok(Some((generation, record))),
        Some(_) => Ok(None),
    }
}

/// Whether something of the incarnation is to be removed now: whatever is
/// left of a destroyed one; of a live one, a record due or marked
/// ([`judge`], which records `since` as a removing pass does, so every
/// record is judged).
pub(super) fn owed(
    store: &dyn Store,
    of: &Of<'_>,
    now: Duration,
    grace: Duration,
) -> Result<bool, StoreError> {
    // listed only because a sweep record, a build entry or a bundle is left
    if of.live.is_none() {
        return Ok(true);
    }
    let kinds = [
        ("bundles", of.refs(|l| &l.bundles)),
        ("images", of.refs(|l| &l.images)),
        ("assets", of.refs(|l| &l.assets)),
    ];
    let mut owed = false;
    for (kind, refs) in kinds {
        for key in store.list(&records(of.inc, kind))? {
            owed |= judge(store, &key, refs, now, grace)?.is_some();
        }
    }
    Ok(owed)
}

/// Marks `record` removing `tags` and what `keys` read, conditional on the
/// generation it was judged at: `false` when a hold or another pass came first. A
/// record already marked is resumed as it is.
pub(super) fn mark(
    store: &dyn Store,
    key: &str,
    generation: u64,
    record: &mut Record,
    tags: BTreeSet<String>,
    keys: impl FnOnce() -> Result<BTreeMap<String, u64>, StoreError>,
) -> Result<bool, StoreError> {
    if record.removing.is_some() {
        return Ok(true);
    }
    // Read before the mark: what is written after it comes after a hold.
    let keys = keys()?;
    record.removing = Some(Removal {
        at: generation,
        tags,
        keys,
        last: record.last.clone(),
    });
    record.holds.clear();
    put(store, key, record, generation)
}

/// Deletes `key` at `generation`: `false` when it changed or is gone (another
/// pass removed it, or it was made anew).
pub(super) fn delete(store: &dyn Store, key: &str, generation: u64) -> Result<bool, StoreError> {
    match store.delete(key, generation) {
        Ok(()) => Ok(true),
        Err(StoreError::Conflict(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Deletes what the removal saw, a line for each delete this pass won.
pub(super) fn remove_keys(
    store: &dyn Store,
    removal: &Removal,
    line: impl Fn(&str) -> String,
    whose: impl Fn(Option<&BuildRef>) -> String,
    done: &mut Vec<String>,
) -> Result<(), StoreError> {
    for (key, at) in &removal.keys {
        if delete(store, key, *at)? {
            done.push(format!("{}; {}", line(key), whose(removal.last.as_ref())));
        }
    }
    Ok(())
}

/// Ends the removal `at` of the record `key`: it is deleted, or, held anew
/// since its mark, kept without the mark. The removal when this pass ended
/// it; a later removal of the same record is left to the pass that has it.
pub(super) fn finish(store: &dyn Store, key: &str, at: u64) -> Result<Option<Removal>, StoreError> {
    loop {
        let Some((generation, mut record)) = read(store, key)? else {
            return Ok(None);
        };
        let Some(removal) = record.removing.take_if(|r| r.at == at) else {
            return Ok(None);
        };
        let ended = if record.holds.is_empty() {
            delete(store, key, generation)?
        } else {
            put(store, key, &record, generation)?
        };
        if ended {
            return Ok(Some(removal));
        }
    }
}

pub(super) fn no_answer() -> anyhow::Error {
    anyhow::anyhow!(
        "the registry gave no answer within {}s",
        REGISTRY_ANSWER.as_secs()
    )
}

pub(super) fn holder(last: Option<&BuildRef>) -> String {
    last.map_or_else(
        || "no holder on record".into(),
        |by| format!("last held by {} seq {}", by.name, by.seq),
    )
}
