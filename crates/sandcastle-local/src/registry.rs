//! The local `Registry` (PRD §8), the stand's OCI registry container.
//!
//! It is spoken to with `oci-client` over plain HTTP and without authentication (the
//! registry is local to the stand). An asset bundle is one OCI artifact in
//! the repository of its staging incarnation, under the instance's
//! (`sandcastle/<instance>-i/<incarnation>`): an empty config, one gzipped
//! tar layer of the exported files, the artifact type [`ARTIFACT_TYPE`]; it
//! is tagged with the attempt that built it and addressed by its manifest's
//! digest.

use std::{fmt::Write as _, path::Path};

use anyhow::Context;
use async_trait::async_trait;
use oci_client::{
    Client, Reference,
    client::{ClientConfig, ClientProtocol, Config, ImageLayer},
    errors::{OciDistributionError, OciErrorCode},
    manifest::{IMAGE_LAYER_GZIP_MEDIA_TYPE, OCI_IMAGE_MEDIA_TYPE, OciImageManifest},
    secrets::RegistryAuth,
};
use sandcastle_core::providers::{Collected, Recorder, Registry, Scan};
use sha2::{Digest, Sha256};

use crate::gate::Gate;

/// The `artifactType` of an asset bundle's manifest.
pub const ARTIFACT_TYPE: &str = "application/vnd.sandcastle.assets.v1";
/// The empty config of an OCI 1.1 artifact.
const EMPTY_CONFIG: &str = "application/vnd.oci.empty.v1+json";

pub struct OciRegistry {
    client: Client,
    /// For the deletes oci-client has no call for: one client, its
    /// connections reused.
    http: reqwest::Client,
    /// `host:port`, as `cloud.local.registry` names it; with none, every
    /// call fails saying so.
    address: Option<String>,
    /// The instance's part of every repository; the fixed `-i` suffix
    /// keeps the component valid when the instance ends in `-`, as the
    /// image tags do.
    instance: String,
    /// The registry gate of `cloud.local.registry_container`, through which
    /// a reclamation of stored bytes stops and starts the registry; with
    /// none, nothing is reclaimed.
    pub gate: Option<crate::gate::RegistryGate>,
}

impl OciRegistry {
    #[must_use]
    pub fn new(address: Option<String>, instance: &str) -> Self {
        let client = Client::new(ClientConfig {
            protocol: ClientProtocol::Http,
            use_monolithic_push: true,
            ..Default::default()
        });
        Self {
            client,
            http: reqwest::Client::new(),
            address,
            instance: format!("sandcastle/{instance}-i"),
            gate: None,
        }
    }

    /// The repository of the incarnation `inc`.
    fn repository(&self, inc: &str) -> String {
        format!("{}/{inc}", self.instance)
    }

    fn address(&self) -> anyhow::Result<&str> {
        self.address
            .as_deref()
            .context("no registry is configured (cloud.local.registry)")
    }

    /// The reference of `tag` (or of `digest`) in the repository of `inc`,
    /// with no authentication.
    async fn at(&self, inc: &str, tag: &str, digest: bool) -> anyhow::Result<Reference> {
        let address = self.address()?.to_owned();
        let (repository, tag) = (self.repository(inc), tag.to_owned());
        let reference = if digest {
            Reference::with_digest(address.clone(), repository, tag)
        } else {
            Reference::with_tag(address.clone(), repository, tag)
        };
        let auth = RegistryAuth::Anonymous;
        self.client.store_auth_if_needed(&address, &auth).await;
        Ok(reference)
    }

    async fn download(&self, inc: &str, digest: &str, dest: &Path) -> anyhow::Result<()> {
        let reference = self.at(inc, digest, true).await?;
        let auth = RegistryAuth::Anonymous;
        let (body, _) = self
            .client
            .pull_manifest_raw(&reference, &auth, &[OCI_IMAGE_MEDIA_TYPE])
            .await?;
        let manifest: OciImageManifest = serde_json::from_slice(&body)?;
        anyhow::ensure!(
            manifest.artifact_type.as_deref() == Some(ARTIFACT_TYPE),
            "not an asset bundle: artifact type {:?}",
            manifest.artifact_type
        );
        for layer in &manifest.layers {
            let mut bytes = Vec::new();
            self.client.pull_blob(&reference, layer, &mut bytes).await?;
            tar::Archive::new(flate2::read::GzDecoder::new(&bytes[..])).unpack(dest)?;
        }
        Ok(())
    }
}

