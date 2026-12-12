//! The sweeper (`engineering/cleanup.md`): the last part of every reconciler pass.
//!
//! Everything it handles is of one staging incarnation
//! (`staging::incarnation`): its sweep records are under `sweep/<inc>/`, its
//! build entries under `builds/<inc>/`, its bundles under `bundles/<inc>/`,
//! its asset artifacts in its own registry repository.
//!
//! Of a live incarnation it removes an image Sandcastle issued tags for
//! (those tags, the `builds/` entries naming its ID), a bundle and an asset
//! artifact (its manifest only: its blobs stay linked until the incarnation
//! is removed) once unreferenced for more than twice `limits.ttl`. A
//! destroyed incarnation's are removed at once, with its build entries in
//! every state and every blob it pushed ([`Sweeper::remove`]).
//!
//! Each artifact has a sweep record, `sweep/<inc>/images/<id>`,
//! `sweep/<inc>/bundles/<digest>` or `sweep/<inc>/assets/<digest>` (encoded
//! to a valid key): the holds of the seqs it was given to, the tags
//! Sandcastle issued for it, the last holder, the time it was first seen
//! unreferenced and the mark of a removal in progress. Every path that gives
//! an artifact to a journal takes a hold first ([`hold`]), so a removal,
//! marked conditional on the generation it checked references against,
//! loses to any hold taken before its mark; a hold that meets the mark takes
//! the artifact as absent and makes it anew. A hold counts until a later seq
//! of its incarnation ended `ready`, or the incarnation is destroyed.
//!
//! An asset artifact is removed by digest from the registry, which deletes
//! unconditionally and with every tag: its removal goes past a point of no
//! return (*deleting*, naming its remover) that no hold passes. A holder
//! that meets it waits until the record is gone, and every asset hold is
//! followed by a check that the digest is in the registry ([`Held`]).
//!
//! `sweep/<inc>/blobs` records every blob digest a push of the incarnation
//! was about to upload ([`add_blobs`]), kept until the incarnation is
//! removed: then each is deleted from its repository, every digest of it
//! (blobs and manifests) is owed to the reclamation of the stored bytes,
//! and the record goes last.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use serde::{Deserialize, Serialize};

use crate::{
    builds::{self, Entry},
    bundles,
    clock::Clock,
    faults::Faults,
    providers::{Builder, Executor, Images, Registry},
    staging::BuildRef,
    store::{Store, StoreError},
};

pub use holds::{Held, Take, hold};

use holds::{Live, Of};
use image::ImageSweep;

mod holds;
mod image;
mod orphans;
mod removal;
mod sweeper;

pub const SWEEP: &str = "sweep/";

/// The longest a registry request of an asset's removal or of a hold's
/// presence check may go unanswered, on the injected clock (less than the
/// stand's `limits.expiry_interval`, 30s).
pub const REGISTRY_ANSWER: Duration = Duration::from_secs(20);

/// `call`'s answer, or `None` when it gave none within [`REGISTRY_ANSWER`].
pub async fn answered<T>(clock: &dyn Clock, call: impl Future<Output = T>) -> Option<T> {
    tokio::select! {
        biased;
        answer = call => Some(answer),
        () = clock.sleep(REGISTRY_ANSWER) => None,
    }
}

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

/// The prefix of the records of `kind` (`images`, `bundles`, `assets`) of
/// the incarnation `inc`.
fn records(inc: &str, kind: &str) -> String {
    format!("{SWEEP}{inc}/{kind}/")
}

#[must_use]
pub fn image_key(inc: &str, id: &str) -> String {
    format!("{}{}", records(inc, "images"), encode(id))
}

#[must_use]
pub fn bundle_key(inc: &str, digest: &str) -> String {
    format!("{}{}", records(inc, "bundles"), encode(digest))
}

#[must_use]
pub fn asset_key(inc: &str, digest: &str) -> String {
    format!("{}{}", records(inc, "assets"), encode(digest))
}

/// The record of every blob digest the incarnation `inc` pushed.
#[must_use]
pub fn blobs_key(inc: &str) -> String {
    format!("{SWEEP}{inc}/blobs")
}

/// The blobs a push of the incarnation was about to upload.
///
/// Every one since its create: what its removal deletes from its repository; and, apart,
/// the manifests those pushes were about to put (a manifest swept while the
/// incarnation lived included). Before the record goes, all of them are
/// owed to the reclamation of the registry's stored bytes ([`crate::reclaim`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Blobs {
    pub digests: BTreeSet<String>,
    #[serde(default)]
    pub manifests: BTreeSet<String>,
    /// The reclamation's counter read when a removal unlinked these blobs
    /// while a dead push's claim found nothing at its tag: claim and record
    /// stay until a run raised it and cleared its hold (the registry
    /// stopped in between, ending any put it had accepted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fenced: Option<u64>,
}

