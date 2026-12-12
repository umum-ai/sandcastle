//! The build step of a run: the images and asset bundles of its services, reused
//! by build key or built, pushed and held.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use crate::{
    builds::{self, Entry, Unpublished, Unread},
    config::Output,
    events::What,
    faults::{during, fault},
    providers::{Attempt, BuildLog, BuildRequest, Builder},
    staging::{BuildRef, ImageBuild},
    store::{StoreError, faulted},
    sweep::{self, Held, Take},
};

use super::{POLL, converge::Built, guards::Made, journal::claim_taken, run::Run};

mod step;
use step::Step;

impl Run<'_> {
    pub(super) async fn fetch(&self, repo: &str, sha: &str, dest: &Path) -> anyhow::Result<()> {
        if dest.exists() {
            std::fs::remove_dir_all(dest)?;
        }
        std::fs::create_dir_all(dest)?;
        self.c.github.fetch(repo, sha, dest).await
    }

    /// The build: each service's context fetched at its pinned SHA into
    /// this run's own directory, its key computed, its image or asset bundle
    /// reused from this incarnation's index or built. Each is recorded in
    /// the result block and the events as it is known.
    pub(super) async fn build(&self) -> anyhow::Result<Built> {
        let journal = &self.journal;
        let owner = journal.image_builder.as_deref();
        let mut pinned_owner = owner.is_some();
        let (mut images, mut assets) = (BTreeMap::new(), BTreeMap::new());
        let mut keys = BTreeSet::new();
        for (svc, pinned) in &journal.result.composition {
            let service = self
                .config
                .services
                .get(svc)
                .ok_or_else(|| anyhow::anyhow!("service {svc} is no longer in the config"))?;
            // The context's last path component is unique to this run and
            // attempt: BuildKit reuses its synced copy of an earlier context
            // with the same last component and skips the files whose size and
            // mtime match, so `src/hello` of two runs built the older one's file.
            let context = self
                .work
                .join("src")
                .join(format!("{svc}-{}", builds::attempt_id()?));
            self.fetch(&service.repo, &pinned.sha, &context).await?;
            let build = &service.build;
            anyhow::ensure!(
                !build.dockerfile.is_empty()
                    && Path::new(&build.dockerfile).components().all(|p| matches!(
                        p,
                        std::path::Component::Normal(_) | std::path::Component::CurDir
                    )),
                "Dockerfile must be relative to the service context"
            );
            let secrets = self.config.build_secrets_of(svc)?;
            let request = BuildRequest {
                context,
                dockerfile: build.dockerfile.clone(),
                target: build.target.clone(),
                args: build.args_for(self.name()),
                output: build.output,
                attempt: String::new(),
                inc: self.inc(),
                destination: None,
                secrets,
            };
            let builder = self.c.builder.selected(build.output, owner)?;
            let route = builder.owner();
            if build.output == Output::Image && !pinned_owner && route.is_some() {
                self.record(|j| j.image_builder.clone_from(&route))?;
                pinned_owner = true;
            }
            let version = builder.version().await?;
            let version = if let Some(id) = route {
                format!("{id} {version}")
            } else {
                version
            };
            let key = builds::key(&request, &version)?;
            let step = Step {
                run: self,
                builder,
                repo: &service.repo,
                sha: &pinned.sha,
            };
            let mut image = step.image(svc, &key, request).await?;
            // a service sharing its key with an earlier one of this run reuses its image
            image.built &= keys.insert(key);
            if build.output == Output::Assets {
                image.reference = Some(self.c.registry.reference(&self.inc(), &image.digest));
            }
            let (service, digest) = (svc.clone(), image.digest.clone());
            if build.output == Output::Image
                && let Some((_, hash)) = digest.split_once('@')
            {
                image.digest = hash.to_owned();
                image.reference = Some(digest.clone());
            }
            self.record(|j| {
                j.result.builds.insert(svc.clone(), image.clone());
            })?;
            match build.output {
                Output::Image => {
                    self.event(What::Image { service, image })?;
                    images.insert(svc.clone(), digest);
                }
                Output::Assets => {
                    self.event(What::Asset { service, image })?;
                    assets.insert(svc.clone(), digest);
                }
            }
        }
        Ok(Built { images, assets })
    }

    pub(super) fn me(&self) -> BuildRef {
        BuildRef {
            name: self.name().into(),
            seq: self.seq(),
        }
    }

    /// The hold of this seq on the asset bundle `digest`, taken as `take`
    /// says, then the check that the registry holds it: `false` when the
    /// reuse is refused or the digest is absent. A record being deleted
    /// takes no hold: it is waited for, polled on the clock as a live claim
    /// is, until it is gone. The check is asked again while its fault may
    /// pass ([`Run::check_asset`]).
    pub(super) async fn hold_asset(&self, digest: &str, take: Take<'_>) -> anyhow::Result<bool> {
        let (c, inc) = (self.c, self.inc());
        let record = sweep::asset_key(&inc, digest);
        loop {
            match sweep::hold(&*c.store, &record, digest, &self.me(), take)? {
                Held::Taken => break,
                Held::Refused => return Ok(false),
                Held::Deleting => c.clock.sleep(POLL).await,
            }
        }
        self.check_asset(digest).await
    }
}
