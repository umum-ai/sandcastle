//! The sweeper (`docs/system/overview.md`): the last part of every
//! reconciler pass. It removes an image Sandcastle issued tags for (those
//! tags, the `builds/<key>` entries naming its ID) and a `bundles/<digest>`
//! once it has been unreferenced for more than twice `limits.ttl`.
//!
//! Each artifact has a sweep record, `sweep/images/<id>` or
//! `sweep/bundles/<digest>` (encoded to a valid key): the holds of the
//! stagings it was given to, the tags Sandcastle issued for it, the last
//! holder, the time it was first seen unreferenced and the mark of a removal
//! in progress. Every path that gives an artifact to a journal takes a hold
//! first ([`hold`]), so a removal, marked conditional on the generation it
//! checked references against, loses to any hold taken before its mark; a
//! hold that meets the mark takes the artifact as absent and makes it anew.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use serde::{Deserialize, Serialize};

use crate::{
    builds::{self, Entry},
    bundles,
    providers::Images,
    staging::{BuildRef, JOURNALS, Journal, Status},
    store::{Store, StoreError},
};

pub const IMAGES: &str = "sweep/images/";
pub const BUNDLES: &str = "sweep/bundles/";

/// `id` as one key part: ASCII letters, digits and `-` stay, every other
/// byte becomes `_` and two hex digits (`sha256:ab` is `sha256_3aab`).
fn encode(id: &str) -> String {
    id.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' => char::from(b).to_string(),
            _ => format!("_{b:02x}"),
        })
        .collect()
}

pub fn image_key(id: &str) -> String {
    format!("{IMAGES}{}", encode(id))
}

pub fn bundle_key(digest: &str) -> String {
    format!("{BUNDLES}{}", encode(digest))
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// The image ID or the bundle digest.
    pub artifact: String,
    /// Each staging that took a hold, with the newest seq that took it: a
    /// hold counts until its staging is destroyed at a later seq.
    pub holds: BTreeMap<String, u64>,
    /// The tags Sandcastle issued for the image: the only ones removed.
    pub tags: BTreeSet<String>,
    /// The last staging and seq that took a hold.
    pub last: Option<BuildRef>,
    /// When a pass first found it unreferenced; a hold clears it.
    pub since: Option<Duration>,
    /// A removal in progress: what it saw goes, and only that.
    pub removing: Option<Removal>,
}

/// What a removal saw before its mark, which every pass that resumes it
/// removes and nothing else.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Removal {
    /// The generation of the record the mark was written at: it names this
    /// removal, as a generation is never written twice, also once the record
    /// is deleted and made again. A pass acts only on the removal it marked
    /// or resumed, never on a later one.
    pub at: u64,
    /// The issued tags still to remove; one issued again by a build is
    /// taken off.
    pub tags: BTreeSet<String>,
    /// The `builds/` entries or the bundle, at the generations read.
    pub keys: BTreeMap<String, u64>,
    /// The last holder when it was marked.
    pub last: Option<BuildRef>,
}

pub fn read(store: &dyn Store, key: &str) -> Result<Option<(u64, Record)>, StoreError> {
    let Some(record) = store.get(key)? else {
        return Ok(None);
    };
    let value =
        serde_json::from_slice(&record.value).map_err(|e| StoreError::Io(format!("{key}: {e}")))?;
    Ok(Some((record.generation, value)))
}

