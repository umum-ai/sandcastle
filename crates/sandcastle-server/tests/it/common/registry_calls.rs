//! The registry double's answers to the `Registry` trait: pushes, pulls,
//! deletes, scans and collections.

use std::{path::Path, time::Duration};

use async_trait::async_trait;
use sandcastle_core::{
    again::SILENCE,
    clock::Clock,
    providers::{Collected, Recorder, Registry, Scan, refused},
};
use sha2::Digest as _;

use super::{
    Call, FakeRegistry, Files, PushError, REGISTRY, empty_config, files, hex,
    registry_checks::{Checks, unanswered},
};

impl FakeRegistry {
    /// A read of a tag or a bundle, `at` naming it, that just came and meets
    /// what `reads` says: its silence ends after [`SILENCE`], as the adapter
    /// drops it in a staging's run.
    async fn read(&self, reads: &Checks, at: &str) -> anyhow::Result<()> {
        let _read = reads.begin(&self.clock);
        if *self.down.lock().unwrap() || *self.stopped.lock().unwrap() {
            return Err(unanswered(at, "Connection refused (os error 111)"));
        }
        tokio::select! {
            biased;
            met = reads.fault(at) => met,
            () = self.clock.sleep(SILENCE) => Err(unanswered(at, "nothing came for 20s")),
        }
    }
}

#[async_trait]
impl Registry for FakeRegistry {
    async fn push(
        &self,
        inc: &str,
        dir: &Path,
        tag: &str,
        record: &Recorder<'_>,
    ) -> anyhow::Result<String> {
        let files = files(dir)?;
        let layer_bytes = serde_json::to_vec(&files)?;
        let layer = format!("sha256:{}", hex(&sha2::Sha256::digest(&layer_bytes)));
        let config = empty_config();
        let manifest = format!("{layer} {config}");
        let digest = format!("sha256:{}", hex(&sha2::Sha256::digest(&manifest)));
        let at = format!("pushing {} (tag {tag}) to", self.reference(inc, &digest));
        record(&[layer.clone(), config.clone()], &digest)?;
        self.refused(&at)?;
        let error = *self.push_error.lock().unwrap();
        let failed = |why: &str| Err(anyhow::anyhow!("{at} the registry {REGISTRY}: {why}"));
        if matches!(error, Some(PushError::Refused)) {
            return failed("500 Internal Server Error");
        }
        {
            let mut contents = self.contents.lock().unwrap();
            contents.insert(layer.clone(), files);
            contents.insert(config.clone(), Files::new());
        }
        (self.layers.lock().unwrap()).insert(layer.clone(), sandcastle_core::assets::pack(dir)?);
        self.store_data(&layer, layer_bytes.len());
        self.store_data(&config, 2);
        self.change(inc, |r| r.blobs.extend([layer.clone(), config.clone()]));
        if matches!(error, Some(PushError::Interrupted)) {
            return failed("connection reset by peer");
        }
        let Ok(wait) = self.wait(Call::Push) else {
            return failed("500 Internal Server Error");
        };
        self.pushes.lock().unwrap().push(tag.into());
        let (repos, stored, log) = (self.repos.clone(), self.stored.clone(), self.log.clone());
        let (trapped, stops, inc, tag, put) = (
            self.trapped.clone(),
            self.stops.clone(),
            inc.to_owned(),
            tag.to_owned(),
            digest.clone(),
        );
        let (Ok(tag_wait), Ok(current_wait)) = (self.wait(Call::Tag), self.wait(Call::Current))
        else {
            return failed("500 Internal Server Error");
        };
        let held = wait.is_some() || tag_wait.is_some() || current_wait.is_some();
        let land = async move {
            // held once validated: a stop of the registry cuts it
            let sent = *stops.lock().unwrap();
            let cut = || {
                let cut = *stops.lock().unwrap() != sent;
                if cut {
                    log.lock().unwrap().push(format!("cut {put}"));
                }
                cut
            };
            // each trapped point waits before its write: the revision and its
            // link, the tag's index link, then its current link
            for (step, wait) in [wait, tag_wait, current_wait].into_iter().enumerate() {
                if let Some(wait) = wait {
                    trapped.notify_one();
                    wait.await;
                    if cut() {
                        return false;
                    }
                }
                let mut repos = repos.lock().unwrap();
                let repo = repos.entry(inc.clone()).or_default();
                match step {
                    0 => {
                        let len = manifest.len() as u64;
                        stored.lock().unwrap().insert(put.clone(), len);
                        let blobs = [layer.clone(), config.clone()];
                        repo.manifests.insert(put.clone(), blobs);
                    }
                    1 => {
                        repo.index.insert(tag.clone(), put.clone());
                    }
                    _ => {
                        repo.tags.insert(tag.clone(), put.clone());
                    }
                }
                drop(repos);
            }
            log.lock().unwrap().push(format!("pushed {put}"));
            true
        };
        // a held put lands also once its sender is gone; else at once
        let landed = if held {
            tokio::spawn(land).await?
        } else {
            land.await
        };
        if !landed {
            return failed("connection reset by peer");
        }
        tokio::task::yield_now().await;
        if matches!(error, Some(PushError::Lost)) {
            return failed("connection closed before message completed");
        }
        Ok(digest)
    }

