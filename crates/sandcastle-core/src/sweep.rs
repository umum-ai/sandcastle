//! The sweeper (`docs/removal.md`): the last part of every reconciler pass.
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
    config::Output,
    faults::{Faults, fault},
    providers::{Attempt, Builder, Executor, Images, Registry},
    reclaim,
    staging::{BuildRef, JOURNALS, Journal, Status},
    store::{Store, StoreError},
};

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
/// owed to the reclamation of the registry's stored bytes ([`reclaim`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Blobs {
    pub digests: BTreeSet<String>,
    #[serde(default)]
    pub manifests: BTreeSet<String>,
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
        if digests.iter().all(|d| blobs.digests.contains(d)) && blobs.manifests.contains(manifest) {
            return Ok(());
        }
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
struct Live {
    /// The newest seq of it that ended `ready`: a hold of an earlier seq no
    /// longer counts.
    ready: u64,
    bundles: BTreeSet<String>,
    images: BTreeSet<String>,
    assets: BTreeSet<String>,
}

impl Live {
    /// Every staging not destroyed: its incarnation and what it references
    /// (the bundles its journal lists, and what they name).
    fn read(store: &dyn Store) -> Result<BTreeMap<String, Self>, StoreError> {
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
struct Of<'a> {
    inc: &'a str,
    live: Option<&'a Live>,
}

impl Of<'_> {
    const fn verb(&self) -> &'static str {
        if self.live.is_some() {
            "swept"
        } else {
            "removed"
        }
    }

    /// Whose a line says it was: its last holder, or the destroyed
    /// incarnation.
    fn whose(&self, last: Option<&BuildRef>) -> String {
        if self.live.is_some() {
            return holder(last);
        }
        match self.inc.rsplit_once('-') {
            Some((name, seq)) => format!("of staging {name} created at seq {seq}"),
            None => format!("of {}", self.inc),
        }
    }

    fn refs(&self, pick: fn(&Live) -> &BTreeSet<String>) -> Option<(&Live, &BTreeSet<String>)> {
        self.live.map(|l| (l, pick(l)))
    }
}

/// Whether the record `key` is to be removed now (unreferenced for more
/// than `grace`, or of a destroyed incarnation: `live` is `None`), or is
/// being removed (by a pass that may not have finished); else it records
/// what it found: the time it was first found unreferenced, or that it is
/// referenced again.
fn judge(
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

fn no_answer() -> anyhow::Error {
    anyhow::anyhow!(
        "the registry gave no answer within {}s",
        REGISTRY_ANSWER.as_secs()
    )
}

fn holder(last: Option<&BuildRef>) -> String {
    last.map_or_else(
        || "no holder on record".into(),
        |by| format!("last held by {} seq {}", by.name, by.seq),
    )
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
}

/// One sweep, incarnation by incarnation.
///
/// Every bundle, image and asset due is removed, one line each (and one per image's `builds/` entry),
/// naming what and its last holder; of a destroyed incarnation, everything,
/// each line naming the incarnation. What fails is reported on stderr and
/// left to a later pass.
///
/// # Errors
///
/// When the Store fails to list the incarnations or the journals, or a
/// record does not parse.
pub async fn sweep(s: &Sweeper<'_>, done: &mut Vec<String>) -> Result<(), StoreError> {
    // Listed before the journals are read: an incarnation created after
    // the listing is not in it, and one created before is live in its
    // journal, so only an incarnation that ended is taken as destroyed.
    let incarnations = incarnations(s.store)?;
    let live = Live::read(s.store)?;
    let mut images = ImageSweep {
        store: s.store,
        images: s.images,
        listed: None,
    };
    for inc in incarnations {
        let of = Of {
            inc: &inc,
            live: live.get(&inc),
        };
        if let Err(e) = s.incarnation(&of, &mut images, done).await {
            eprintln!("sweeping {inc}: {e:#}");
        }
    }
    Ok(())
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
            if let Some((generation, Entry::Built { digest, .. })) = builds::read(store, &key)? {
                read.entry(digest).or_default().insert(key, generation);
            }
        }
        *entries = Some(read);
    }
    let entries = entries.as_ref().expect("read");
    Ok(entries.get(digest).cloned().unwrap_or_default())
}

