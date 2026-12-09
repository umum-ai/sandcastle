//! The removal of a destroyed incarnation ([`Sweeper::remove`]): its
//! bundles, its `builds/` entries with what their attempts made, then its
//! blobs.

use std::time::Duration;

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
    Deleting, REGISTRY_ANSWER, Record, Removal, Sweeper, answered, asset_key, blobs_key,
    holds::{Of, delete, no_answer},
    put_at, read, read_blobs, records,
};

impl Sweeper<'_> {
    /// What is left of a destroyed incarnation once its records went: a
    /// bundle with no record, its `builds/` entries in every state (a
    /// claim's attempt tag, or the artifact its attempt pushed, removed
    /// first; a claim whose attempt the builder reports running, or whose
    /// execution lives, stays until a later pass sees it end, and a dead
    /// local execution's that made nothing yet one interval more; a failed
    /// attempt's tag goes as a claim's), then, once no claim stays and no
    /// manifest of it can be left in its repository, every blob it pushed,
    /// by digest, and its blob record last. Each delete of a key is conditional on the generation
    /// read: of passes that overlap, the one that wins writes the line.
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
        let mut manifests = false;
        for key in store.list(&format!("{}{inc}/", builds::BUILDS))? {
            match self.remove_entry(of, &key, &whose, done).await {
                Ok(true) => {}
                // what a claim kept may still push, blobs too: they wait
                Ok(false) => manifests = true,
                Err(e) => {
                    // an asset claim's manifest may be left: its blobs wait
                    manifests = true;
                    eprintln!("removing {key}: {e:#}; a later pass tries again");
                }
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
    /// the entry. A dead local execution's claim that made nothing is
    /// rewritten `Removing` with no `gone` and `since` this pass: what its
    /// tool issued may land still (a `docker load`, a registry push), so
    /// every pass asks again until one interval past `since`. `false` when
    /// the entry stays.
    async fn remove_entry(
        &self,
        of: &Of<'_>,
        key: &str,
        whose: &str,
        done: &mut Vec<String>,
    ) -> anyhow::Result<bool> {
        loop {
            let Some((generation, entry)) = builds::read(self.store, key)? else {
                return Ok(true);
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
                            since: None,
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
                        return Ok(false);
                    }
                    let removing = self.removing(of.inc, attempt, output, None).await?;
                    let Some(removing) = removing else {
                        return Ok(false);
                    };
                    builds::write(self.store, key, &removing, generation)?;
                    continue;
                }
                Entry::Removing {
                    attempt,
                    output,
                    gone: None,
                    since: Some(since),
                    ..
                } => {
                    let removing = self.removing(of.inc, attempt, output, Some(since)).await?;
                    let Some(removing) = removing else {
                        return Ok(false);
                    };
                    builds::write(self.store, key, &removing, generation)?;
                    continue;
                }
                Entry::Removing {
                    attempt,
                    output,
                    gone,
                    image,
                    ..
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
            return Ok(true);
        }
    }

    /// The `Removing` a dead execution's claim of `attempt` is rewritten
    /// to, naming what the attempt made; `None` while the claim stays: its
    /// attempt runs, or it is a local one that made nothing yet and one
    /// interval has not passed `since` the pass that first found so (what
    /// its tool, dead with it, issued may land later).
    async fn removing(
        &self,
        inc: &str,
        attempt: String,
        output: Output,
        since: Option<Duration>,
    ) -> anyhow::Result<Option<Entry>> {
        let Some((gone, image)) = self.made(inc, &attempt, output).await? else {
            return Ok(None);
        };
        let since = match since {
            _ if gone.is_some() || self.builder.publishes() => None,
            None => Some(self.now),
            Some(since) if self.now.saturating_sub(since) <= self.interval => return Ok(None),
            Some(_) => None,
        };
        Ok(Some(Entry::Removing {
            attempt,
            output,
            gone,
            image,
            since,
        }))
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
}
