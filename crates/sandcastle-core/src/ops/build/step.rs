//! One service's build on the executor selected for this output.
use super::{
    Attempt, BuildLog, BuildRef, BuildRequest, Builder, Entry, Held, ImageBuild, Made, Output,
    POLL, Path, Run, StoreError, Take, Unpublished, Unread, What, builds, claim_taken, during,
    fault, faulted, sweep,
};

pub(super) struct Step<'a, 'run> {
    pub(super) run: &'a Run<'run>,
    pub(super) builder: &'a dyn Builder,
}

impl<'run> std::ops::Deref for Step<'_, 'run> {
    type Target = Run<'run>;
    fn deref(&self) -> &Self::Target {
        self.run
    }
}

impl Step<'_, '_> {
    /// The build of the entry `entry_key` read at `generation`, when it is
    /// built and its artifact is held for this incarnation's reuse.
    async fn reuse(
        &self,
        entry_key: &str,
        generation: u64,
        entry: &Entry,
        output: Output,
    ) -> anyhow::Result<Option<ImageBuild>> {
        let Entry::Built {
            digest,
            reference,
            link,
            from,
            owner,
        } = entry
        else {
            return Ok(None);
        };
        anyhow::ensure!(
            *owner == self.builder.owner(),
            "build index belongs to another builder"
        );
        let bound = Take::Reuse(entry_key, generation);
        let reused = match output {
            Output::Image => {
                let id = reference.as_ref().unwrap_or(digest);
                let record = sweep::image_key(&self.inc(), id);
                sweep::hold(&*self.c.store, &record, id, &self.me(), bound)? == Held::Taken
            }
            Output::Assets => self.hold_asset(digest, bound).await?,
        };
        Ok(reused.then(|| ImageBuild {
            digest: digest.clone(),
            reference: reference.clone(),
            built: *from == self.me(),
            from: from.clone(),
            link: link.clone(),
        }))
    }

    /// The image or asset bundle of the build key `key`. A `builds/<key>` entry an
    /// execution wrote after a successful build is a hit. A miss (no entry,
    /// or a failed one) is claimed create-if-absent, conditional on the
    /// generation read, and built under a new attempt. A claim of another
    /// live execution is waited for, the Store read again every [`POLL`] on
    /// the clock, and nothing is built meanwhile. A claim whose execution
    /// is dead (or this one's, from an earlier run) is taken at the
    /// generation read (a loser reads the winner's claim and waits), and
    /// its attempt is asked of the builder: running, it is waited for;
    /// finished, its image is indexed as the claimant's build; absent, it
    /// is built again.
    pub(super) async fn image(
        &self,
        svc: &str,
        key: &str,
        mut request: BuildRequest,
    ) -> anyhow::Result<ImageBuild> {
        let c = self.c;
        let store = &*c.store;
        let (inc, mut waiting) = (self.inc(), None);
        let entry_key = builds::builds_key(&inc, key);
        loop {
            let (generation, entry) = match builds::read(store, &entry_key)? {
                Some((generation, entry)) => (generation, Some(entry)),
                None => (0, None),
            };
            // Held before the journal names it; an entry a removal took (or
            // an asset the registry no longer holds) is taken as absent:
            // claimed over at the generation read, so that the removal loses
            // it, and built.
            if let Some(entry) = &entry
                && let Some(reused) = self
                    .reuse(&entry_key, generation, entry, request.output)
                    .await?
            {
                return Ok(reused);
            }
            let (attempt, from, holder, dispatched, run_id) = match entry {
                // (a `Removing` entry is of a destroyed incarnation, never this one)
                None
                | Some(Entry::Failed { .. } | Entry::Built { .. } | Entry::Removing { .. }) => {
                    let claim = self.fresh_claim(&mut request)?;
                    let Some(generation) = builds::write(store, &entry_key, &claim, generation)?
                    else {
                        continue;
                    };
                    fault!(c.faults, "after-build-claim");
                    return self.submit(svc, &entry_key, generation, &mut request).await;
                }
                Some(Entry::Claimed {
                    execution,
                    attempt,
                    from,
                    dispatched,
                    run_id,
                    owner,
                    ..
                }) => {
                    anyhow::ensure!(
                        owner == self.builder.owner(),
                        "build claim belongs to another builder"
                    );
                    (attempt, from, execution, dispatched, run_id)
                }
            };
            if holder != c.execution && c.executor.alive(&holder).await? {
                if waiting.as_ref() != Some(&attempt) {
                    self.event(What::WaitingForBuild {
                        service: svc.into(),
                        key: key.into(),
                        attempt: attempt.clone(),
                        holder,
                    })?;
                    waiting = Some(attempt);
                }
                c.clock.sleep(POLL).await;
                continue;
            }
            let taken = Entry::Claimed {
                owner: self.builder.owner(),
                dispatched,
                run_id,
                execution: c.execution.clone(),
                attempt: attempt.clone(),
                from: from.clone(),
                output: request.output,
            };
            let Some(generation) = builds::write(store, &entry_key, &taken, generation)? else {
                continue;
            };
            let output = request.output;
            let mut found = if !dispatched && self.builder.fence_dispatch() {
                Attempt::Absent
            } else {
                self.find(output, &attempt, run_id).await?
            };
            self.event(claim_taken(svc, key, &attempt, &holder, output, &found))?;
            while found == Attempt::Running {
                c.clock.sleep(POLL).await;
                found = self.find(output, &attempt, run_id).await?;
            }
            // Recorded if the build published it, held as made, and
            // indexed; an asset the registry no longer holds (removed
            // meanwhile) is built again, as an absent attempt.
            if let Attempt::Finished { digest, log } = found
                && self.published(output, &digest)?
                && self.hold_made(&digest, output, &attempt).await?
            {
                let log = recovered_log(log, output, &attempt, &holder, &digest);
                let link = self.link(log)?;
                return Ok(self.index(&entry_key, generation, digest, link, from)?);
            }
            let claim = self.fresh_claim(&mut request)?;
            let Some(claimed) = builds::write(store, &entry_key, &claim, generation)? else {
                continue;
            };
            return self.submit(svc, &entry_key, claimed, &mut request).await;
        }
    }

