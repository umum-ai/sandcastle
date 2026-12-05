//! The local `Registry` (PRD §8): the stand's OCI registry container, spoken
//! to with `oci-client` over plain HTTP and without authentication (the
//! registry is local to the stand). An asset bundle is one OCI artifact in
//! the instance's repository: an empty config, one gzipped tar layer of the
//! exported files, the artifact type [`ARTIFACT_TYPE`]; it is tagged with the
//! attempt that built it and addressed by its manifest's digest.

use std::path::Path;

use anyhow::Context;
use async_trait::async_trait;
use oci_client::{
    Client, Reference,
    client::{ClientConfig, ClientProtocol, Config, ImageLayer},
    errors::{OciDistributionError, OciErrorCode},
    manifest::{IMAGE_LAYER_GZIP_MEDIA_TYPE, OCI_IMAGE_MEDIA_TYPE, OciImageManifest},
    secrets::RegistryAuth,
};
use sandcastle_core::providers::Registry;
use sha2::{Digest, Sha256};

/// The `artifactType` of an asset bundle's manifest.
pub const ARTIFACT_TYPE: &str = "application/vnd.sandcastle.assets.v1";
/// The empty config of an OCI 1.1 artifact.
const EMPTY_CONFIG: &str = "application/vnd.oci.empty.v1+json";

pub struct OciRegistry {
    client: Client,
    /// `host:port`, as `cloud.local.registry` names it; with none, every
    /// call fails saying so.
    address: Option<String>,
    /// The instance's repository; the fixed `-i` suffix keeps the component
    /// valid when the instance ends in `-`, as the image tags do.
    repository: String,
}

impl OciRegistry {
    pub fn new(address: Option<String>, instance: &str) -> Self {
        let client = Client::new(ClientConfig {
            protocol: ClientProtocol::Http,
            use_monolithic_push: true,
            ..Default::default()
        });
        Self {
            client,
            address,
            repository: format!("sandcastle/{instance}-i/assets"),
        }
    }

    fn address(&self) -> anyhow::Result<&str> {
        self.address
            .as_deref()
            .context("no registry is configured (cloud.local.registry)")
    }

    /// The reference of `tag` (or of `digest`), with no authentication.
    async fn at(&self, tag: &str, digest: bool) -> anyhow::Result<Reference> {
        let address = self.address()?.to_owned();
        let (repository, tag) = (self.repository.clone(), tag.to_owned());
        let reference = if digest {
            Reference::with_digest(address.clone(), repository, tag)
        } else {
            Reference::with_tag(address.clone(), repository, tag)
        };
        let auth = RegistryAuth::Anonymous;
        self.client.store_auth_if_needed(&address, &auth).await;
        Ok(reference)
    }

    async fn download(&self, digest: &str, dest: &Path) -> anyhow::Result<()> {
        let reference = self.at(digest, true).await?;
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
    entries.sort_by_key(|e| e.file_name());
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
    let hex: String = Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("sha256:{hex}")
}

#[async_trait]
impl Registry for OciRegistry {
    async fn push(&self, dir: &Path, tag: &str) -> anyhow::Result<String> {
        let layer = ImageLayer::new(pack(dir)?, IMAGE_LAYER_GZIP_MEDIA_TYPE.into(), None);
        let config = Config::new(b"{}".to_vec(), EMPTY_CONFIG.into(), None);
        let mut manifest = OciImageManifest::build(std::slice::from_ref(&layer), &config, None);
        manifest.media_type = Some(OCI_IMAGE_MEDIA_TYPE.into());
        manifest.artifact_type = Some(ARTIFACT_TYPE.into());
        let bytes = serde_json::to_vec(&manifest)?;
        let digest = sha256(&bytes);
        let pushed = async {
            let reference = self.at(tag, false).await?;
            let client = &self.client;
            client
                .push_blob(&reference, layer.data, &manifest.layers[0].digest)
                .await?;
            client
                .push_blob(&reference, config.data, &manifest.config.digest)
                .await?;
            let kind = OCI_IMAGE_MEDIA_TYPE.parse().expect("a header value");
            client.push_manifest_raw(&reference, bytes, kind).await?;
            anyhow::Ok(())
        };
        pushed.await.map_err(|e| {
            anyhow::anyhow!(
                "pushing {} (tag {tag}) to the registry {}: {e:#}",
                self.reference(&digest),
                self.address.as_deref().unwrap_or("(none)")
            )
        })?;
        Ok(digest)
    }

    async fn find(&self, tag: &str) -> anyhow::Result<Option<String>> {
        let reference = self.at(tag, false).await?;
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
                "finding the tag {tag} in the registry {}: {e}",
                self.address()?
            )),
        }
    }

    async fn pull(&self, digest: &str, dest: &Path) -> anyhow::Result<()> {
        self.download(digest, dest).await.map_err(|e| {
            anyhow::anyhow!(
                "pulling {} from the registry {}: {e:#}",
                self.reference(digest),
                self.address.as_deref().unwrap_or("(none)")
            )
        })
    }

    async fn delete(&self, digest: &str) -> anyhow::Result<()> {
        let address = self.address()?;
        // oci-client has no manifest delete: a plain unauthenticated request.
        let url = format!("http://{address}/v2/{}/manifests/{digest}", self.repository);
        let status = reqwest::Client::new()
            .delete(&url)
            .send()
            .await
            .map(|r| r.status())
            .map_err(|e| anyhow::anyhow!("{e:#}"));
        let failed = |why: String| {
            anyhow::anyhow!(
                "deleting {} from the registry {address}: {why}",
                self.reference(digest)
            )
        };
        match status {
            Ok(s) if s.is_success() || s == reqwest::StatusCode::NOT_FOUND => Ok(()),
            Ok(s) => Err(failed(format!("answered {s}"))),
            Err(e) => Err(failed(e.to_string())),
        }
    }

    async fn contains(&self, digest: &str) -> anyhow::Result<bool> {
        let reference = self.at(digest, true).await?;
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
                self.reference(digest),
                self.address()?
            )),
        }
    }

    fn reference(&self, digest: &str) -> String {
        let address = self.address.as_deref().unwrap_or("(no registry)");
        format!("{address}/{}@{digest}", self.repository)
    }
}
