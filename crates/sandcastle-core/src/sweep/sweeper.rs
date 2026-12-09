//! The passes of the sweeper over one incarnation: its images, bundles,
//! asset artifacts and blobs, and the removal of a destroyed one.

use std::{collections::BTreeSet, time::Duration};

use crate::{
    builds::{self, Entry},
    bundles,
    config::Output,
    faults::fault,
    providers::Attempt,
    reclaim,
    store::{Store, StoreError},
};

use super::{
    Deleting, Entries, REGISTRY_ANSWER, Record, Removal, Sweeper, answered, asset_key, blobs_key,
    entries_of,
    holds::{Of, delete, finish, judge, mark, no_answer, remove_keys},
    image::ImageSweep,
    put, put_at, read, read_blobs, records, stored_assets,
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

    /// What is left of a destroyed incarnation once its records went: a
    /// bundle with no record, its `builds/` entries in every state (a
    /// claim's attempt tag, or the artifact its attempt pushed, removed
    /// first; a claim whose attempt the builder reports running, or whose
    /// execution lives, stays until a later pass sees it end; a failed
    /// attempt's tag goes as a claim's), then, once no manifest of it can be left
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
                Entry::Failed { attempt, .. } => {
                    // a local build can fail once it loaded and tagged its
                    // image (its ID not written): that tag goes as a claim's
                    let made = if self.builder.publishes() {
                        None
                    } else {
                        self.made(of.inc, &attempt, Output::Image).await?
                    };
                    if let Some((gone @ Some(_), image)) = made {
                        let output = Output::Image;
                        let removing = Entry::Removing {
                            attempt,
                            output,
                            gone,
                            image,
                        };
                        builds::write(self.store, key, &removing, generation)?;
                        continue;
                    }
                    format!("{key} (failed attempt {attempt})")
                }
                Entry::Claimed {
                    execution,
                    attempt,
                    output,
                    ..
                } => {
                    // a local build runs while its execution lives, though
                    // its builder cannot tell it from an absent one
                    if self.executor.alive(&execution).await? {
                        return Ok(());
                    }
                    let Some((gone, image)) = self.made(of.inc, &attempt, output).await? else {
                        return Ok(());
                    };
                    let removing = Entry::Removing {
                        attempt,
                        output,
                        gone,
                        image,
                    };
                    builds::write(self.store, key, &removing, generation)?;
                    continue;
                }
                Entry::Removing {
                    attempt,
                    output,
                    gone,
                    image,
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
                            fault!(self.faults, "after-untag");
                            if let Some(image) = &image {
                                self.images.delete(image).await?;
                            }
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
    /// `None` while it still runs. With an image's tag, the image's ID. Decided once, as the claim is rewritten,
    /// so that each tag has one owner: no record gains a tag once its
    /// incarnation is destroyed, and a record goes only after its untag.
    async fn made(
        &self,
        inc: &str,
        attempt: &str,
        output: Output,
    ) -> anyhow::Result<Option<(Option<String>, Option<String>)>> {
        Ok(Some(match output {
            Output::Image => match self.builder.find(attempt).await? {
                Attempt::Running => return Ok(None),
                Attempt::Finished { digest, .. } => {
                    let tag = self.builder.tag(attempt);
                    let issued = self.issued(inc, &tag)?;
                    let there = || async {
                        let images = self.images.list().await?;
                        anyhow::Ok(images.iter().any(|i| i.tags.contains(&tag)))
                    };
                    let ours = !issued && there().await?;
                    (ours.then_some(tag), ours.then_some(digest))
                }
                Attempt::Absent => (None, None),
            },
            // a build that publishes its asset bundle keeps its claim while it runs
            Output::Assets
                if self.builder.publishes()
                    && self.builder.find(attempt).await? == Attempt::Running =>
            {
                return Ok(None);
            }
            Output::Assets => {
                let found = answered(self.clock, self.registry.find(inc, attempt)).await;
                (found.ok_or_else(no_answer)??, None)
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
