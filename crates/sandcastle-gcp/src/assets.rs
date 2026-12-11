//! The `Registry` of asset bundles on Artifact Registry, read-only for
//! converge: a Cloud Build build publishes each one (`build.rs`), so nothing
//! here pushes.
//!
//! An incarnation's asset bundles are the versions of its own package of the
//! images repository, `<images_repository>/assets-<inc>`, each tagged with the
//! attempt that built it. They are found, checked and pulled through the
//! OCI distribution API (`/v2/`) of the repository's host with a registry
//! token that the host's token service gives for the process's Google token
//! (Docker's token authentication: the realm of the `/v2/` challenge, with
//! the user `oauth2accesstoken`), and deleted with their tags through the
//! REST API (`versions.delete` with `force`: the package is the
//! incarnation's alone). Deleting a version frees its bytes, so nothing is
//! ever eligible for a reclamation here.

use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, bail};
use async_trait::async_trait;
use reqwest::{Method, StatusCode, header};
use sandcastle_core::{
    again::{heard, in_run, repeated},
    answer::{Answer, whole},
    assets::{self, MANIFEST},
    clock::Clock,
    ops::POLL,
    providers::{Collected, Recorder, Registry, Result, Scan},
};
use serde::Deserialize;

use crate::credentials::Credentials;

pub struct ArtifactAssets {
    /// Artifact Registry's REST API ([`crate::Endpoints::artifacts`]).
    pub base: String,
    /// The URL of the repository's host for the OCI API, `<host>` standing
    /// for that host ([`crate::Endpoints::docker`]).
    pub docker: String,
    /// `images_repository`: `<region>-docker.pkg.dev/<project>/<repo>`.
    pub images: String,
    pub credentials: Arc<Credentials>,
    pub clock: Arc<dyn Clock>,
    pub tokens: Tokens,
}

/// The registry tokens a staging's run minted, by package, each with its
/// end: a read asked again sends the one it has, its mint never repeated.
#[derive(Default)]
pub struct Tokens(Mutex<HashMap<String, (String, Duration)>>);

/// A read begins with no token that has less left, and mints one.
const MARGIN: Duration = Duration::from_secs(10);

/// A long-running `Operation`, the fields read here.
#[derive(Deserialize)]
struct Operation {
    name: String,
    #[serde(default)]
    done: bool,
    error: Option<serde_json::Value>,
}

/// The answer of a token service.
#[derive(Deserialize)]
struct Token {
    token: String,
    /// A minute where the service does not say, as its specification has it.
    #[serde(default = "minute")]
    expires_in: u64,
}

const fn minute() -> u64 {
    60
}

impl ArtifactAssets {
    /// The package of `inc`.
    fn package(inc: &str) -> String {
        format!("assets-{inc}")
    }

    /// The image of `inc`'s package, as Docker names it.
    fn image(&self, inc: &str) -> String {
        format!("{}/{}", self.images, Self::package(inc))
    }

    /// The repository's host, and its path there (`<project>/<repo>`).
    fn host(&self) -> (&str, &str) {
        self.images.split_once('/').unwrap_or((&self.images, ""))
    }

    /// The URL of `what` (`manifests/<ref>`, `blobs/<digest>`) of `inc`'s
    /// package on the OCI API.
    fn url(&self, inc: &str, what: &str) -> String {
        let (host, path) = self.host();
        let base = self.docker.replace("<host>", host);
        format!("{base}/v2/{path}/{}/{what}", Self::package(inc))
    }

    /// A registry token reading `inc`'s package, minted anew.
    async fn token(&self, inc: &str) -> Result<String> {
        Ok(Self::mint(self.exchange(inc).await?).await?.token)
    }

    /// The registry token of a read that a staging's run asks again: the one
    /// kept, else a new one, whose mint is sent once: any fault of it
    /// settles the read, while one on the way to it ([`Self::exchange`])
    /// may pass. A repeat goes with the token its read began with as long as
    /// that one is valid.
    async fn kept(&self, inc: &str) -> Result<String> {
        if !in_run() {
            return self.token(inc).await;
        }
        let now = self.clock.now();
        let left = if repeated() { Duration::ZERO } else { MARGIN };
        if let Some((token, end)) = self.tokens.0.lock().unwrap().get(inc)
            && now + left < *end
        {
            return Ok(token.clone());
        }
        let exchange = self.exchange(inc).await?;
        // no `Passing` in its chain any more
        let minted = Self::mint(exchange).await;
        let minted = minted.map_err(|e| anyhow::anyhow!("{e:#}"))?;
        let end = now + Duration::from_secs(minted.expires_in);
        let kept = (minted.token.clone(), end);
        self.tokens.0.lock().unwrap().insert(inc.into(), kept);
        Ok(minted.token)
    }

