//! Reclaiming the registry's stored bytes (`engineering/cleanup.md`): a
//! step of every reconciler pass, after the sweep and the removals.
//!
//! One record of the instance, [`KEY`], every write of it conditional on its
//! generation: the digests *owed* (each removed incarnation's blobs and
//! manifests, added before its blob record goes), the *hold* of the one run
//! that holds the registry, and a counter every run raises before it stops
//! the registry. A digest's data is freed only when no repository links it
//! (the `Registry` tells, [`Registry::eligible`] and [`Registry::free`]); a
//! digest whose links could not be read stays owed.
//!
//! A fresh run claims the owed digests present at its start as its batch
//! and asks which are eligible. With none, it retires the batch and ends:
//! no line, nothing of the registry touched. Otherwise it takes the hold
//! (naming itself, its batch and what was eligible with its bytes, the
//! counter raised), writes its start line and frees ([`Registry::free`]
//! stops the registry, collects, records in the hold what the collection
//! deleted, starts it and waits for its answer), writes what was freed,
//! clears the hold and retires only its batch (a digest owed again since
//! stays owed), and writes its end line. A run that failed, or whose holder
//! the `Executor` tells dead, is unfinished: the first pass that sees it
//! takes it over and resumes it through its end, freeing again and reporting
//! what was eligible at its start and some collection of the run recorded
//! freed, with the registry still stopped (a push after a restart may link a
//! freed digest anew).
//!
//! An execution's registry calls go through a [`Guard`]: none is dispatched
//! while a hold exists, and one that fails while a hold exists, or after the
//! counter moved since its dispatch, waits likewise and is repeated whole.

use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
};

use serde::{Deserialize, Serialize};

use crate::{
    clock::Clock,
    ops::POLL,
    providers::{Executor, Registry, Scan},
    store::{Store, StoreError},
};

/// The instance's reclamation record.
pub const KEY: &str = "reclaim";