    /// This execution's claim of a new attempt, which `request` builds (an
    /// asset bundle: published at the attempt's tag by a builder that
    /// publishes).
    fn fresh_claim(&self, request: &mut BuildRequest) -> anyhow::Result<Entry> {
        request.attempt = builds::attempt_id()?;
        if request.output == Output::Assets && self.builder.publishes() {
            let destination = self.c.registry.destination(&self.inc(), &request.attempt);
            request.destination = Some(destination);
        }
        Ok(Entry::Claimed {
            owner: self.builder.owner(),
            dispatched: false,
            run_id: None,
            execution: self.c.execution.clone(),
            attempt: request.attempt.clone(),
            from: self.me(),
            output: request.output,
        })
    }

    /// The attempt `attempt` found by its tag: an image's by the builder, as
    /// is an asset bundle's that the builder publishes (still running, or
    /// its digest found by its destination's tag); else an asset bundle's
    /// in the registry, where only a pushed one is (a local build dies with
    /// its execution, so none still runs).
    async fn find(
        &self,
        output: Output,
        attempt: &str,
        run_id: Option<u64>,
    ) -> anyhow::Result<Attempt> {
        match output {
            Output::Image => match self.builder.recover(attempt, run_id).await? {
                Attempt::Finished { digest, log } => Ok(Attempt::Finished {
                    digest: self.builder.reference(&digest),
                    log,
                }),
                other => Ok(other),
            },
            Output::Assets if self.builder.publishes() => self.builder.find(attempt).await,
            Output::Assets => Ok(self
                .find_tag(attempt)
                .await?
                .map_or(Attempt::Absent, |digest| Attempt::Finished {
                    digest,
                    log: None,
                })),
        }
    }

