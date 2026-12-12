//! The bundle of a run and its apply, under the lock of the staging's `IaC` state.

use std::{collections::BTreeMap, path::Path};

use anyhow::Context;

use crate::{
    binaries::{Got, Resolved},
    bundles::{self, Bundle},
    events::What,
    faults::{during, fault},
    providers::{
        ApplyRequest, Labelled, StackInputs, StackOutput, StateLock, Took, read_env_secrets,
        write_outputs,
    },
    staging::{Lock, Outside, Pending},
    store::StoreError,
    sweep::{self, Held, Take},
};

use super::{
    converge::{Built, Closures, Stop, Why},
    journal::update,
    read,
    run::Run,
};

impl Run<'_> {
    /// The binary the config names, verified, its download or reuse logged.
    pub(super) async fn configured(&self) -> anyhow::Result<Resolved> {
        let iac = self.config.iac.as_ref();
        let resolved = self.c.binaries.configured(iac, &*self.c.iac).await?;
        self.got(&resolved)?;
        Ok(resolved)
    }

    /// Exactly the binary the bundle `digest` recorded, verified, its
    /// download or reuse logged.
    pub(super) async fn exact(&self, digest: &str, bundle: &Bundle) -> anyhow::Result<Resolved> {
        let resolved = self.c.binaries.exact(digest, &bundle.iac).await?;
        self.got(&resolved)?;
        Ok(resolved)
    }

    fn got(&self, resolved: &Resolved) -> Result<(), StoreError> {
        let iac = resolved.iac.clone();
        match &resolved.got {
            Got::Shipped => Ok(()),
            Got::Kept => self.event(What::IacReused {
                binary: iac.binary,
                version: iac.version,
                checksum: iac.checksum,
            }),
            Got::Downloaded { url, published } => self.event(What::IacDownloaded {
                binary: iac.binary,
                version: iac.version,
                url: url.clone(),
                checksum: published.clone(),
            }),
        }
    }

    /// The bundle of a new apply: the files of the closures as
    /// the trust check read them, laid out by [`bundles::layout`], the
    /// inputs, the config's `IaC` environment and the binary resolved for it.
    fn bundle(&self, built: Built, closures: Closures, resolved: &Resolved) -> Bundle {
        let journal = &self.journal;
        let refs = journal
            .result
            .composition
            .iter()
            .map(|(svc, pinned)| (svc.clone(), pinned.sha.clone()))
            .collect();
        let inputs = StackInputs {
            name: journal.result.name.clone(),
            images: built.images,
            assets: built.assets,
            refs,
        };
        let env = self.config.env.clone();
        let env_secrets = self.config.env_secrets.clone();
        let read_state = self.config.read_state.clone();
        let (files, path, modules, overrides, empty) = bundles::layout(
            &closures.entry,
            closures.stack,
            closures.modules,
            closures.remotes,
        );
        Bundle {
            files,
            path,
            modules,
            overrides,
            empty,
            inputs,
            env,
            env_secrets,
            read_state,
            iac: resolved.iac.clone(),
        }
    }

    /// Pull assets by digest and return each service's directory under
    /// `assets/<svc>`. Service builds are untrusted. Reject links escaping
    /// that directory before any `IaC` command can use those assets.
    pub(super) async fn pull_assets(
        &self,
        assets: &BTreeMap<String, String>,
    ) -> anyhow::Result<BTreeMap<String, String>> {
        let mut dirs = BTreeMap::new();
        for (svc, asset) in assets {
            let dest = self.work.join("assets").join(svc);
            let reference = self.c.registry.reference(&self.inc(), asset);
            let pulled = async {
                let layer = self.pull(asset).await?;
                if dest.exists() {
                    std::fs::remove_dir_all(&dest)?;
                }
                std::fs::create_dir_all(&dest)?;
                crate::assets::unpack(&layer, &dest)
                    .with_context(|| format!("unpacking {reference}"))
            };
            pulled
                .await
                .with_context(|| format!("pulling the asset bundle of {svc}"))?;
            self.event(What::AssetPulled {
                service: svc.clone(),
                reference,
            })?;
            dirs.insert(svc.clone(), dest.display().to_string());
        }
        Ok(dirs)
    }

    /// Each shared state of `sources` read now and written, outputs only,
    /// into a new directory of this run's ([`write_outputs`]): the
    /// files, in order. Run within the step `iac`, which a source that
    /// cannot be read fails, naming it.
    pub(super) async fn read_shared(
        &self,
        sources: &[String],
    ) -> anyhow::Result<Vec<std::path::PathBuf>> {
        write_outputs(&*self.c.states, sources, &self.work).await
    }

    /// The request that runs `bundle`, its files materialised into this
    /// run's `stack` directory, the stack given `assets`, the directories
    /// [`Run::pull_assets`] made of the digests the bundle names, and
    /// `read`, the files [`Run::read_shared`] wrote of its `read_state`;
    /// `binary` is the verified executable of the bundle's binary; each
    /// secret of the bundle's `env_secrets` is read again now
    /// ([`read_env_secrets`]).
    pub(super) async fn request(
        &self,
        bundle: &Bundle,
        binary: &Path,
        assets: &BTreeMap<String, String>,
        read: &[std::path::PathBuf],
    ) -> anyhow::Result<ApplyRequest> {
        let mut inputs = bundle.inputs.clone();
        // Only released bundles need a repository supplied by the adapter.
        for image in inputs.images.values_mut() {
            *image = self.c.builder.pinned(image);
        }
        inputs.assets.clone_from(assets);
        let secrets = read_env_secrets(&*self.c.secrets, &bundle.env_secrets).await?;
        Ok(ApplyRequest {
            stop_at: Some(self.stop_at),
            binary: binary.display().to_string(),
            iac: bundle.iac.binary.clone(),
            work: self.work.clone(),
            dir: bundle.materialise(&self.work.join("stack"))?,
            inputs,
            env: bundle.env.clone(),
            secrets,
            read_state: read.to_vec(),
            bundle: bundle.digest(),
        })
    }

    /// The hold of a replay on each asset its pending `bundle` pins, bound
    /// to no entry, and the check that the registry holds it: one gone
    /// cannot be built again here.
    pub(super) async fn hold_replayed(&self, bundle: &Bundle) -> anyhow::Result<()> {
        for (svc, asset) in &bundle.inputs.assets {
            if !self.hold_asset(asset, Take::Made(None)).await? {
                let reference = self.c.registry.reference(&self.inc(), asset);
                anyhow::bail!(
                    "the asset bundle of {svc}, {reference}, is no longer in the registry: the replay cannot apply it"
                );
            }
        }
        Ok(())
    }

    /// Applies a bundle (its assets the directories `assets`) and records its URLs, which stay when a later step
    /// fails: the bundle of what was `built` (written to the Store first), or
    /// with none the pending bundle a dead execution of this seq left, which
    /// needs nothing from GitHub. Before it applies, the containers labelled
    /// with the staging are checked against its state: a replay
    /// first removes those its dead start created ([`Run::recover`]); with
    /// any other outside it, nothing is applied and they are returned, each
    /// with the command that imports it as this apply would run.
    pub(super) async fn apply(
        &self,
        built: Option<(Built, Closures)>,
        resolved: Resolved,
        assets: &BTreeMap<String, String>,
        read: &[std::path::PathBuf],
    ) -> anyhow::Result<Result<StackOutput, Vec<Outside>>> {
        let (store, name) = (&*self.c.store, self.name());
        let (digest, bundle, replay) = if let Some((built, files)) = built {
            let bundle = self.bundle(built, files, &resolved);
            let (digest, inc) = (bundle.digest(), self.inc());
            let (record, me) = (sweep::bundle_key(&inc, &digest), self.me());
            // Held before the journal names it. One absent, or taken by
            // a removal at the generation read, is held as made and
            // written anew, which that removal then loses.
            let key = bundles::bundle_key(&inc, &digest);
            let held = match store.get(&key)? {
                Some(b) => {
                    let bound = Take::Reuse(&key, b.generation);
                    sweep::hold(store, &record, &digest, &me, bound)? == Held::Taken
                }
                None => false,
            };
            if !held {
                sweep::hold(store, &record, &digest, &me, Take::Made(None))?;
                bundles::store(store, &inc, &bundle, true)?;
            }
            (digest, bundle, false)
        } else {
            let pending = self.journal.pending.as_ref().expect("a replay's pending");
            let bundle = bundles::read(store, &self.inc(), &pending.bundle)?;
            (pending.bundle.clone(), bundle, true)
        };
        let request = self.request(&bundle, &resolved.path, assets, read).await?;
        for image in request.inputs.images.values() {
            self.c.builder.prepare(image).await?;
        }
        // The request's directory, which the import commands name, stays
        // under this run's work directory until a destroy removes the
        // staging's.
        let labelled = self.c.remnants.containers(name).await?;
        if !labelled.is_empty() {
            let mut outside = self.c.iac.outside(&request, &labelled).await?;
            if replay && !outside.is_empty() {
                outside = self.recover(&request, &labelled, outside).await?;
            }
            if !outside.is_empty() {
                // Referenced, as for a failed apply: a container imported
                // with its command is in the state this bundle's destroy runs.
                update(store, name, |j| {
                    if j.bundles.last() != Some(&digest) {
                        j.bundles.push(digest.clone());
                    }
                })?;
                return Ok(Err(outside));
            }
        }
        self.event(What::ApplyBundle {
            bundle: digest.clone(),
            replay,
        })?;
        // Referenced before the apply runs, so that a partly applied staging
        // can be destroyed; whatever seq is the latest by then, since it is
        // what the staging has deployed. The earlier bundles stay until this
        // apply succeeds: if it fails before it touches the state, they still
        // own it. The pending attempt names this execution until it ends.
        let pending = Pending {
            bundle: digest.clone(),
            seq: self.seq(),
            execution: self.c.execution.clone(),
        };
        update(store, name, |j| {
            if j.bundles.last() != Some(&digest) {
                j.bundles.push(digest.clone());
            }
            j.pending = Some(pending.clone());
        })?;
        fault!(self.c.faults, "after-pending");
        let ran = during!(self.c.faults, "mid-apply", self.c.iac.apply(&request)).await;
        let ran = match ran {
            Ok(ran) => ran,
            Err(e) => {
                update(store, name, |j| j.pending = None)?;
                return Err(e);
            }
        };
        // Pending until the one write that makes it the good bundle: an
        // execution that dies in between leaves it to be replayed.
        self.keep(&ran.output)?;
        let output = ran.value;
        let seq = self.seq();
        update(store, name, |j| {
            j.bundles = vec![digest.clone()];
            j.good = Some(digest.clone());
            j.pending = None;
            if j.result.seq == seq {
                j.result.urls = output.urls.clone();
            }
        })?;
        Ok(Ok(output))
    }

    /// Removes, before a replay of the current seq's pending bundle, what
    /// its dead start created outside the state: each container
    /// of `outside` that the instance created (`by_instance`) since the
    /// seq's first start was claimed (both to the nanosecond: the local
    /// adapter reads the time from `docker container inspect`, not from
    /// `docker ps`, which cuts it to the second), each removed only while
    /// it is still the one found. What is left outside is returned: any other
    /// container, or, when a removal found its container gone or replaced,
    /// all that is outside then.
    async fn recover(
        &self,
        request: &ApplyRequest,
        labelled: &[Labelled],
        outside: Vec<Outside>,
    ) -> anyhow::Result<Vec<Outside>> {
        let Some(since) = self.journal.lease.as_ref().map(|l| l.first) else {
            return Ok(outside);
        };
        let dead_starts = |o: &Outside| {
            labelled
                .iter()
                .find(|l| l.id == o.id)
                .filter(|l| l.by_instance && l.created.is_some_and(|at| at >= since))
        };
        let mut left = Vec::new();
        let mut refused = false;
        for o in outside {
            match dead_starts(&o) {
                Some(found) if self.c.clock.now() < self.stop_at => {
                    refused |= !self.c.remnants.remove(found).await?;
                }
                Some(_) => refused = true,
                None => left.push(o),
            }
        }
        if refused {
            let labelled = self.c.remnants.containers(self.name()).await?;
            return self.c.iac.outside(request, &labelled).await;
        }
        Ok(left)
    }

    /// Takes the record of the staging's state lock for this execution,
    /// before an apply or a destroy: the journal names this
    /// execution as its locker first, and the record is written only while
    /// there is none. A record found is released at the generation read
    /// when its holder is the dead execution the journal names as the
    /// locker (or this one), or it is the one an approver's `unlock`
    /// released for this seq; a release that finds it changed releases
    /// nothing, and the record then found stays. Any other record stops the
    /// seq in `needs_attention`, nothing applied. A failure of the backend
    /// fails the seq at `step`.
    pub(super) async fn hold(&self, step: &str) -> Result<StateLock, Stop> {
        let (state, store, name) = (&*self.c.state, &*self.c.store, self.name());
        let me = self.c.execution.as_str();
        let fail =
            |e: anyhow::Error| self.failed(step, e.context(format!("the state lock of {name}")));
        let mut judged = false;
        loop {
            if let Some(lock) = state.lock(name).await.map_err(fail)? {
                if !judged && self.releasable(&lock).await.map_err(fail)? {
                    judged = true;
                    if state.release(name, lock.generation).await.map_err(fail)? {
                        self.event(What::LockReleased {
                            lock: lock.id,
                            generation: lock.generation,
                            holder: lock.holder,
                        })
                        .map_err(Stop::store)?;
                    }
                    continue;
                }
                return Err(Stop::Attention(Why::Lock(Lock {
                    id: lock.id,
                    generation: lock.generation,
                    holder: lock.holder,
                })));
            }
            update(store, name, |j| j.locker = Some(me.into())).map_err(Stop::store)?;
            if let Took::Mine(lock) = state.take(name, me).await.map_err(fail)? {
                fault!(self.c.faults, "after-lock");
                return Ok(lock);
            }
        }
    }

    /// Whether `lock` may be released by this execution: the dead locker's
    /// (or its own), or the one an approver released for this seq.
    async fn releasable(&self, lock: &StateLock) -> anyhow::Result<bool> {
        let Some((_, journal)) = read(&*self.c.store, self.name())? else {
            return Ok(false);
        };
        let approved = journal.unlocked.as_ref().is_some_and(|u| {
            journal.result.seq == self.seq() && u.id == lock.id && u.generation == lock.generation
        });
        if approved {
            return Ok(true);
        }
        if journal.locker.as_deref() != Some(lock.holder.as_str()) {
            return Ok(false);
        }
        Ok(lock.holder == self.c.execution || !self.c.executor.alive(&lock.holder).await?)
    }

    /// Releases the record this execution took, at its generation, and
    /// stops naming itself the locker. A release that fails leaves both: the
    /// next execution that needs the state releases it.
    pub(super) async fn unhold(&self, lock: &StateLock) -> Result<(), Stop> {
        let name = self.name();
        if let Err(e) = self.c.state.release(name, lock.generation).await {
            eprintln!("{name}: releasing the state lock {}: {e:#}", lock.id);
            return Ok(());
        }
        let me = &self.c.execution;
        update(&*self.c.store, name, |j| {
            if j.locker.as_ref() == Some(me) {
                j.locker = None;
            }
        })
        .map_err(Stop::store)?;
        Ok(())
    }
}