    /// What asks for a registry token reading `inc`'s package, and its
    /// realm: that of the `/v2/` challenge, asked with the Google token.
    async fn exchange(&self, inc: &str) -> Result<(reqwest::RequestBuilder, String)> {
        let http = reqwest::Client::new();
        let (host, path) = self.host();
        let base = self.docker.replace("<host>", host);
        let answer = whole(http.get(format!("{base}/v2/"))).await;
        let answer = answer.with_context(|| format!("{base}/v2/"))?;
        let status = answer.status;
        if status != StatusCode::UNAUTHORIZED {
            bail!("{base}/v2/ answered {status}: {}", answer.text());
        }
        let challenge = answer
            .headers
            .get(header::WWW_AUTHENTICATE)
            .and_then(|h| h.to_str().ok())
            .unwrap_or_default();
        let realm = param(challenge, "realm")
            .with_context(|| format!("{base}/v2/ answered {status} with no Bearer realm"))?;
        let service = param(challenge, "service").unwrap_or_else(|| host.into());
        let scope = format!("repository:{path}/{}:pull", Self::package(inc));
        let google = heard(self.credentials.token()).await??;
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("service", &service)
            .append_pair("scope", &scope)
            .finish();
        let request = http.get(format!("{realm}?{query}"));
        Ok((request.basic_auth("oauth2accesstoken", Some(google)), realm))
    }

    /// The token `request` mints at the token service `realm`.
    async fn mint((request, realm): (reqwest::RequestBuilder, String)) -> Result<Token> {
        let answer = whole(request).await;
        let answer = answer.with_context(|| format!("the token service {realm}"))?;
        let status = answer.status;
        if !status.is_success() {
            bail!(
                "the token service {realm} answered {status}: {}",
                answer.text()
            );
        }
        // No cause: the parser's error may quote the answer, a credential.
        let token = serde_json::from_slice::<Token>(&answer.body).ok();
        token.with_context(|| {
            format!("the token service {realm} answered {status} with no token that can be read")
        })
    }

    /// `method` on `what` of `inc`'s package with the registry token `token`:
    /// the answer, its status and headers kept.
    async fn get(&self, method: Method, inc: &str, what: &str, token: &str) -> Result<Answer> {
        // A client per call: a pool would hold connections of another runtime.
        let request = reqwest::Client::new().request(method, self.url(inc, what));
        let request = request.header(header::ACCEPT, MANIFEST).bearer_auth(token);
        whole(request).await
    }

    /// The bytes of a successful answer, else an error with its status.
    fn bytes(answer: Answer) -> Result<Vec<u8>> {
        let status = answer.status;
        anyhow::ensure!(status.is_success(), "{status}: {}", answer.text());
        Ok(answer.body)
    }

    async fn layer(&self, inc: &str, digest: &str) -> Result<Vec<u8>> {
        let what = format!("manifests/{digest}");
        let token = self.kept(inc).await?;
        let manifest = Self::bytes(self.get(Method::GET, inc, &what, &token).await?)?;
        anyhow::ensure!(
            assets::sha256(&manifest) == digest,
            "its manifest's digest is not {digest}"
        );
        let layer = assets::layer_of(&manifest)?;
        let what = format!("blobs/{layer}");
        let token = self.kept(inc).await?;
        let bytes = Self::bytes(self.get(Method::GET, inc, &what, &token).await?)?;
        anyhow::ensure!(
            assets::sha256(&bytes) == layer,
            "its layer's digest is not {layer}"
        );
        Ok(bytes)
    }

    /// Deletes the version `digest` of `inc`'s package with its tags.
    async fn delete_version(&self, inc: &str, digest: &str) -> Result<()> {
        let (host, path) = self.host();
        let location = host.trim_end_matches("-docker.pkg.dev");
        let (project, repository) = path.split_once('/').unwrap_or((path, ""));
        let url = format!(
            "{}/v1/projects/{project}/locations/{location}/repositories/{repository}/packages/{}/versions/{digest}?force=true",
            self.base.trim_end_matches('/'),
            Self::package(inc)
        );
        let Some(mut operation) = self.rest(Method::DELETE, &url).await? else {
            return Ok(());
        };
        // read every POLL on the clock until done
        while !operation.done {
            let url = format!("{}/v1/{}", self.base.trim_end_matches('/'), operation.name);
            operation = self
                .rest(Method::GET, &url)
                .await?
                .context("its operation is gone")?;
            if !operation.done {
                self.clock.sleep(POLL).await;
            }
        }
        match operation.error {
            // NOT_FOUND: already gone
            Some(e) if e["code"] != 5 => bail!("the operation failed: {e}"),
            _ => Ok(()),
        }
    }