    /// Submits the claimed attempt `request.attempt` (an asset bundle: and
    /// pushes its files tagged with the attempt, unless the build published
    /// it) and indexes what it made under the claim at `generation`; a
    /// failed build or push marks the key failed, so the next execution that
    /// needs it claims it again. A push whose fate is unknown (its answer
    /// lost, and the registry not telling whether the attempt's tag is
    /// there) keeps the claim: the execution that takes it over asks the
    /// registry for the tag. A published asset bundle found absent after
    /// its build ended, at its tag or at its hold (removed meanwhile), is
    /// built again under a fresh claim, its absence confirmed.
    async fn submit(
        &self,
        svc: &str,
        key: &str,
        mut generation: u64,
        request: &mut BuildRequest,
    ) -> anyhow::Result<ImageBuild> {
        let (digest, link) = loop {
            let made = async {
                // none: the build ended and its asset bundle is confirmed
                // absent (removed meanwhile): built again, as below
                let Some((mut digest, link)) =
                    self.make(svc, request, key, &mut generation).await?
                else {
                    return Ok(None);
                };
                // Held before the entry names it; an asset the registry no
                // longer holds (removed between the push and the hold) is
                // pushed again, or built again when the build published it.
                let (output, attempt) = (request.output, &request.attempt);
                while !(self.hold_made(&digest, output, attempt).await).map_err(Made::Unknown)? {
                    if self.builder.publishes() {
                        return Ok(None);
                    }
                    digest = self.push(svc, &request.exported(), attempt).await?;
                }
                Ok(Some((digest, link)))
            };
            match made.await {
                Ok(Some(made)) => break made,
                Ok(None) => {
                    let claim = self.fresh_claim(request)?;
                    let store = &*self.c.store;
                    generation = builds::write(store, key, &claim, generation)?
                        .ok_or_else(|| anyhow::anyhow!("the claim of {key} was taken over"))?;
                }
                Err(Made::Unknown(e)) => return Err(e),
                // a fault of the Store says nothing of the build: its claim
                // stays, for the next start
                Err(Made::Failed(e)) if faulted(&e).is_some() => return Err(e),
                Err(Made::Failed(e)) => {
                    let failed = Entry::Failed {
                        attempt: request.attempt.clone(),
                        from: self.me(),
                    };
                    // the build's failure decides: an entry not written leaves
                    // the claim, which the next command takes over
                    if let Err(w) = builds::write(&*self.c.store, key, &failed, generation) {
                        eprintln!("recording the failed build of {svc}: {w}");
                    }
                    return Err(e);
                }
            }
        };
        Ok(self.index(key, generation, digest, link, self.me())?)
    }

    /// Builds the attempt, and pushes an asset bundle's files tagged with
    /// it: the digest, and the link to the build's output. A failed push is
    /// asked of the registry by the attempt's tag: a registry commits the
    /// manifest and its tag before it answers, so a lost answer leaves them
    /// there, and the push counts as done. `None`: a builder that publishes
    /// ended the build and found nothing at its tag ([`Unpublished`]); one
    /// that could not read that tag ([`Unread`]) leaves the attempt unknown.
    async fn make(
        &self,
        svc: &str,
        request: &BuildRequest,
        key: &str,
        generation: &mut u64,
    ) -> Result<Option<(String, String)>, Made> {
        let mut record = |run_id| {
            let dispatch = Entry::Claimed {
                owner: self.builder.owner(),
                dispatched: true,
                run_id,
                execution: self.c.execution.clone(),
                attempt: request.attempt.clone(),
                from: self.me(),
                output: request.output,
            };
            *generation = builds::write(&*self.c.store, key, &dispatch, *generation)?
                .ok_or_else(|| anyhow::anyhow!("lost build claim before dispatch"))?;
            Ok(())
        };

        let c = self.c;
        let (built, log) = match during!(
            c.faults,
            "mid-build",
            self.builder.submit(request, &mut record)
        )
        .await
        {
            Ok(made) => made,
            Err(e) if e.is::<Unpublished>() => return Ok(None),
            Err(e) if e.is::<Unread>() => return Err(Made::Unknown(e)),
            Err(e) => return Err(Made::Failed(e)),
        };
        // Unknown, not failed: an image is already tagged, and its claim
        // stays for a takeover (or a removal) to settle that tag.
        let link = self.link(log).map_err(|e| Made::Unknown(e.into()))?;
        if request.output == Output::Image {
            fault!(c.faults, "after-image-publication");
            return Ok(Some((self.builder.reference(&built), link)));
        }
        if self.builder.publishes() {
            self.published(request.output, &built)
                .map_err(Made::Unknown)?;
            self.event(What::AssetPushed {
                service: svc.into(),
                reference: self.c.registry.reference(&self.inc(), &built),
            })
            .map_err(|e| Made::Unknown(e.into()))?;
            return Ok(Some((built, link)));
        }
        let digest = self.push(svc, Path::new(&built), &request.attempt);
        Ok(Some((digest.await?, link)))
    }

