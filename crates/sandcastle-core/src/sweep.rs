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
    /// A removal is in progress: what it saw goes.
    pub removing: bool,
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

/// Takes the hold of `by` on the record `key` of `artifact`, with `tag`
/// when its own build issued one; it clears the time the artifact was found
/// unreferenced. A record marked removing is left as it is and `false`
/// returned, unless the caller `makes` the artifact anew (a build, a bundle
/// written again): that hold ends the mark, and what it made outlives the
/// removal, which removes only what it saw.
pub fn hold(
    store: &dyn Store,
    key: &str,
    artifact: &str,
    by: &BuildRef,
    tag: Option<&str>,
    makes: bool,
) -> Result<bool, StoreError> {
    loop {
        let (generation, mut record) = read(store, key)?.unwrap_or_else(|| {
            let artifact = artifact.to_owned();
            (
                0,
                Record {
                    artifact,
                    ..Record::default()
                },
            )
        });
        if record.removing && !makes {
            return Ok(false);
        }
        record.removing = false;
        record.since = None;
        let seq = record.holds.entry(by.name.clone()).or_default();
        *seq = (*seq).max(by.seq);
        record.tags.extend(tag.map(str::to_owned));
        record.last = Some(by.clone());
        if put(store, key, &record, generation)? {
            return Ok(true);
        }
    }
}

/// What the journals reference, read once per pass: each staging's status
/// and seq, and what the stagings not destroyed reference.
struct References {
    stagings: BTreeMap<String, (Status, u64)>,
    bundles: BTreeSet<String>,
    images: BTreeSet<String>,
}

impl References {
    fn read(store: &dyn Store) -> Result<Self, StoreError> {
        let mut refs = Self {
            stagings: BTreeMap::new(),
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
            refs.stagings.insert(r.name.clone(), (r.status, r.seq));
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

    /// A hold counts until its staging is destroyed at a later seq.
    fn counts(&self, name: &str, seq: u64) -> bool {
        !matches!(self.stagings.get(name), Some((Status::Destroyed, s)) if *s > seq)
    }

    fn referenced(&self, record: &Record, by_journal: &BTreeSet<String>) -> bool {
        by_journal.contains(&record.artifact)
            || record.holds.iter().any(|(n, s)| self.counts(n, *s))
    }
}

/// The record `key` when its artifact is to be removed now (unreferenced for
/// more than `grace`, or marked removing by a pass that did not finish);
/// else it records what it found: the time it was first found unreferenced,
/// or that it is referenced again.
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
    if record.removing {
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

/// Marks the record removing at the generation it was judged at, or
/// confirms that a removal still holds the mark there: `false` when a hold
/// or another pass came first.
fn mark(
    store: &dyn Store,
    key: &str,
    generation: u64,
    record: &Record,
) -> Result<Option<u64>, StoreError> {
    if record.removing {
        let now = read(store, key)?.map(|(g, _)| g);
        return Ok((now == Some(generation)).then_some(generation));
    }
    let marked = Record {
        removing: true,
        ..record.clone()
    };
    let value = serde_json::to_vec(&marked).expect("a sweep record serializes");
    match store.put(key, &value, generation) {
        Ok(generation) => Ok(Some(generation)),
        Err(StoreError::Conflict(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Deletes `key` at `generation`: `false` when it changed or is gone (another
/// pass removed it, or a hold made it anew).
fn delete(store: &dyn Store, key: &str, generation: u64) -> Result<bool, StoreError> {
    match store.delete(key, generation) {
        Ok(()) => Ok(true),
        Err(StoreError::Conflict(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

fn holder(record: &Record) -> String {
    match &record.last {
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
    let Some((generation, record)) = judge(store, key, refs, &refs.bundles, now, grace)? else {
        return Ok(());
    };
    let digest = &record.artifact;
    // Read before the mark: what is written after it comes after a hold.
    let bundle = store
        .get(&bundles::bundle_key(digest))?
        .map(|b| b.generation);
    let Some(marked) = mark(store, key, generation, &record)? else {
        return Ok(());
    };
    if let Some(at) = bundle
        && delete(store, &bundles::bundle_key(digest), at)?
    {
        done.push(format!("swept bundle {digest}; {}", holder(&record)));
    }
    delete(store, key, marked)?;
    Ok(())
}

/// The image part of one sweep, with what it reads at most once a pass.
struct ImageSweep<'a> {
    store: &'a dyn Store,
    images: &'a dyn Images,
    /// This instance's images: ID → tags.
    listed: Option<BTreeMap<String, Vec<String>>>,
    /// The `builds/` entries naming each image ID, with their generations.
    entries: Option<BTreeMap<String, Vec<(String, u64)>>>,
}

impl ImageSweep<'_> {
    async fn listed(&mut self) -> anyhow::Result<&BTreeMap<String, Vec<String>>> {
        if self.listed.is_none() {
            let listed = self.images.list().await?;
            self.listed = Some(listed.into_iter().map(|i| (i.id, i.tags)).collect());
        }
        Ok(self.listed.as_ref().expect("listed"))
    }

    fn entries(&mut self, id: &str) -> Result<Vec<(String, u64)>, StoreError> {
        if self.entries.is_none() {
            let mut entries: BTreeMap<String, Vec<(String, u64)>> = BTreeMap::new();
            for key in self.store.list("builds/")? {
                let k = &key["builds/".len()..];
                if let Some((generation, Entry::Built { digest, .. })) =
                    builds::read(self.store, k)?
                {
                    entries.entry(digest).or_default().push((key, generation));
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
        let Some((generation, record)) = judge(store, key, refs, &refs.images, now, grace)? else {
            return Ok(());
        };
        let id = record.artifact.clone();
        // Only an image Sandcastle issued tags for, of this instance.
        if !record.removing && (record.tags.is_empty() || !self.listed().await?.contains_key(&id)) {
            return Ok(());
        }
        // Read before the mark (or its confirmation): an entry written after
        // it comes after a hold, which ends the mark.
        let entries = self.entries(&id)?;
        let Some(marked) = mark(store, key, generation, &record)? else {
            return Ok(());
        };
        for tag in &record.tags {
            // A tag already gone was removed by another pass or by hand.
            if let Err(e) = self.images.untag(tag).await {
                anyhow::bail!("image {id}: untagging {tag}: {e:#}; a later pass tries again");
            }
        }
        let holder = holder(&record);
        for (entry, at) in entries {
            if delete(store, &entry, at)? {
                done.push(format!("swept {entry} (image {id}); {holder}"));
            }
        }
        if !delete(store, key, marked)? {
            return Ok(());
        }
        let tags: Vec<_> = record.tags.iter().map(String::as_str).collect();
        let kept: Vec<_> = self
            .listed()
            .await?
            .get(&id)
            .into_iter()
            .flatten()
            .filter(|t| !record.tags.contains(*t))
            .map(String::as_str)
            .collect();
        done.push(if kept.is_empty() {
            format!("swept image {id} (untagged {}); {holder}", tags.join(", "))
        } else {
            format!(
                "untagged image {id} ({}); it stays, still tagged {}; {holder}",
                tags.join(", "),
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
