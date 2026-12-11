//! The passes of the sweeper over one incarnation: its images, bundles,
//! asset artifacts and blobs, and the removal of a destroyed one.

use std::{collections::BTreeSet, time::Duration};

use crate::{
    bundles,
    faults::fault,
    store::{Store, StoreError},
};

use super::{
    Deleting, Entries, REGISTRY_ANSWER, Removal, Sweeper, answered, entries_of,
    holds::{Of, delete, finish, judge, mark, no_answer, remove_keys},
    image::ImageSweep,
    put, put_at, read, records, stored_assets,
};

impl Sweeper<'_> {
    /// The sweep of one incarnation: its bundles, its images, then its
    /// assets (an asset a stored bundle names is not marked); destroyed,
    /// then what is left of it ([`Sweeper::remove`]).
    pub(super) async fn incarnation(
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
            let image = images.image(&key, of, &mut entries, self, done);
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
    pub(super) async fn asset(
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

pub(super) fn sweep_bundle(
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