    /// Pushes the asset files under `dir` tagged with `attempt` to the
    /// incarnation's repository, each blob it uploads first added to the
    /// incarnation's blob record: the digest.
    async fn push(&self, svc: &str, dir: &Path, attempt: &str) -> Result<String, Made> {
        let (c, inc) = (self.c, self.inc());
        let record = |digests: &[String], manifest: &str| {
            sweep::add_blobs(&*c.store, &inc, digests, manifest).map_err(anyhow::Error::from)
        };
        let guard = self.guard();
        let push = guard.call(|| c.registry.push(&inc, dir, attempt, &record));
        let digest = match during!(c.faults, "mid-push", push).await {
            Ok(digest) => digest,
            // what the push came to is not known to the Store either: the
            // next start asks the registry for the tag
            Err(e) if faulted(&e).is_some() => return Err(Made::Unknown(e)),
            Err(e) => {
                let e = e.context(format!("pushing the asset bundle of {svc}"));
                match self.find_tag(attempt).await {
                    Ok(Some(digest)) => digest,
                    Ok(None) => return Err(Made::Failed(e)),
                    Err(tag) => {
                        let why = format!("{e:#}; and its tag could not be read");
                        return Err(Made::Unknown(tag.context(why)));
                    }
                }
            }
        };
        self.event(What::AssetPushed {
            service: svc.into(),
            reference: c.registry.reference(&inc, &digest),
        })
        .map_err(|e| Made::Unknown(e.into()))?;
        Ok(digest)
    }

    /// Records the asset bundle `digest` a build published in the
    /// incarnation's blob record, as a push records what it uploads, so
    /// that its removal owes it; `true`. Nothing for an image, or with a
    /// builder that does not publish (a push recorded it).
    fn published(&self, output: Output, digest: &str) -> anyhow::Result<bool> {
        if output == Output::Assets && self.builder.publishes() {
            sweep::add_blobs(&*self.c.store, &self.inc(), &[], digest)?;
        }
        Ok(true)
    }

    /// The hold of this seq on what it made: an image with the tag its
    /// build issued; an asset bundle, then checked in the registry (`false`:
    /// absent).
    async fn hold_made(&self, digest: &str, output: Output, attempt: &str) -> anyhow::Result<bool> {
        match output {
            Output::Image => {
                let record = sweep::image_key(&self.inc(), digest);
                let tag = self.builder.tag(attempt);
                let made = Take::Made(Some(&tag));
                sweep::hold(&*self.c.store, &record, digest, &self.me(), made)?;
                Ok(true)
            }
            Output::Assets => self.hold_asset(digest, Take::Made(None)).await,
        }
    }

    /// Writes the hit of `key` over the claim at `generation`, once this
    /// seq holds it. Should the claim have been taken meanwhile, its taker
    /// indexes the same attempt.
    fn index(
        &self,
        key: &str,
        generation: u64,
        digest: String,
        link: String,
        from: BuildRef,
    ) -> Result<ImageBuild, StoreError> {
        let (digest, reference) = if let Some((_, hash)) = digest.rsplit_once('@') {
            (hash.to_owned(), Some(digest))
        } else {
            (digest, None)
        };
        let entry = Entry::Built {
            reference: reference.clone(),
            owner: self.builder.owner(),
            digest: digest.clone(),
            link: link.clone(),
            from: from.clone(),
        };
        builds::write(&*self.c.store, key, &entry, generation)?;
        Ok(ImageBuild {
            built: from == self.me(),
            digest,
            reference,
            from,
            link,
        })
    }
}

fn recovered_log(
    log: Option<BuildLog>,
    output: Output,
    attempt: &str,
    holder: &str,
    digest: &str,
) -> BuildLog {
    let holds = match output {
        Output::Image => "the builder still holds its image",
        Output::Assets => "the registry holds its asset bundle",
    };
    log.unwrap_or_else(|| {
        BuildLog::Output(format!(
            "The output of attempt {attempt} was lost with its execution {holder}: \
                         {holds} {digest}, no longer its output.\n"
        ))
    })
}