/// The files under `dir` as a gzipped tar, links kept as links, with
/// neither times nor owners, in the order of their names: the same files
/// give the same digest, whatever order the directory lists them in.
fn pack(dir: &Path) -> std::io::Result<Vec<u8>> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut tar = tar::Builder::new(gz);
    tar.mode(tar::HeaderMode::Deterministic);
    tar.follow_symlinks(false);
    append_sorted(&mut tar, dir, dir)?;
    tar.into_inner()?.finish()
}

fn append_sorted<W: std::io::Write>(
    tar: &mut tar::Builder<W>,
    root: &Path,
    dir: &Path,
) -> std::io::Result<()> {
    let mut entries = std::fs::read_dir(dir)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let path = entry.path();
        let name = path.strip_prefix(root).expect("under the root");
        tar.append_path_with_name(&path, name)?;
        if entry.file_type()?.is_dir() {
            append_sorted(tar, root, &path)?;
        }
    }
    Ok(())
}

fn sha256(bytes: &[u8]) -> String {
    let hex = Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        });
    format!("sha256:{hex}")
}

impl OciRegistry {
    /// A plain unauthenticated DELETE of `what` (`manifests/<digest>` or
    /// `blobs/<digest>`) in the repository of `inc`, which oci-client has no
    /// call for: done when the registry answers success or 404 (unknown).
    async fn delete_at(&self, inc: &str, what: &str, digest: &str) -> anyhow::Result<()> {
        let address = self.address()?;
        let url = format!("http://{address}/v2/{}/{what}", self.repository(inc));
        let status = self
            .http
            .delete(&url)
            .send()
            .await
            .map(|r| r.status())
            .map_err(|e| anyhow::anyhow!("{e:#}"));
        let failed = |why: String| {
            anyhow::anyhow!(
                "deleting {} from the registry {address}: {why}",
                self.reference(inc, digest)
            )
        };
        match status {
            Ok(s) if s.is_success() || s == reqwest::StatusCode::NOT_FOUND => Ok(()),
            Ok(s) => Err(failed(format!("answered {s}"))),
            Err(e) => Err(failed(e.to_string())),
        }
    }
}

#[async_trait]
impl Registry for OciRegistry {
    async fn push(
        &self,
        inc: &str,
        dir: &Path,
        tag: &str,
        record: &Recorder<'_>,
    ) -> anyhow::Result<String> {
        let layer = ImageLayer::new(pack(dir)?, IMAGE_LAYER_GZIP_MEDIA_TYPE.into(), None);
        let config = Config::new(b"{}".to_vec(), EMPTY_CONFIG.into(), None);
        let mut manifest = OciImageManifest::build(std::slice::from_ref(&layer), &config, None);
        manifest.media_type = Some(OCI_IMAGE_MEDIA_TYPE.into());
        manifest.artifact_type = Some(ARTIFACT_TYPE.into());
        let bytes = serde_json::to_vec(&manifest)?;
        let digest = sha256(&bytes);
        let (layer_digest, config_digest) = (&manifest.layers[0].digest, &manifest.config.digest);
        record(&[layer_digest.clone(), config_digest.clone()], &digest)?;
        let pushed = async {
            let reference = self.at(inc, tag, false).await?;
            let client = &self.client;
            client
                .push_blob(&reference, layer.data, layer_digest)
                .await?;
            client
                .push_blob(&reference, config.data, config_digest)
                .await?;
            let kind = OCI_IMAGE_MEDIA_TYPE.parse().expect("a header value");
            client.push_manifest_raw(&reference, bytes, kind).await?;
            anyhow::Ok(())
        };
        pushed.await.map_err(|e| {
            anyhow::anyhow!(
                "pushing {} (tag {tag}) to the registry {}: {e:#}",
                self.reference(inc, &digest),
                self.address.as_deref().unwrap_or("(none)")
            )
        })?;
        Ok(digest)
    }

    async fn find(&self, inc: &str, tag: &str) -> anyhow::Result<Option<String>> {
        let reference = self.at(inc, tag, false).await?;
        let auth = RegistryAuth::Anonymous;
        let found = self
            .client
            .pull_manifest_raw(&reference, &auth, &[OCI_IMAGE_MEDIA_TYPE])
            .await;
        match found {
            Ok((_, digest)) => Ok(Some(digest)),
            Err(OciDistributionError::RegistryError { envelope, .. })
                if envelope
                    .errors
                    .iter()
                    .any(|e| e.code == OciErrorCode::ManifestUnknown) =>
            {
                Ok(None)
            }
            Err(OciDistributionError::ServerError { code: 404, .. }) => Ok(None),
            Err(e) => Err(anyhow::anyhow!(
                "finding the tag {tag} in {} of the registry {}: {e}",
                self.repository(inc),
                self.address()?
            )),
        }
    }