impl Sweeper<'_> {
    /// The sweep of one incarnation: its bundles, its images, then its
    /// assets (an asset a stored bundle names is not marked); destroyed,
    /// then what is left of it ([`Sweeper::remove`]).
    async fn incarnation(
        &self,
        of: &Of<'_>,
        images: &mut ImageSweep<'_>,
        done: &mut Vec<String>,
    ) -> anyhow::Result<()> {
        let (store, inc) = (self.store, of.inc);
        for key in store.list(&records(inc, "bundles"))? {
            if let Err(e) = sweep_bundle(store, &key, of, self.now, self.grace, done) {
                eprintln!("sweeping {key}: {e}");
            }
        }
        let mut entries = None;
        for key in store.list(&records(inc, "images"))? {
            let image = images.image(&key, of, &mut entries, self.now, self.grace, done);
            if let Err(e) = image.await {
                eprintln!("sweeping {key}: {e:#}");
            }
        }
        let assets = store.list(&records(inc, "assets"))?;
        if !assets.is_empty() {
            let stored = stored_assets(store, inc);
            for key in assets {
                let asset = self.asset(&key, of, stored.as_ref(), &mut entries, done);
                if let Err(e) = asset.await {
                    eprintln!("sweeping {key}: {e:#}");
                }
            }
        }
        if of.live.is_none() {
            self.remove(of, done).await?;
        }
        Ok(())
    }

    /// What is left of a destroyed incarnation once its records went: a
    /// bundle with no record, its `builds/` entries in every state (a
    /// claim's attempt tag, or the artifact its attempt pushed, removed
    /// first; a claim whose attempt the builder reports running stays until
    /// a later pass sees it end), then, once no manifest of it can be left
    /// in its repository, every blob it pushed, by digest, and its blob
    /// record last. Each delete of a key is conditional on the generation
    /// read: of passes that overlap, the one that wins writes the line.
    async fn remove(&self, of: &Of<'_>, done: &mut Vec<String>) -> anyhow::Result<()> {
        let (store, inc) = (self.store, of.inc);
        let whose = of.whose(None);
        let prefix = format!("{}{inc}/", bundles::BUNDLES);
        for key in store.list(&prefix)? {
            if let Some(b) = store.get(&key)?
                && delete(store, &key, b.generation)?
            {
                done.push(format!("removed bundle {}; {whose}", &key[prefix.len()..]));
            }
        }
        let mut manifests = false;
        for key in store.list(&format!("{}{inc}/", builds::BUILDS))? {
            if let Err(e) = self.remove_entry(of, &key, &whose, done).await {
                // an asset claim's manifest may be left: its blobs wait
                manifests = true;
                eprintln!("removing {key}: {e:#}; a later pass tries again");
            }
        }
        if manifests || !store.list(&records(inc, "assets"))?.is_empty() {
            return Ok(());
        }
        let Some((generation, blobs)) = read_blobs(store, inc)? else {
            return Ok(());
        };
        for digest in &blobs.digests {
            let reference = self.registry.reference(inc, digest);
            match answered(self.clock, self.registry.delete_blob(inc, digest)).await {
                Some(Ok(())) => {}
                Some(Err(e)) => anyhow::bail!("{e:#}; a later pass tries again"),
                None => anyhow::bail!(
                    "deleting the blob {reference}: the registry gave no answer within {}s; \
                     a later pass tries again",
                    REGISTRY_ANSWER.as_secs()
                ),
            }
            fault!(self.faults, "remove-after-blob");
        }
        let owed = blobs.digests.iter().chain(&blobs.manifests);
        reclaim::owe(store, inc, owed.cloned().collect())?;
        if delete(store, &blobs_key(inc), generation)? {
            for digest in &blobs.digests {
                let reference = self.registry.reference(inc, digest);
                done.push(format!("removed blob {reference}; {whose}"));
            }
        }
        Ok(())
    }

    /// Removes the entry `key` of a destroyed incarnation, a line if this
    /// pass wins its delete. A claim is first rewritten `Removing`, naming
    /// what its attempt made (nothing while the attempt still runs: it
    /// stays), so that the pass that wins the delete names it; then that
    /// goes (an image's tag; an asset's manifest, through its record), then
    /// the entry.
    async fn remove_entry(
        &self,
        of: &Of<'_>,
        key: &str,
        whose: &str,
        done: &mut Vec<String>,
    ) -> anyhow::Result<()> {
        loop {
            let Some((generation, entry)) = builds::read(self.store, key)? else {
                return Ok(());
            };
            let what = match entry {
                Entry::Built { digest, .. } => format!("{key} ({digest})"),
                Entry::Failed { attempt, .. } => format!("{key} (failed attempt {attempt})"),
                Entry::Claimed {
                    attempt, output, ..
                } => {
                    let Some(gone) = self.made(of.inc, &attempt, output).await? else {
                        return Ok(());
                    };
                    let removing = Entry::Removing {
                        attempt,
                        output,
                        gone,
                    };
                    builds::write(self.store, key, &removing, generation)?;
                    continue;
                }
                Entry::Removing {
                    attempt,
                    output,
                    gone,
                } => {
                    let claim = format!("{key} (claim of attempt {attempt}");
                    match (output, gone) {
                        (_, None) => format!("{claim})"),
                        // named only when this pass untagged it: an image
                        // record that issued it may have removed it first
                        // the claim owns the tag: the pass that wins the
                        // delete names it, whichever untagged it
                        (Output::Image, Some(tag)) => {
                            self.images.untag(&tag).await?;
                            format!("{claim}; untagged {tag})")
                        }
                        (Output::Assets, Some(digest)) => {
                            self.hand_over(of, &digest, done).await?;
                            format!("{claim})")
                        }
                    }
                }
            };
            fault!(self.faults, "remove-after-claim");
            if delete(self.store, key, generation)? {
                done.push(format!("removed {what}; {whose}"));
            }
            return Ok(());
        }
    }

    /// The manifest `digest` a claim's attempt pushed is removed through its
    /// asset record, the one removal of a digest, so that passes that
    /// overlap name it once: a record already there removes it; else one is
    /// made *deleting* by this pass, unchecked, and the manifest is deleted
    /// through it ([`Sweeper::asset`]), or, already gone (a record removed it
    /// since the claim found it, and named it), the record goes without a
    /// line.
    async fn hand_over(
        &self,
        of: &Of<'_>,
        digest: &str,
        done: &mut Vec<String>,
    ) -> anyhow::Result<()> {
        let key = asset_key(of.inc, digest);
        let record = Record {
            artifact: digest.into(),
            // at 0: no mark is written at generation 0, so it names this one
            removing: Some(Removal::default()),
            deleting: Some(Deleting {
                by: self.me.into(),
                at: self.clock.now(),
                unanswered: None,
                unchecked: true,
            }),
            ..Record::default()
        };
        if put_at(self.store, &key, &record, 0)?.is_none() {
            return Ok(());
        }
        self.asset(&key, of, None, &mut None, done).await
    }

    /// What the claimed attempt `attempt` made and the claim removes: an
    /// image's tag, unless an image record issued it (that record removes
    /// and names it) or it is gone (a record removed it); an asset bundle's
    /// digest (pushed tagged with the attempt); `Some(None)` when nothing;
    /// `None` while it still runs. Decided once, as the claim is rewritten,
    /// so that each tag has one owner: no record gains a tag once its
    /// incarnation is destroyed, and a record goes only after its untag.
    async fn made(
        &self,
        inc: &str,
        attempt: &str,
        output: Output,
    ) -> anyhow::Result<Option<Option<String>>> {
        Ok(Some(match output {
            Output::Image => match self.builder.find(attempt).await? {
                Attempt::Running => return Ok(None),
                Attempt::Finished { .. } => {
                    let tag = self.builder.tag(attempt);
                    let issued = self.issued(inc, &tag)?;
                    let there = || async {
                        let images = self.images.list().await?;
                        anyhow::Ok(images.iter().any(|i| i.tags.contains(&tag)))
                    };
                    (!issued && there().await?).then_some(tag)
                }
                Attempt::Absent => None,
            },
            Output::Assets => {
                let found = answered(self.clock, self.registry.find(inc, attempt)).await;
                found.ok_or_else(no_answer)??
            }
        }))
    }

    /// Whether an image record of `inc` names `tag` as issued.
    fn issued(&self, inc: &str, tag: &str) -> Result<bool, StoreError> {
        for key in self.store.list(&records(inc, "images"))? {
            if read(self.store, &key)?.is_some_and(|(_, r)| r.tags.contains(tag)) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The first steps of an asset's removal: the mark, then its entries
    /// deleted at the generations read (unless a remover is past them).
    /// The asset's digest and its removal, `None` when it stays.
    async fn mark_asset(
        &self,
        key: &str,
        of: &Of<'_>,
        stored: Option<&BTreeSet<String>>,
        entries: &mut Option<Entries>,
    ) -> anyhow::Result<Option<(String, Removal)>> {
        let store = self.store;
        let refs = of.refs(|l| &l.assets);
        let judged = judge(store, key, refs, self.now, self.grace)?;
        let Some((generation, mut record)) = judged else {
            return Ok(None);
        };
        let digest = record.artifact.clone();
        if record.removing.is_none() && stored.is_none_or(|s| s.contains(&digest)) {
            return Ok(None);
        }
        let found = entries_of(store, entries, of.inc, &digest)?;
        if !mark(store, key, generation, &mut record, BTreeSet::new(), || {
            Ok(found)
        })? {
            return Ok(None);
        }
        fault!(self.faults, "sweep-after-mark");
        let removal = record.removing.clone().expect("marked");
        if record.deleting.is_none() {
            for (entry, at) in &removal.keys {
                delete(store, entry, *at)?;
            }
            fault!(self.faults, "sweep-after-entries");
        }
        Ok(Some((digest, removal)))
    }

    /// An asset due is removed in this order, each step resumable by a later
    /// pass: the mark; its entries deleted at the generations read; the
    /// record set *deleting*, naming this pass's process, while no hold
    /// landed since the mark (else the mark is dropped and the asset stays);
    /// the registry delete by digest, of its manifest only; the record
    /// deleted at its generation, by which the pass that wins writes the
    /// line.
    async fn asset(
        &self,
        key: &str,
        of: &Of<'_>,
        stored: Option<&BTreeSet<String>>,
        entries: &mut Option<Entries>,
        done: &mut Vec<String>,
    ) -> anyhow::Result<()> {
        let (store, inc) = (self.store, of.inc);
        let Some((digest, removal)) = self.mark_asset(key, of, stored, entries).await? else {
            return Ok(());
        };
        loop {
            let Some((generation, mut record)) = read(store, key)? else {
                return Ok(());
            };
            if record.removing.as_ref().is_none_or(|r| r.at != removal.at) {
                return Ok(());
            }
            let me = || Deleting {
                by: self.me.into(),
                at: self.clock.now(),
                unanswered: None,
                unchecked: false,
            };
            match record.deleting.clone() {
                // A hold landed since the mark: the removal loses.
                None if !record.holds.is_empty() => {
                    record.removing = None;
                    if put(store, key, &record, generation)? {
                        return Ok(());
                    }
                }
                None => {
                    record.deleting = Some(me());
                    if put(store, key, &record, generation)? {
                        fault!(self.faults, "sweep-after-deleting");
                    }
                }
                // A claim's: settled before anything is deleted.
                Some(d) if d.by == self.me && d.unchecked => {
                    let there = answered(self.clock, self.registry.contains(inc, &digest)).await;
                    if !there.ok_or_else(no_answer)?? {
                        delete(store, key, generation)?;
                        return Ok(());
                    }
                    record.deleting = Some(Deleting {
                        unchecked: false,
                        ..d
                    });
                    put(store, key, &record, generation)?;
                }
                Some(d) if d.by == self.me => {
                    // Each request is timed from its dispatch: a takeover
                    // waits one interval past the last one sent.
                    let sent = self.clock.now();
                    record.deleting = Some(Deleting {
                        at: sent,
                        ..d.clone()
                    });
                    let Some(generation) = put_at(store, key, &record, generation)? else {
                        continue;
                    };
                    let reference = self.registry.reference(inc, &digest);
                    match answered(self.clock, self.registry.delete(inc, &digest)).await {
                        Some(Ok(())) => {}
                        Some(Err(e)) => {
                            anyhow::bail!("{e:#}; it stays deleting for a later pass")
                        }
                        None => {
                            let deleting = record.deleting.as_mut().expect("deleting");
                            deleting.unanswered = Some(sent);
                            put(store, key, &record, generation)?;
                            anyhow::bail!(
                                "deleting {reference}: the registry gave no answer within {}s; \
                                 it stays deleting for a later pass",
                                REGISTRY_ANSWER.as_secs()
                            );
                        }
                    }
                    fault!(self.faults, "sweep-after-registry-delete");
                    let since = |u: Duration| self.clock.now().saturating_sub(u);
                    if d.unanswered.is_some_and(|u| since(u) <= self.interval) {
                        anyhow::bail!(
                            "deleting {reference}: an earlier delete may still land; \
                             it stays deleting for a later pass"
                        );
                    }
                    if delete(store, key, generation)? {
                        fault!(self.faults, "sweep-after-record-delete");
                        let (verb, whose) = (of.verb(), of.whose(removal.last.as_ref()));
                        done.push(format!("{verb} asset {reference}; {whose}"));
                    }
                    return Ok(());
                }
                // Another remover's: taken up only once it is confirmed dead
                // (a probe that cannot tell counts as alive) and a request
                // it sent has long been answered (every one it sent is at
                // most `at`, so none is left unanswered after the takeover).
                Some(d) => {
                    let due = self.clock.now().saturating_sub(d.at) > self.interval;
                    if !due || !matches!(self.executor.alive(&d.by).await, Ok(false)) {
                        return Ok(());
                    }
                    record.deleting = Some(Deleting {
                        unchecked: d.unchecked,
                        ..me()
                    });
                    put(store, key, &record, generation)?;
                }
            }
        }
    }
}

fn sweep_bundle(
    store: &dyn Store,
    key: &str,
    of: &Of<'_>,
    now: Duration,
    grace: Duration,
    done: &mut Vec<String>,
) -> Result<(), StoreError> {
    let refs = of.refs(|l| &l.bundles);
    let Some((generation, mut record)) = judge(store, key, refs, now, grace)? else {
        return Ok(());
    };
    let bundle = bundles::bundle_key(of.inc, &record.artifact);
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
    let line = |_: &str| format!("{} bundle {}", of.verb(), record.artifact);
    remove_keys(store, removal, line, |l| of.whose(l), done)?;
    finish(store, key, removal.at)?;
    Ok(())
}

/// The image part of a sweep, with what it reads at most once a pass.
struct ImageSweep<'a> {
    store: &'a dyn Store,
    images: &'a dyn Images,
    /// This instance's images: ID → tags, listed again after an untag.
    listed: Option<BTreeMap<String, Vec<String>>>,
}

