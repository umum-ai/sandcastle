//! The removal of a destroyed incarnation ([`Sweeper::remove`]): its
//! bundles, its `builds/` entries with what their attempts made, then its
//! blobs.

use crate::{
    builds::{self, Entry},
    bundles,
    config::Output,
    faults::fault,
    providers::Attempt,
    reclaim,
    store::StoreError,
};

use super::{
    Blobs, Deleting, REGISTRY_ANSWER, Record, Removal, Sweeper, answered, asset_key, blobs_key,
    holds::{Of, delete, no_answer},
    put_at, read, read_blobs, records,
};

impl Sweeper<'_> {
    /// What is left of a destroyed incarnation once its records went: a
    /// bundle with no record, its `builds/` entries in every state (a
    /// claim's attempt tag, or the artifact its attempt pushed, removed
    /// first; a claim whose attempt the builder reports running, or whose
    /// execution lives, stays until a later pass sees it end; a failed
    /// attempt's tag goes as a claim's), then, once no claim stays and no
    /// manifest of it can be left in its repository, every blob it pushed,
    /// by digest; a dead local push's claim that found nothing at its tag
    /// stays, asked every pass, with the blob record, which the first such
    /// pass marks with the reclamation's counter (its digests owed), until a
    /// run raised it and cleared its hold: the registry stopped since, so
    /// no put it accepted can land, and the claim is asked once more, and
    /// its attempt's tag deleted by name (a stop between the tag's index
    /// and current links leaves the index link), and every manifest the
    /// fenced record names is deleted by digest (a stop between a put's
    /// revision and its tag leaves it untagged); and the
    /// blob record last. Each delete of a key is conditional on the
    /// generation read: of passes that overlap, the one that wins writes the
    /// line.
    pub(super) async fn remove(&self, of: &Of<'_>, done: &mut Vec<String>) -> anyhow::Result<()> {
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
        // claims whose dead local push may still put a manifest: asked once
        // more once the registry stopped since the fence
        let (mut stays, mut waits) = (false, Vec::new());
        for key in store.list(&format!("{}{inc}/", builds::BUILDS))? {
            match self.remove_entry(of, &key, &whose, false, done).await {
                Ok(Left::Gone) => {}
                Ok(Left::Waits) => waits.push(key),
                // what a claim kept may still push, blobs too: they wait
                Ok(Left::Stays) => stays = true,
                Err(e) => {
                    // an asset claim's manifest may be left: its blobs wait
                    stays = true;
                    eprintln!("removing {key}: {e:#}; a later pass tries again");
                }
            }
        }
        if stays || !store.list(&records(inc, "assets"))?.is_empty() {
            return Ok(());
        }
        // read once the waiting claims' executions were seen dead: only a
        // stop of the registry after this ends what they sent it
        let blobs = read_blobs(store, inc)?;
        let (_, reclaim) = reclaim::read(store)?;
        let fenced = blobs.as_ref().and_then(|(_, b)| b.fenced);
        if !waits.is_empty()
            && fenced.is_some_and(|at| reclaim.hold.is_some() || reclaim.counter <= at)
        {
            return Ok(());
        }
        for digest in blobs.iter().flat_map(|(_, b)| &b.digests) {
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
        if let (false, Some((generation, record)), None) = (waits.is_empty(), &blobs, fenced) {
            // the fence: the registry checks a manifest's blobs before it
            // writes it and its tag, so a put it accepted lands whatever is
            // unlinked now; owed first, so the bytes, once free, make a
            // collection due, whose stop ends every accepted put
            let owed = record.digests.iter().chain(&record.manifests);
            reclaim::owe(store, inc, owed.cloned().collect())?;
            let record = Blobs {
                fenced: Some(reclaim.counter),
                ..record.clone()
            };
            let value = serde_json::to_vec(&record).expect("a blob record serializes");
            return match store.put(&blobs_key(inc), &value, *generation) {
                Ok(_) | Err(StoreError::Conflict(_)) => Ok(()),
                Err(e) => Err(e.into()),
            };
        }
        // the registry stopped since the fence (or no push began: no
        // record), so what a waiting claim's tag shows now is final
        for key in waits {
            if self.remove_entry(of, &key, &whose, true, done).await? != Left::Gone {
                return Ok(());
            }
        }
        if !store.list(&records(inc, "assets"))?.is_empty() {
            return Ok(());
        }
        let Some((generation, blobs)) = blobs else {
            return Ok(());
        };
        // a dead push's put that the stop after the fence cut between its
        // revision and its tag leaves the manifest linked untagged, where
        // its claim found nothing: each manifest recorded is deleted by
        // digest (404 once gone), so that the collection its owing makes due
        // frees it (a live execution's cut push is repeated whole, tag too)
        let fenced = blobs.fenced.iter().flat_map(|_| &blobs.manifests);
        for digest in fenced {
            let reference = self.registry.reference(inc, digest);
            match answered(self.clock, self.registry.delete(inc, digest)).await {
                Some(Ok(())) => {}
                Some(Err(e)) => anyhow::bail!("{e:#}; a later pass tries again"),
                None => anyhow::bail!(
                    "deleting the manifest {reference}: the registry gave no answer within {}s; \
                     a later pass tries again",
                    REGISTRY_ANSWER.as_secs()
                ),
            }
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
    /// the entry. A dead local execution's asset claim that made nothing
    /// [`Left::Waits`] unless `stopped`: the manifest its push put may land
    /// still, until the registry stopped after the incarnation's fence; once
    /// `stopped`, its attempt's tag is deleted by name first. A dead local
    /// execution's image claim that made nothing goes: an image its
    /// `docker load` lands later is an orphan ([`super::orphans`]).
    async fn remove_entry(
        &self,
        of: &Of<'_>,
        key: &str,
        whose: &str,
        stopped: bool,
        done: &mut Vec<String>,
    ) -> anyhow::Result<Left> {
        loop {
            let Some((generation, entry)) = builds::read(self.store, key)? else {
                return Ok(Left::Gone);
            };
            let what = match entry {
                Entry::Built { digest, .. } => format!("{key} ({digest})"),
                Entry::Failed { attempt, .. } => {
                    // a local build can fail once it loaded and tagged its
                    // image (its ID not written): that tag goes as a claim's
                    let made = if self.builder.publishes() {
                        None
                    } else {
                        self.made(of.inc, &attempt, Output::Image, None).await?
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
                    owner,
                    dispatched,
                    ..
                } => {
                    // a local build runs while its execution lives, though
                    // its builder cannot tell it from an absent one
                    if self.executor.alive(&execution).await? {
                        return Ok(Left::Stays);
                    }
                    let owner = owner.as_deref();
                    let fenced =
                        owner.is_some() && self.builder.selected(output, owner)?.fence_dispatch();
                    let made = if fenced && !dispatched {
                        Some((None, None))
                    } else {
                        self.made(of.inc, &attempt, output, owner).await?
                    };
                    let Some((gone, image)) = made else {
                        return Ok(Left::Stays);
                    };
                    let pushed = output == Output::Assets && !self.builder.publishes();
                    if gone.is_none() && pushed {
                        if !stopped {
                            return Ok(Left::Waits);
                        }
                        // a stop between the tag's index link and its
                        // current link leaves the index link, which no
                        // delete by digest finds and which keeps the
                        // manifest linked: the tag goes by name
                        let untag = self.registry.delete_tag(of.inc, &attempt);
                        match answered(self.clock, untag).await {
                            Some(r) => r?,
                            None => anyhow::bail!(
                                "deleting the tag {}: the registry gave no answer within {}s; \
                                 a later pass tries again",
                                self.registry.destination(of.inc, &attempt),
                                REGISTRY_ANSWER.as_secs()
                            ),
                        }
                    }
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
                            let store = self
                                .builder
                                .image_store(image.as_deref().unwrap_or_default())?
                                .unwrap_or(self.images);
                            store.untag(&tag).await?;
                            fault!(self.faults, "after-untag");
                            if let Some(image) = &image {
                                store.delete(image).await?;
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
            return Ok(Left::Gone);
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
        owner: Option<&str>,
    ) -> anyhow::Result<Option<(Option<String>, Option<String>)>> {
        let builder = if owner.is_some() {
            self.builder.selected(output, owner)?
        } else {
            self.builder
        };
        Ok(Some(match output {
            Output::Image => match builder.find(attempt).await? {
                Attempt::Running => return Ok(None),
                Attempt::Finished { digest, .. } => {
                    let tag = builder.tag(attempt);
                    let digest = if owner.is_some() {
                        builder.reference(&digest)
                    } else {
                        digest
                    };
                    let store = self.builder.image_store(&digest)?.unwrap_or(self.images);
                    let issued = self.issued(inc, &tag)?;
                    let there = || async {
                        let images = store.list().await?;
                        anyhow::Ok(
                            images
                                .iter()
                                .any(|i| i.id == digest && i.tags.contains(&tag)),
                        )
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
}

/// What [`Sweeper::remove_entry`] left of an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Left {
    /// Deleted, or gone already.
    Gone,
    /// Kept: its attempt runs, or what it made is still being removed.
    Stays,
    /// A dead local push's claim that found nothing at its tag, kept until
    /// the registry can no longer take its manifest.
    Waits,
}