    /// A REST call's operation; `None` when Artifact Registry answers 404.
    async fn rest(&self, method: Method, url: &str) -> Result<Option<Operation>> {
        let token = self.credentials.token().await?;
        let answer = reqwest::Client::new()
            .request(method, url)
            .bearer_auth(token)
            .send()
            .await?;
        let status = answer.status();
        let text = answer.text().await?;
        match status {
            StatusCode::NOT_FOUND => Ok(None),
            s if s.is_success() => Ok(Some(serde_json::from_str(&text)?)),
            s => bail!("{s}: {}", text.trim()),
        }
    }
}

/// The value of `name` in a `WWW-Authenticate: Bearer` challenge.
fn param(challenge: &str, name: &str) -> Option<String> {
    let rest = challenge.strip_prefix("Bearer ")?;
    rest.split(',').find_map(|p| {
        let (key, value) = p.trim().split_once('=')?;
        (key == name).then(|| value.trim_matches('"').to_owned())
    })
}

#[async_trait]
impl Registry for ArtifactAssets {
    /// Unreachable: on `gcp` the build publishes its asset bundle.
    async fn push(&self, inc: &str, _: &Path, tag: &str, _: &Recorder<'_>) -> Result<String> {
        bail!(
            "pushing {}:{tag}: on the gcp adapter the Cloud Build build publishes an asset bundle; converge never pushes one",
            self.image(inc)
        )
    }

    async fn find(&self, inc: &str, tag: &str) -> Result<Option<String>> {
        let found = async {
            let token = self.kept(inc).await?;
            let what = format!("manifests/{tag}");
            let answer = self.get(Method::HEAD, inc, &what, &token).await?;
            match answer.status {
                StatusCode::NOT_FOUND => Ok(None),
                s if s.is_success() => answer
                    .headers
                    .get("docker-content-digest")
                    .and_then(|d| d.to_str().ok())
                    .map(|d| Some(d.to_owned()))
                    .context("no Docker-Content-Digest in its answer"),
                s => bail!("{s}"),
            }
        };
        found.await.with_context(|| {
            format!(
                "finding the tag {tag} of {} in Artifact Registry",
                self.image(inc)
            )
        })
    }

    async fn pull(&self, inc: &str, digest: &str) -> Result<Vec<u8>> {
        self.layer(inc, digest).await.with_context(|| {
            format!(
                "pulling {} from Artifact Registry",
                self.reference(inc, digest)
            )
        })
    }

    async fn delete(&self, inc: &str, digest: &str) -> Result<()> {
        self.delete_version(inc, digest).await.with_context(|| {
            format!(
                "deleting {} from Artifact Registry",
                self.reference(inc, digest)
            )
        })
    }

    /// Unreachable: only a tag the core pushed is deleted by name.
    async fn delete_tag(&self, inc: &str, tag: &str) -> Result<()> {
        bail!(
            "deleting {}:{tag}: on the gcp adapter the core pushes no asset bundle, so deletes no tag by name",
            self.image(inc)
        )
    }

    /// Done: Artifact Registry has no blob of its own to delete; a version
    /// deleted frees its blobs.
    async fn delete_blob(&self, _: &str, _: &str) -> Result<()> {
        Ok(())
    }

    async fn contains(&self, inc: &str, digest: &str) -> Result<bool> {
        let checked = async {
            let token = self.token(inc).await?;
            let what = format!("manifests/{digest}");
            let answer = self.get(Method::HEAD, inc, &what, &token).await?;
            match answer.status {
                StatusCode::NOT_FOUND => Ok(false),
                s if s.is_success() => Ok(true),
                s => bail!("answered {s}"),
            }
        };
        checked.await.with_context(|| {
            format!(
                "checking {} in Artifact Registry",
                self.reference(inc, digest)
            )
        })
    }

    fn reference(&self, inc: &str, digest: &str) -> String {
        format!("{}@{digest}", self.image(inc))
    }

    fn destination(&self, inc: &str, tag: &str) -> String {
        format!("{}:{tag}", self.image(inc))
    }

    /// Nothing: deleting a version freed its bytes.
    async fn eligible(&self, _: &[String]) -> Result<Scan> {
        Ok(Scan::default())
    }

    /// Nothing to free: deleting a version freed its bytes.
    async fn free(&self, _: &[String], _: &Collected<'_>) -> Result<Scan> {
        Ok(Scan::default())
    }
}