impl ImageSweep<'_> {
    async fn listed(&mut self, id: &str) -> anyhow::Result<Option<&Vec<String>>> {
        if self.listed.is_none() {
            let listed = self.images.list().await?;
            self.listed = Some(listed.into_iter().map(|i| (i.id, i.tags)).collect());
        }
        Ok(self.listed.as_ref().expect("listed").get(id))
    }

    async fn image(
        &mut self,
        key: &str,
        of: &Of<'_>,
        entries: &mut Option<Entries>,
        now: Duration,
        grace: Duration,
        done: &mut Vec<String>,
    ) -> anyhow::Result<()> {
        let store = self.store;
        let refs = of.refs(|l| &l.images);
        let Some((generation, mut record)) = judge(store, key, refs, now, grace)? else {
            return Ok(());
        };
        let id = record.artifact.clone();
        // Only an image of this instance that carries tags Sandcastle
        // issued for it, and only those tags; of a destroyed incarnation,
        // the record and its entries go also with no such tag left.
        let on = self.listed(&id).await?.cloned().unwrap_or_default();
        let issued: BTreeSet<_> = on.into_iter().filter(|t| record.tags.contains(t)).collect();
        if record.removing.is_none() && issued.is_empty() && of.live.is_some() {
            return Ok(());
        }
        let found = entries_of(store, entries, of.inc, &id)?;
        if !mark(store, key, generation, &mut record, issued, || Ok(found))? {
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
        let line = |entry: &str| format!("{} {entry} (image {id})", of.verb());
        remove_keys(store, removal, line, |l| of.whose(l), done)?;
        let Some(removal) = finish(store, key, at)? else {
            return Ok(());
        };
        if removal.tags.is_empty() {
            return Ok(());
        }
        let untagged: Vec<_> = removal.tags.iter().map(String::as_str).collect();
        let (verb, whose) = (of.verb(), of.whose(removal.last.as_ref()));
        let kept: Vec<_> = (self.listed(&id).await?.into_iter().flatten())
            .filter(|t| !removal.tags.contains(*t))
            .map(String::as_str)
            .collect();
        done.push(if kept.is_empty() {
            format!(
                "{verb} image {id} (untagged {}); {whose}",
                untagged.join(", ")
            )
        } else {
            format!(
                "untagged image {id} ({}); it stays, still tagged {}; {whose}",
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
        let key = image_key("demo-1", "sha256:0aF-");
        assert_eq!(key, "sweep/demo-1/images/sha256_3a0aF-");
        assert!(crate::store::valid_key(&key));
        assert!(crate::store::valid_key(&bundle_key("a--3", "ab.c/d")));
        assert!(crate::store::valid_key(&blobs_key("demo-1")));
    }
}