/// The blob record of `inc` with its generation; `None` when it has none.
///
/// # Errors
///
/// When the Store fails or the record does not parse.
pub fn read_blobs(store: &dyn Store, inc: &str) -> Result<Option<(u64, Blobs)>, StoreError> {
    let key = blobs_key(inc);
    let Some(record) = store.get(&key)? else {
        return Ok(None);
    };
    let blobs =
        serde_json::from_slice(&record.value).map_err(|e| StoreError::Io(format!("{key}: {e}")))?;
    Ok(Some((record.generation, blobs)))
}

/// Adds `digests` and the `manifest` to the blob record of `inc`, before a
/// push uploads them.
///
/// # Errors
///
/// When the Store fails or the record does not parse.
///
/// # Panics
///
/// When a blob record does not serialize, which it always does.
pub fn add_blobs(
    store: &dyn Store,
    inc: &str,
    digests: &[String],
    manifest: &str,
) -> Result<(), StoreError> {
    loop {
        let (generation, mut blobs) = read_blobs(store, inc)?.unwrap_or_default();
        let known = digests.iter().all(|d| blobs.digests.contains(d));
        if known && blobs.manifests.contains(manifest) && blobs.fenced.is_none() {
            return Ok(());
        }
        // a push begun after a fence is not ended by the stop it waits for
        blobs.fenced = None;
        blobs.digests.extend(digests.iter().cloned());
        blobs.manifests.insert(manifest.to_owned());
        let value = serde_json::to_vec(&blobs).expect("a blob record serializes");
        match store.put(&blobs_key(inc), &value, generation) {
            Ok(_) => return Ok(()),
            Err(StoreError::Conflict(_)) => {}
            Err(e) => return Err(e),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// The image ID or the bundle digest.
    pub artifact: String,
    /// Each staging that took a hold, with the newest seq that took it: a
    /// hold counts until a later seq of the incarnation ended `ready`.
    pub holds: BTreeMap<String, u64>,
    /// The tags Sandcastle issued for the image: the only ones removed.
    pub tags: BTreeSet<String>,
    /// The last staging and seq that took a hold.
    pub last: Option<BuildRef>,
    /// When a pass first found it unreferenced; a hold clears it.
    pub since: Option<Duration>,
    /// A removal in progress: what it saw goes, and only that.
    pub removing: Option<Removal>,
    /// An asset's removal past its point of no return: no hold lands, and
    /// only this remover finishes it (or a pass that takes it up once the
    /// remover is confirmed dead and one `limits.expiry_interval` passed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleting: Option<Deleting>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Deleting {
    /// The process of the pass (`serve`, `sandcastle reconcile`), as the
    /// `Executor` tells whether it lives.
    pub by: String,
    /// When it set (or took up) the record *deleting*, or sent its last
    /// registry delete since: a takeover waits one interval past it.
    pub at: Duration,
    /// When the last delete of its that got no answer was sent: it may still
    /// land, so no delete finishes the removal until one interval past it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unanswered: Option<Duration>,
    /// Made for a claim's attempt ([`Sweeper::hand_over`]): its manifest
    /// may be gone, removed and named by a record since. The registry is
    /// asked first, by whichever pass removes it (also after a failed ask):
    /// absent, the record goes without a line.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unchecked: bool,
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

/// The sweep record `key` with its generation; `None` when it has none.
///
/// # Errors
///
/// When the Store fails or the record does not parse.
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
    Ok(put_at(store, key, record, generation)?.is_some())
}

/// [`put`], with the generation written.
fn put_at(
    store: &dyn Store,
    key: &str,
    record: &Record,
    generation: u64,
) -> Result<Option<u64>, StoreError> {
    let value = serde_json::to_vec(record).expect("a sweep record serializes");
    match store.put(key, &value, generation) {
        Ok(written) => Ok(Some(written)),
        Err(StoreError::Conflict(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

/// What a sweep works with: the providers it removes from, and who and
/// when it is.
pub struct Sweeper<'a> {
    pub store: &'a dyn Store,
    pub images: &'a dyn Images,
    pub registry: &'a dyn Registry,
    /// Tells whether a claim's attempt still runs, and the tag it issues.
    pub builder: &'a dyn Builder,
    /// Tells whether the remover of an asset *deleting* lives.
    pub executor: &'a dyn Executor,
    /// The process of this pass, the remover it names.
    pub me: &'a str,
    pub faults: &'a Faults,
    /// Times each step of an asset's removal and bounds its registry delete.
    pub clock: &'a dyn Clock,
    pub now: Duration,
    /// Twice `limits.ttl`.
    pub grace: Duration,
    /// `limits.expiry_interval`: how long a dead remover's *deleting* stays
    /// its own.
    pub interval: Duration,
    /// This pass removes what is due; else it only judges and says whether
    /// a removal is owed (where its identity may not remove: gcp).
    pub removes: bool,
}

/// One sweep, incarnation by incarnation.
///
/// Every bundle, image and asset due is removed, one line each (and one per image's `builds/` entry),
/// naming what and its last holder; of a destroyed incarnation, everything,
/// each line naming the incarnation; then, where the builder does not
/// publish, every orphan tag of the builder ([`orphans::orphans`]). What fails is reported on stderr and
/// left to a later pass. A pass that does not remove ([`Sweeper::removes`])
/// only judges: whether a removal is owed, which it returns.
///
/// # Errors
///
/// When the Store fails to list the incarnations or the journals, or a
/// record does not parse.
pub async fn sweep(s: &Sweeper<'_>, done: &mut Vec<String>) -> Result<bool, StoreError> {
    // Listed before the journals are read: an incarnation created after
    // the listing is not in it, and one created before is live in its
    // journal, so only an incarnation that ended is taken as destroyed.
    let incarnations = incarnations(s.store)?;
    let live = Live::read(s.store)?;
    let mut images = ImageSweep {
        store: s.store,
        repository: String::new(),
        listed: None,
    };
    let mut owed = false;
    for inc in incarnations {
        let of = Of {
            inc: &inc,
            live: live.get(&inc),
        };
        if !s.removes {
            match holds::owed(s.store, &of, s.now, s.grace) {
                Ok(o) => owed |= o,
                Err(e) => eprintln!("judging {inc}: {e}"),
            }
            continue;
        }
        if let Err(e) = s.incarnation(&of, &mut images, done).await {
            eprintln!("sweeping {inc}: {e:#}");
        }
    }
    // a builder that publishes reports a running attempt: its claim stays
    if s.removes
        && !s.builder.publishes()
        && let Err(e) = orphans::orphans(s, done).await
    {
        eprintln!("sweeping orphan image tags: {e:#}");
    }
    Ok(owed)
}

/// Every incarnation the Store holds something of: sweep records, build
/// entries or bundles.
fn incarnations(store: &dyn Store) -> Result<BTreeSet<String>, StoreError> {
    let mut found = BTreeSet::new();
    for prefix in [SWEEP, builds::BUILDS, bundles::BUNDLES] {
        for key in store.list(prefix)? {
            if let Some((inc, _)) = key[prefix.len()..].split_once('/') {
                found.insert(inc.to_owned());
            }
        }
    }
    Ok(found)
}

/// The assets every stored bundle of `inc` names; `None` when one cannot
/// be read.
fn stored_assets(store: &dyn Store, inc: &str) -> Option<BTreeSet<String>> {
    let mut assets = BTreeSet::new();
    let prefix = format!("{}{inc}/", bundles::BUNDLES);
    for key in store.list(&prefix).ok()? {
        match bundles::read(store, inc, &key[prefix.len()..]) {
            Ok(bundle) => assets.extend(bundle.inputs.assets.into_values()),
            Err(e) => {
                eprintln!("sweeping assets: {key}: {e:#}; no asset is marked");
                return None;
            }
        }
    }
    Some(assets)
}

/// The `builds/` entries of one incarnation naming each image ID or asset
/// digest, with their generations: read once a pass, before any mark of
/// it.
type Entries = BTreeMap<String, BTreeMap<String, u64>>;

fn entries_of(
    store: &dyn Store,
    entries: &mut Option<Entries>,
    inc: &str,
    digest: &str,
) -> Result<BTreeMap<String, u64>, StoreError> {
    if entries.is_none() {
        let mut read: Entries = BTreeMap::new();
        for key in store.list(&format!("{}{inc}/", builds::BUILDS))? {
            if let Some((
                generation,
                Entry::Built {
                    digest, reference, ..
                },
            )) = builds::read(store, &key)?
            {
                read.entry(reference.unwrap_or(digest))
                    .or_default()
                    .insert(key, generation);
            }
        }
        *entries = Some(read);
    }
    let entries = entries.as_ref().expect("read");
    Ok(entries.get(digest).cloned().unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_valid_for_every_store() {
        let key = image_key("demo-1", "sha256:0aF-");
        assert_eq!(key, "sweep/demo-1/images/sha256_3a0aF-");
        assert!(crate::store::valid_key(&key));
        assert!(crate::store::valid_key(&bundle_key("a--3", "ab.c/d")));
        assert!(crate::store::valid_key(&blobs_key("demo-1")));
    }
}