/// Writes `record` at `generation`; `false` when another write came first.
fn put(store: &dyn Store, key: &str, record: &Record, generation: u64) -> Result<bool, StoreError> {
    let value = serde_json::to_vec(record).expect("a sweep record serializes");
    match store.put(key, &value, generation) {
        Ok(_) => Ok(true),
        Err(StoreError::Conflict(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

/// How a hold comes by its artifact.
#[derive(Debug, Clone, Copy)]
pub enum Take<'a> {
    /// The `builds/` entry or the bundle `key`, read at `generation`.
    Reuse(&'a str, u64),
    /// Made anew (a build, with the tag it issued, or a bundle written).
    Made(Option<&'a str>),
}

/// Takes the hold of `by` on the record `key` of `artifact`; it clears the
/// time the artifact was found unreferenced. A reuse is refused (`false`:
/// the artifact is to be taken as absent and made anew) when no record is
/// left, or when a removal took exactly what it read. What is made anew
/// always gets its hold, and outlives a removal, which removes only what it
/// saw: its tag is taken off the removal's.
pub fn hold(
    store: &dyn Store,
    key: &str,
    artifact: &str,
    by: &BuildRef,
    take: Take,
) -> Result<bool, StoreError> {
    loop {
        let (generation, mut record) = match (read(store, key)?, take) {
            (Some(found), _) => found,
            // only a removal that finished leaves none behind a reusable key
            (None, Take::Reuse(..)) => return Ok(false),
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
                    return Ok(false);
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
            return Ok(true);
        }
    }
}

/// What the journals reference, read once per pass: the seq of each
/// staging's last destroy, and what the stagings not destroyed reference.
struct References {
    destroyed: BTreeMap<String, u64>,
    bundles: BTreeSet<String>,
    images: BTreeSet<String>,
}

impl References {
    fn read(store: &dyn Store) -> Result<Self, StoreError> {
        let mut refs = Self {
            destroyed: BTreeMap::new(),
            bundles: BTreeSet::new(),
            images: BTreeSet::new(),
        };
        for key in store.list(JOURNALS)? {
            let Some(record) = store.get(&key)? else {
                continue;
            };
            let journal: Journal = serde_json::from_slice(&record.value)
                .map_err(|e| StoreError::Io(format!("{key}: {e}")))?;
            let r = &journal.result;
            refs.destroyed.insert(r.name.clone(), journal.destroyed);
            if r.status == Status::Destroyed {
                continue;
            }
            let pending = journal.pending.iter().map(|p| &p.bundle);
            for digest in journal.bundles.iter().chain(&journal.good).chain(pending) {
                if refs.bundles.insert(digest.clone())
                    && let Ok(bundle) = bundles::read(store, digest)
                {
                    refs.images.extend(bundle.inputs.images.into_values());
                }
            }
        }
        Ok(refs)
    }

    /// A hold counts until its staging is destroyed at a later seq, also
    /// once the name is created again.
    fn counts(&self, name: &str, seq: u64) -> bool {
        seq > self.destroyed.get(name).copied().unwrap_or(0)
    }

    fn referenced(&self, record: &Record, by_journal: &BTreeSet<String>) -> bool {
        by_journal.contains(&record.artifact)
            || record.holds.iter().any(|(n, s)| self.counts(n, *s))
    }
}

/// Whether the record `key` is to be removed now (unreferenced for more
/// than `grace`), or is being removed (by a pass that may not have
/// finished); else it records what it found: the time it was first found
/// unreferenced, or that it is referenced again.
fn judge(
    store: &dyn Store,
    key: &str,
    refs: &References,
    by_journal: &BTreeSet<String>,
    now: Duration,
    grace: Duration,
) -> Result<Option<(u64, Record)>, StoreError> {
    let Some((generation, mut record)) = read(store, key)? else {
        return Ok(None);
    };
    if record.removing.is_some() {
        return Ok(Some((generation, record)));
    }
    if refs.referenced(&record, by_journal) {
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

/// Marks `record` removing `tags` and what `keys` read, conditional on the
/// generation it was judged at: `false` when a hold or another pass came first. A
/// record already marked is resumed as it is.
fn mark(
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
fn delete(store: &dyn Store, key: &str, generation: u64) -> Result<bool, StoreError> {
    match store.delete(key, generation) {
        Ok(()) => Ok(true),
        Err(StoreError::Conflict(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Deletes what the removal saw, a line for each delete this pass won.
fn remove_keys(
    store: &dyn Store,
    removal: &Removal,
    line: impl Fn(&str) -> String,
    done: &mut Vec<String>,
) -> Result<(), StoreError> {
    for (key, at) in &removal.keys {
        if delete(store, key, *at)? {
            done.push(format!("{}; {}", line(key), holder(&removal.last)));
        }
    }
    Ok(())
}

/// Ends the removal `at` of the record `key`: it is deleted, or, held anew
/// since its mark, kept without the mark. The removal when this pass ended
/// it; a later removal of the same record is left to the pass that has it.
fn finish(store: &dyn Store, key: &str, at: u64) -> Result<Option<Removal>, StoreError> {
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

fn holder(last: &Option<BuildRef>) -> String {
    match last {
        Some(by) => format!("last held by {} seq {}", by.name, by.seq),
        None => "no holder on record".into(),
    }
}

/// One sweep: every bundle and image due is removed, one line each (and
/// one per `builds/` entry), naming what and its last holder. An artifact
/// that fails is reported on stderr and left to a later pass.
pub async fn sweep(
    store: &dyn Store,
    images: &dyn Images,
    now: Duration,
    grace: Duration,
    done: &mut Vec<String>,
) -> Result<(), StoreError> {
    let refs = References::read(store)?;
    for key in store.list(BUNDLES)? {
        if let Err(e) = sweep_bundle(store, &key, &refs, now, grace, done) {
            eprintln!("sweeping {key}: {e}");
        }
    }
    let mut sweep = ImageSweep {
        store,
        images,
        listed: None,
        entries: None,
    };
    for key in store.list(IMAGES)? {
        if let Err(e) = sweep.image(&key, &refs, now, grace, done).await {
            eprintln!("sweeping {key}: {e:#}");
        }
    }
    Ok(())
}

fn sweep_bundle(
    store: &dyn Store,
    key: &str,
    refs: &References,
    now: Duration,
    grace: Duration,
    done: &mut Vec<String>,
) -> Result<(), StoreError> {
    let Some((generation, mut record)) = judge(store, key, refs, &refs.bundles, now, grace)? else {
        return Ok(());
    };
    let bundle = bundles::bundle_key(&record.artifact);
    let read = || {
        Ok(store
            .get(&bundle)?
            .map(|b| (bundle.clone(), b.generation))
            .into_iter()
            .collect())
    };
    if !mark(store, key, generation, &mut record, BTreeSet::new(), read)? {
        return Ok(());
    }
    let removal = record.removing.as_ref().expect("marked");
    let line = |_: &str| format!("swept bundle {}", record.artifact);
    remove_keys(store, removal, line, done)?;
    finish(store, key, removal.at)?;
    Ok(())
}

/// The image part of one sweep, with what it reads at most once a pass.
struct ImageSweep<'a> {
    store: &'a dyn Store,
    images: &'a dyn Images,
    /// This instance's images: ID → tags, listed again after an untag.
    listed: Option<BTreeMap<String, Vec<String>>>,
    /// The `builds/` entries naming each image ID, with their generations.
    entries: Option<BTreeMap<String, BTreeMap<String, u64>>>,
}

impl ImageSweep<'_> {
    async fn listed(&mut self, id: &str) -> anyhow::Result<Option<&Vec<String>>> {
        if self.listed.is_none() {
            let listed = self.images.list().await?;
            self.listed = Some(listed.into_iter().map(|i| (i.id, i.tags)).collect());
        }
        Ok(self.listed.as_ref().expect("listed").get(id))
    }

    fn entries(&mut self, id: &str) -> Result<BTreeMap<String, u64>, StoreError> {
        if self.entries.is_none() {
            let mut entries: BTreeMap<String, BTreeMap<String, u64>> = BTreeMap::new();
            for key in self.store.list("builds/")? {
                let k = &key["builds/".len()..];
                if let Some((generation, Entry::Built { digest, .. })) =
                    builds::read(self.store, k)?
                {
                    entries.entry(digest).or_default().insert(key, generation);
                }
            }
            self.entries = Some(entries);
        }
        let entries = self.entries.as_ref().expect("read");
        Ok(entries.get(id).cloned().unwrap_or_default())
    }

    async fn image(
        &mut self,
        key: &str,
        refs: &References,
        now: Duration,
        grace: Duration,
        done: &mut Vec<String>,
    ) -> anyhow::Result<()> {
        let store = self.store;
        let Some((generation, mut record)) = judge(store, key, refs, &refs.images, now, grace)?
        else {
            return Ok(());
        };
        let id = record.artifact.clone();
        // Only an image of this instance that carries tags Sandcastle
        // issued for it, and only those tags.
        let on = self.listed(&id).await?.cloned().unwrap_or_default();
        let issued: BTreeSet<_> = on.into_iter().filter(|t| record.tags.contains(t)).collect();
        if record.removing.is_none() && issued.is_empty() {
            return Ok(());
        }
        let entries = self.entries(&id)?;
        if !mark(store, key, generation, &mut record, issued, || Ok(entries))? {
            return Ok(());
        }
        let at = record.removing.as_ref().expect("marked").at;
        let tags = self.listed(&id).await?.cloned().unwrap_or_default();
        for tag in tags {
            // Only a tag this image carries when listed (also on a retry),
            // and only while this removal lists it: one a build issued again
            // since stays, and so does one of a later removal.
            // shortcut: docker removes a tag by name, not on a condition; a
            // tag moved to another image between the listing and its removal
            // goes with it.
            let still = read(store, key)?.and_then(|(_, r)| r.removing);
            if !still.is_some_and(|r| r.at == at && r.tags.contains(&tag)) {
                continue;
            }
            self.listed = None;
            if let Err(e) = self.images.untag(&tag).await {
                anyhow::bail!("image {id}: untagging {tag}: {e:#}; a later pass tries again");
            }
        }
        let removal = record.removing.as_ref().expect("marked");
        let line = |entry: &str| format!("swept {entry} (image {id})");
        remove_keys(store, removal, line, done)?;
        let Some(removal) = finish(store, key, at)? else {
            return Ok(());
        };
        let untagged: Vec<_> = removal.tags.iter().map(String::as_str).collect();
        let holder = holder(&removal.last);
        let kept: Vec<_> = (self.listed(&id).await?.into_iter().flatten())
            .filter(|t| !removal.tags.contains(*t))
            .map(String::as_str)
            .collect();
        done.push(if kept.is_empty() {
            format!(
                "swept image {id} (untagged {}); {holder}",
                untagged.join(", ")
            )
        } else {
            format!(
                "untagged image {id} ({}); it stays, still tagged {}; {holder}",
                untagged.join(", "),
                kept.join(", ")
            )
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_valid_for_every_store() {
        let key = image_key("sha256:0aF-");
        assert_eq!(key, "sweep/images/sha256_3a0aF-");
        assert!(crate::store::valid_key(&key));
        assert!(crate::store::valid_key(&bundle_key("ab.c/d")));
    }
}