    async fn pull(&self, inc: &str, digest: &str, dest: &Path) -> anyhow::Result<()> {
        self.download(inc, digest, dest).await.map_err(|e| {
            anyhow::anyhow!(
                "pulling {} from the registry {}: {e:#}",
                self.reference(inc, digest),
                self.address.as_deref().unwrap_or("(none)")
            )
        })
    }

    async fn delete(&self, inc: &str, digest: &str) -> anyhow::Result<()> {
        self.delete_at(inc, &format!("manifests/{digest}"), digest)
            .await
    }

    async fn delete_blob(&self, inc: &str, digest: &str) -> anyhow::Result<()> {
        self.delete_at(inc, &format!("blobs/{digest}"), digest)
            .await
    }

    async fn contains(&self, inc: &str, digest: &str) -> anyhow::Result<bool> {
        let reference = self.at(inc, digest, true).await?;
        let auth = RegistryAuth::Anonymous;
        match self.client.fetch_manifest_digest(&reference, &auth).await {
            Ok(_) => Ok(true),
            Err(OciDistributionError::RegistryError { envelope, .. })
                if envelope
                    .errors
                    .iter()
                    .any(|e| e.code == OciErrorCode::ManifestUnknown) =>
            {
                Ok(false)
            }
            Err(OciDistributionError::ServerError { code: 404, .. }) => Ok(false),
            Err(e) => Err(anyhow::anyhow!(
                "checking {} in the registry {}: {e}",
                self.reference(inc, digest),
                self.address()?
            )),
        }
    }

    fn reference(&self, inc: &str, digest: &str) -> String {
        let address = self.address.as_deref().unwrap_or("(no registry)");
        format!("{address}/{}@{digest}", self.repository(inc))
    }

    /// The collector's check on the registry's volume, the registry running;
    /// with no gate configured nothing is eligible.
    async fn eligible(&self, digests: &[String]) -> anyhow::Result<Scan> {
        match &self.gate {
            Some(gate) => gate.check(digests).await,
            None => Ok(Scan::default()),
        }
    }

    /// The gate taken (or, an earlier run's, kept), the registry stopped,
    /// the collector run (after any earlier one ended), what it deleted
    /// recorded, the registry started and answering, the gate released. `registry garbage-collect` is never
    /// used: it collects registry-wide.
    async fn free(&self, digests: &[String], record: &Collected<'_>) -> anyhow::Result<Scan> {
        let Some(gate) = &self.gate else {
            return Ok(Scan::default());
        };
        let me = crate::process::identity(std::process::id())?;
        let id = match gate.take(&me).await? {
            Gate::Taken(id) => id,
            // Left by this hold's earlier run: only its taker meets it.
            Gate::Held { id, kind, .. } if kind == "reclaim" => id,
            Gate::Held { kind, holder, .. } => anyhow::bail!(
                "the registry gate {} is held by {kind} {holder}",
                gate.gate()
            ),
        };
        gate.registry("stop").await?;
        let scan = gate.collect(digests).await?;
        // before any push can link a deleted digest anew
        record(&scan)?;
        gate.registry("start").await?;
        self.probe(&*gate.clock).await?;
        gate.release(&id).await?;
        Ok(scan)
    }
}

/// How long a started registry may take to answer, on the clock.
const STARTED: std::time::Duration = std::time::Duration::from_secs(60);

impl OciRegistry {
    /// Waits until the registry answers `/v2/` (an answer of the API, 200
    /// or 401), asking every second on `clock`, at most [`STARTED`].
    async fn probe(&self, clock: &dyn sandcastle_core::clock::Clock) -> anyhow::Result<()> {
        let second = std::time::Duration::from_secs(1);
        let address = self.address()?;
        let url = format!("http://{address}/v2/");
        let deadline = clock.now() + STARTED;
        loop {
            let status = tokio::select! {
                answer = self.http.get(&url).send() => answer.ok().map(|a| a.status()),
                () = clock.sleep(second) => None,
            };
            if status.is_some_and(|s| s.is_success() || s == reqwest::StatusCode::UNAUTHORIZED) {
                return Ok(());
            }
            if clock.now() >= deadline {
                anyhow::bail!(
                    "the registry {address} did not answer within {}s of its start",
                    STARTED.as_secs()
                );
            }
            clock.sleep(second).await;
        }
    }
}