    async fn find(&self, inc: &str, tag: &str) -> anyhow::Result<Option<String>> {
        let at = format!("finding the tag {tag} in the registry {REGISTRY}");
        self.read(&self.finds, &at).await?;
        Ok(self.tagged(inc, tag))
    }

    async fn pull(&self, inc: &str, digest: &str) -> anyhow::Result<Vec<u8>> {
        let at = format!(
            "pulling {} from the registry {REGISTRY}",
            self.reference(inc, digest)
        );
        self.read(&self.downloads, &at).await?;
        self.pulls.lock().unwrap().push(digest.into());
        if !self.holds(inc, digest) {
            anyhow::bail!("{at}: MANIFEST_UNKNOWN");
        }
        let unknown = || anyhow::anyhow!("{at}: BLOB_UNKNOWN");
        // both blobs linked: the files it holds, as the adapter packed them
        self.files(inc, digest).ok_or_else(unknown)?;
        let layer = self.layer_of(inc, digest).ok_or_else(unknown)?;
        let layer = self.layers.lock().unwrap().get(&layer).cloned();
        layer.ok_or_else(unknown)
    }

    async fn delete(&self, inc: &str, digest: &str) -> anyhow::Result<()> {
        let reference = self.reference(inc, digest);
        let at = format!("deleting {reference} from");
        self.refused(&at)?;
        let (inc, digest) = (inc.to_owned(), digest.to_owned());
        let repos = self.repos.clone();
        let change = move || {
            let mut repos = repos.lock().unwrap();
            let repo = repos.entry(inc).or_default();
            // the tags whose current link names it; an index link alone stays
            let untagged: Vec<_> = repo
                .tags
                .iter()
                .filter(|(_, d)| **d == digest)
                .map(|(t, _)| t.clone())
                .collect();
            for tag in &untagged {
                repo.tags.remove(tag);
                repo.index.remove(tag);
            }
            let removed = repo.manifests.remove(&digest).is_some();
            drop(repos);
            removed
        };
        self.land(Call::Delete, &at, change, reference).await
    }

    async fn delete_tag(&self, inc: &str, tag: &str) -> anyhow::Result<()> {
        let reference = self.destination(inc, tag);
        let at = format!("deleting {reference} from");
        self.refused(&at)?;
        let (inc, tag) = (inc.to_owned(), tag.to_owned());
        let repos = self.repos.clone();
        let change = move || {
            let mut repos = repos.lock().unwrap();
            let repo = repos.entry(inc).or_default();
            let current = repo.tags.remove(&tag).is_some();
            let indexed = repo.index.remove(&tag).is_some();
            drop(repos);
            current || indexed
        };
        self.land(Call::Delete, &at, change, reference).await
    }