/// A digest owed by an incarnation: `(incarnation, digest)`, so that the
/// same digest owed again by another stays owed when a batch is retired.
pub type Owed = (String, String);

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reclaim {
    /// Raised by every run before it stops the registry.
    pub counter: u64,
    pub owed: BTreeSet<Owed>,
    /// The run that holds the registry, if one does.
    pub hold: Option<Hold>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hold {
    /// The process of the pass that runs it (`pid@start` locally).
    pub holder: String,
    /// The owed digests it claimed at its start.
    pub batch: BTreeSet<Owed>,
    /// What was eligible at its start, with the bytes of each: what it
    /// frees and reports, also for a taker.
    pub eligible: BTreeMap<String, u64>,
    /// Digests of the batch whose links could not be read at its start:
    /// they stay owed.
    pub unresolved: BTreeSet<String>,
    /// The digests a collection of this run deleted, recorded before the
    /// registry accepted writes again: freed, whatever a later scan shows.
    #[serde(default)]
    pub freed: BTreeSet<String>,
    /// Why it failed: any later pass resumes it.
    pub failed: Option<String>,
}

/// The reclamation record with its generation; the default when it is absent.
///
/// # Errors
///
/// When the Store fails or the record does not parse.
pub fn read(store: &dyn Store) -> Result<(u64, Reclaim), StoreError> {
    let Some(record) = store.get(KEY)? else {
        return Ok((0, Reclaim::default()));
    };
    let reclaim =
        serde_json::from_slice(&record.value).map_err(|e| StoreError::Io(format!("{KEY}: {e}")))?;
    Ok((record.generation, reclaim))
}

/// Writes `reclaim` if the record is still at `generation`; `false` when it
/// moved.
fn put(store: &dyn Store, reclaim: &Reclaim, generation: u64) -> Result<bool, StoreError> {
    let value = serde_json::to_vec(reclaim).expect("a reclamation record serializes");
    match store.put(KEY, &value, generation) {
        Ok(_) => Ok(true),
        Err(StoreError::Conflict(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Owes `digests` of the removed incarnation `inc` to the reclamation.
///
/// # Errors
///
/// When the Store fails or the record does not parse.
pub fn owe(store: &dyn Store, inc: &str, digests: Vec<String>) -> Result<(), StoreError> {
    let owed: Vec<Owed> = digests.into_iter().map(|d| (inc.to_owned(), d)).collect();
    loop {
        let (generation, mut reclaim) = read(store)?;
        if owed.iter().all(|o| reclaim.owed.contains(o)) {
            return Ok(());
        }
        reclaim.owed.extend(owed.iter().cloned());
        if put(store, &reclaim, generation)? {
            return Ok(());
        }
    }
}

fn bytes(digests: &BTreeMap<String, u64>) -> u64 {
    digests.values().sum()
}

fn listed<'a>(digests: impl IntoIterator<Item = &'a String>) -> String {
    digests
        .into_iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}

/// One reclamation step of a pass: what it works with, and who it is.
pub struct Reclaimer<'a> {
    pub store: &'a dyn Store,
    pub registry: &'a dyn Registry,
    /// Tells whether a holder lives.
    pub executor: &'a dyn Executor,
    /// The process of this pass, the holder it names.
    pub me: &'a str,
    /// Writes a line as its event happens (`serve`'s log, `sandcastle
    /// reconcile`'s output).
    pub say: &'a (dyn Fn(&str) + Send + Sync),
}

impl Reclaimer<'_> {
    /// Resumes an unfinished run, or runs a fresh one when something owed
    /// is eligible; leaves a live holder's run alone.
    ///
    /// # Errors
    ///
    /// When the Store fails or the record does not parse, or the run it resumes
    /// or starts fails on the Store.
    pub async fn pass(&self) -> Result<(), StoreError> {
        loop {
            let (generation, mut reclaim) = read(self.store)?;
            if let Some(hold) = reclaim.hold.as_mut() {
                // A holder that cannot be told dead counts as alive.
                let resumable = hold.failed.is_some()
                    || hold.holder == self.me
                    || matches!(self.executor.alive(&hold.holder).await, Ok(false));
                if !resumable {
                    return Ok(());
                }
                let why = match hold.failed.take() {
                    Some(failed) => format!("failed ({failed})"),
                    None => format!("left by {}", hold.holder),
                };
                self.me.clone_into(&mut hold.holder);
                let hold = hold.clone();
                reclaim.counter += 1;
                if !put(self.store, &reclaim, generation)? {
                    continue;
                }
                (self.say)(&format!(
                    "reclamation of the registry's stored bytes resumed, {why}: {} digests, {} bytes",
                    hold.eligible.len(),
                    bytes(&hold.eligible)
                ));
                return self.run(hold).await;
            }
            if reclaim.owed.is_empty() {
                return Ok(());
            }
            let batch = reclaim.owed.clone();
            let digests: BTreeSet<String> = batch.iter().map(|(_, d)| d.clone()).collect();
            let digests: Vec<String> = digests.into_iter().collect();
            let scan = match self.registry.eligible(&digests).await {
                Ok(scan) => scan,
                Err(e) => {
                    (self.say)(&format!(
                        "reclamation of the registry's stored bytes: the link scan failed: {e:#}; \
                         {} digests stay owed for a later pass",
                        digests.len()
                    ));
                    return Ok(());
                }
            };
            self.unresolved(&scan.unresolved);
            let unresolved: BTreeSet<String> = scan.unresolved.into_keys().collect();
            if scan.unlinked.is_empty() {
                self.retire(&batch, &unresolved, None)?;
                return Ok(());
            }
            let hold = Hold {
                holder: self.me.to_owned(),
                batch,
                eligible: scan.unlinked,
                unresolved,
                freed: BTreeSet::new(),
                failed: None,
            };
            reclaim.hold = Some(hold.clone());
            reclaim.counter += 1;
            if !put(self.store, &reclaim, generation)? {
                continue;
            }
            (self.say)(&format!(
                "reclamation of the registry's stored bytes started: {} unlinked digests, {} bytes",
                hold.eligible.len(),
                bytes(&hold.eligible)
            ));
            return self.run(hold).await;
        }
    }

    /// Adds to the hold's `freed`, while the hold is still this pass's,
    /// every digest eligible at the run's start that a collection finds
    /// neither linked nor unresolved: unlinked (it deleted it) or absent
    /// (a collection of this run deleted it before, maybe one killed before
    /// its record). Called with the registry stopped since that collection,
    /// so nothing can have linked it meanwhile.
    fn collected(&self, scan: &Scan) -> Result<(), StoreError> {
        loop {
            let (generation, mut reclaim) = read(self.store)?;
            let Some(hold) = reclaim.hold.as_mut().filter(|h| h.holder == self.me) else {
                return Err(StoreError::Io(format!(
                    "{KEY}: the reclamation is no longer held by {}",
                    self.me
                )));
            };
            let gone: Vec<String> = hold
                .eligible
                .keys()
                .filter(|d| !scan.linked.contains(*d) && !scan.unresolved.contains_key(*d))
                .cloned()
                .collect();
            hold.freed.extend(gone);
            if put(self.store, &reclaim, generation)? {
                return Ok(());
            }
        }
    }

    fn unresolved(&self, unresolved: &BTreeMap<String, String>) {
        for (digest, why) in unresolved {
            (self.say)(&format!(
                "reclamation: the links of {digest} could not be read ({why}); it stays owed for a later pass"
            ));
        }
    }

    /// Frees what the hold found eligible, reports it, then clears the hold
    /// and retires its batch. A failure is named and left to a later pass.
    async fn run(&self, hold: Hold) -> Result<(), StoreError> {
        let digests: Vec<String> = hold.eligible.keys().cloned().collect();
        let record = |scan: &Scan| self.collected(scan).map_err(anyhow::Error::from);
        let scan = match self.registry.free(&digests, &record).await {
            Ok(scan) => scan,
            Err(e) => {
                let (generation, mut reclaim) = read(self.store)?;
                if let Some(h) = reclaim.hold.as_mut().filter(|h| h.holder == self.me) {
                    h.failed = Some(format!("{e:#}"));
                    put(self.store, &reclaim, generation)?;
                }
                (self.say)(&format!(
                    "reclamation of the registry's stored bytes failed: {e:#}; a later pass resumes it"
                ));
                return Ok(());
            }
        };
        // What a collection of the run recorded, before any restart of the
        // registry, was freed; a scan after a restart may show it linked anew.
        let recorded = read(self.store)?
            .1
            .hold
            .filter(|h| h.holder == self.me)
            .map(|h| h.freed)
            .unwrap_or_default();
        let freed: BTreeMap<String, u64> = hold
            .eligible
            .iter()
            .filter(|(d, _)| recorded.contains(*d))
            .map(|(d, b)| (d.clone(), *b))
            .collect();
        (self.say)(&format!(
            "reclamation freed {} blobs and manifests, {} bytes: {}",
            freed.len(),
            bytes(&freed),
            listed(freed.keys())
        ));
        self.unresolved(&scan.unresolved);
        let mut keep = hold.unresolved.clone();
        keep.extend(scan.unresolved.into_keys());
        if self.retire(&hold.batch, &keep, Some(self.me))? {
            (self.say)("reclamation of the registry's stored bytes ended");
        }
        Ok(())
    }

    /// Retires `batch` but the digests in `keep`; as the holder `holder`,
    /// clearing its hold, else only while no hold exists. `false` when it
    /// is no longer its to retire.
    fn retire(
        &self,
        batch: &BTreeSet<Owed>,
        keep: &BTreeSet<String>,
        holder: Option<&str>,
    ) -> Result<bool, StoreError> {
        loop {
            let (generation, mut reclaim) = read(self.store)?;
            if reclaim.hold.as_ref().map(|h| h.holder.as_str()) != holder {
                return Ok(false);
            }
            reclaim
                .owed
                .retain(|o| !batch.contains(o) || keep.contains(&o.1));
            reclaim.hold = None;
            if put(self.store, &reclaim, generation)? {
                return Ok(true);
            }
        }
    }
}

/// An execution's registry calls.
///
/// None is dispatched while a reclamation holds the registry (it waits,
/// polling on the clock), and one that fails while a hold exists, or after the
/// counter moved since its dispatch, waits likewise and is repeated whole. The
/// wait counts in no deadline of the call. Any other failure is the call's.
pub struct Guard<'a> {
    pub store: &'a dyn Store,
    pub clock: &'a dyn Clock,
}

impl Guard<'_> {
    /// The counter once no hold exists.
    pub(crate) async fn clear(&self) -> anyhow::Result<u64> {
        loop {
            let (_, reclaim) = read(self.store)?;
            if reclaim.hold.is_none() {
                return Ok(reclaim.counter);
            }
            self.clock.sleep(POLL).await;
        }
    }

    /// Runs `call`, waiting while a reclamation holds the registry and repeating it whole when a hold or the counter moved under it.
    ///
    /// # Errors
    ///
    /// When the call fails with no hold on the registry and the counter
    /// unmoved, or the Store fails or the record does not parse.
    pub async fn call<T, F: Future<Output = anyhow::Result<T>>>(
        &self,
        call: impl Fn() -> F,
    ) -> anyhow::Result<T> {
        loop {
            let counter = self.clear().await?;
            let e = match call().await {
                Ok(value) => return Ok(value),
                Err(e) => e,
            };
            if !self.interrupted(counter)? {
                return Err(e);
            }
        }
    }

    /// Whether a reclamation came under a call dispatched at `counter`: one
    /// holds the registry now, or the counter moved since.
    pub(crate) fn interrupted(&self, counter: u64) -> Result<bool, StoreError> {
        let (_, reclaim) = read(self.store)?;
        Ok(reclaim.hold.is_some() || reclaim.counter != counter)
    }
}
