//! The stand's OCI registry container stores the local adapter's asset bundles.
//!
//! It is spoken to with `oci-client` over plain HTTP and without authentication (the
//! registry is local to the stand). An asset bundle is one OCI artifact in
//! the repository of its staging incarnation, under the instance's
//! (`sandcastle/<instance>-i/<incarnation>`): an empty config, one gzipped
//! tar layer of the exported files, the artifact type [`ARTIFACT_TYPE`]
//! (the layout of `sandcastle_core::assets`); it is tagged with the attempt
//! that built it and addressed by its manifest's digest.

use std::path::Path;

use anyhow::Context;
use async_trait::async_trait;
use oci_client::{
    Client, Reference,
    client::{ClientConfig, ClientProtocol},
    manifest::OCI_IMAGE_MEDIA_TYPE,
    secrets::RegistryAuth,
};
use reqwest::{Method, StatusCode};
pub use sandcastle_core::assets::ARTIFACT_TYPE;
use sandcastle_core::{
    answer::{Answer, whole},
    assets,
    providers::{Collected, Recorder, Registry, Scan},
};

use crate::gate::Gate;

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

    /// The answer to a GET or HEAD of `what` (`manifests/<ref>`,
    /// `blobs/<digest>`) in the repository of `inc`.
    async fn read(&self, method: Method, inc: &str, what: &str) -> anyhow::Result<Answer> {
        let address = self.address()?;
        let url = format!("http://{address}/v2/{}/{what}", self.repository(inc));
        let request = self.http.request(method, &url);
        whole(request.header("Accept", assets::MANIFEST)).await
    }

    /// The body of `blobs/<digest>` or `manifests/<digest>`, its digest
    /// checked.
    async fn content(&self, inc: &str, kind: &str, digest: &str) -> anyhow::Result<Vec<u8>> {
        let what = format!("{kind}/{digest}");
        let answer = self.read(Method::GET, inc, &what).await?;
        anyhow::ensure!(answer.status.is_success(), "answered {}", answer.status);
        anyhow::ensure!(
            assets::sha256(&answer.body) == digest,
            "its {kind} of the digest {digest} have another"
        );
        Ok(answer.body)
    }

    async fn download(&self, inc: &str, digest: &str) -> anyhow::Result<Vec<u8>> {
        let layer = assets::layer_of(&self.content(inc, "manifests", digest).await?)?;
        self.content(inc, "blobs", &layer).await
    }
}

impl OciRegistry {
    /// A plain unauthenticated DELETE of `what` (`manifests/<digest>`,
    /// `manifests/<tag>` or `blobs/<digest>`) in the repository of `inc`,
    /// which oci-client has no call for, its failure naming `shown`: done
    /// when the registry answers success or 404 (unknown).
    async fn delete_at(&self, inc: &str, what: &str, shown: String) -> anyhow::Result<()> {
        let address = self.address()?;
        let url = format!("http://{address}/v2/{}/{what}", self.repository(inc));
        let status = self
            .http
            .delete(&url)
            .send()
            .await
            .map(|r| r.status())
            .map_err(|e| anyhow::anyhow!("{e:#}"));
        let failed =
            |why: String| anyhow::anyhow!("deleting {shown} from the registry {address}: {why}");
        match status {
            Ok(s) if s.is_success() || s == StatusCode::NOT_FOUND => Ok(()),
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
        let made = assets::artifact(assets::pack(dir)?);
        let digest = made.digest.clone();
        let (layer_digest, config_digest) = (&made.layer_digest, &made.config_digest);
        record(&[layer_digest.clone(), config_digest.clone()], &digest)?;
        let pushed = async {
            let reference = self.at(inc, tag, false).await?;
            let client = &self.client;
            client
                .push_blob(&reference, made.layer, layer_digest)
                .await?;
            client
                .push_blob(&reference, assets::EMPTY.to_vec(), config_digest)
                .await?;
            let kind = OCI_IMAGE_MEDIA_TYPE.parse().expect("a header value");
            client
                .push_manifest_raw(&reference, made.manifest, kind)
                .await?;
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
        let found = async {
            let what = format!("manifests/{tag}");
            let answer = self.read(Method::GET, inc, &what).await?;
            if answer.status == StatusCode::NOT_FOUND {
                return Ok(None);
            }
            anyhow::ensure!(answer.status.is_success(), "answered {}", answer.status);
            let digest = answer.headers.get("docker-content-digest");
            let digest = digest.and_then(|d| d.to_str().ok());
            Ok(Some(
                digest
                    .context("no Docker-Content-Digest in its answer")?
                    .to_owned(),
            ))
        };
        found.await.with_context(|| {
            format!(
                "finding the tag {tag} in {} of the registry {}",
                self.repository(inc),
                self.address.as_deref().unwrap_or("(none)")
            )
        })
    }

    async fn pull(&self, inc: &str, digest: &str) -> anyhow::Result<Vec<u8>> {
        self.download(inc, digest).await.with_context(|| {
            format!(
                "pulling {} from the registry {}",
                self.reference(inc, digest),
                self.address.as_deref().unwrap_or("(none)")
            )
        })
    }

    async fn delete(&self, inc: &str, digest: &str) -> anyhow::Result<()> {
        let shown = self.reference(inc, digest);
        self.delete_at(inc, &format!("manifests/{digest}"), shown)
            .await
    }

    /// `registry:3` deletes a tag's whole directory, its current and index
    /// links, by name.
    async fn delete_tag(&self, inc: &str, tag: &str) -> anyhow::Result<()> {
        let shown = self.destination(inc, tag);
        self.delete_at(inc, &format!("manifests/{tag}"), shown)
            .await
    }

    async fn delete_blob(&self, inc: &str, digest: &str) -> anyhow::Result<()> {
        let shown = self.reference(inc, digest);
        self.delete_at(inc, &format!("blobs/{digest}"), shown).await
    }

    /// One `HEAD` of the manifest. oci-client's own call follows it with a
    /// `GET`, also after a refusal or a fault, so it is not used here.
    async fn contains(&self, inc: &str, digest: &str) -> anyhow::Result<bool> {
        let address = self.address()?;
        let asked = async {
            let what = format!("manifests/{digest}");
            let answer = self.read(Method::HEAD, inc, &what).await?;
            let status = answer.status;
            if status == StatusCode::NOT_FOUND {
                return Ok(false);
            }
            anyhow::ensure!(status.is_success(), "answered {status}");
            let held = answer.headers.get("docker-content-digest");
            anyhow::ensure!(
                held.is_some_and(|d| d == digest),
                "answered {status} with the digest {held:?}"
            );
            Ok(true)
        };
        asked.await.with_context(|| {
            format!(
                "checking {} in the registry {address}",
                self.reference(inc, digest)
            )
        })
    }

    fn reference(&self, inc: &str, digest: &str) -> String {
        let address = self.address.as_deref().unwrap_or("(no registry)");
        format!("{address}/{}@{digest}", self.repository(inc))
    }

    fn destination(&self, inc: &str, tag: &str) -> String {
        let address = self.address.as_deref().unwrap_or("(no registry)");
        format!("{address}/{}:{tag}", self.repository(inc))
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
            if status.is_some_and(|s| s.is_success() || s == StatusCode::UNAUTHORIZED) {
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