    async fn delete_blob(&self, inc: &str, digest: &str) -> anyhow::Result<()> {
        let reference = self.reference(inc, digest);
        let at = format!("deleting the blob {reference} from");
        self.refused(&at)?;
        let (inc, digest) = (inc.to_owned(), digest.to_owned());
        let repos = self.repos.clone();
        let change = move || {
            let mut repos = repos.lock().unwrap();
            let removed = repos.entry(inc).or_default().blobs.remove(&digest);
            drop(repos);
            removed
        };
        self.land(Call::DeleteBlob, &at, change, format!("blob {reference}"))
            .await
    }

    async fn contains(&self, inc: &str, digest: &str) -> anyhow::Result<bool> {
        let _check = self.checks.begin(&self.clock);
        let at = format!(
            "checking {} in the registry {REGISTRY}",
            self.reference(inc, digest)
        );
        if *self.down.lock().unwrap() || *self.stopped.lock().unwrap() {
            return Err(unanswered(&at, "Connection refused (os error 111)"));
        }
        self.checks.fault(&at).await?;
        let stops = *self.stops.lock().unwrap();
        match self.wait(Call::Contains) {
            Err(()) => return Err(refused(500, format!("{at}: 500 Internal Server Error"))),
            Ok(Some(wait)) => {
                self.trapped.notify_one();
                wait.await;
            }
            Ok(None) => {}
        }
        if *self.stops.lock().unwrap() != stops {
            return Err(unanswered(&at, "connection reset by peer"));
        }
        Ok(self.holds(inc, digest))
    }

    fn reference(&self, inc: &str, digest: &str) -> String {
        format!("{REGISTRY}/{}@{digest}", self.repository(inc))
    }

    fn destination(&self, inc: &str, tag: &str) -> String {
        format!("{REGISTRY}/{}:{tag}", self.repository(inc))
    }

    async fn eligible(&self, digests: &[String]) -> anyhow::Result<Scan> {
        let mut scan = {
            let (repos, stored) = (self.repos.lock().unwrap(), self.stored.lock().unwrap());
            Self::scan(&repos, &stored, digests)
        };
        self.unresolved(&mut scan)?;
        Ok(scan)
    }

    async fn free(&self, digests: &[String], record: &Collected<'_>) -> anyhow::Result<Scan> {
        let faults = self.faults.lock().unwrap().clone();
        let kept = self.gate.lock().unwrap().clone();
        match kept.as_deref() {
            None => {
                *self.gate.lock().unwrap() = Some("reclaim".into());
                self.saw("gate");
            }
            Some("reclaim") => self.saw("gate kept"),
            Some(other) => anyhow::bail!("the registry gate is held by {other}"),
        }
        let pause = self.free_pause.lock().unwrap().take();
        if let Some(pause) = pause {
            self.free_paused.notify_one();
            let _ = pause.await;
        }
        if std::mem::take(&mut *self.fail_free.lock().unwrap()) {
            anyhow::bail!("docker stop (the registry): Cannot connect to the Docker daemon");
        }
        *self.stopped.lock().unwrap() = true;
        *self.stops.lock().unwrap() += 1;
        self.saw("stop");
        faults.at("reclaim-after-stop").await;
        // A collector an earlier run left ends first.
        while *self.collecting.lock().unwrap() {
            self.clock.sleep(Duration::from_secs(1)).await;
        }
        self.saw(format!("collector {}", digests.join(" ")));
        let scan = self.collector(digests).await?;
        faults.at("reclaim-after-collect").await;
        record(&scan)?;
        self.saw("recorded");
        faults.at("reclaim-before-start").await;
        *self.stopped.lock().unwrap() = false;
        self.saw("start");
        faults.at("reclaim-after-start").await;
        self.saw("probe");
        *self.gate.lock().unwrap() = None;
        self.saw("released");
        Ok(scan)
    }
}
