//! The `gcp` adapter's shared states (PRD §12 `read_state`): the `gcs`
//! backend's states `cloud.gcp.read_state` lists, each
//! `gs://<bucket>/<prefix>`, the object `<prefix>/default.tfstate`.
//!
//! `bootstrap/gcp` grants `serve` and the deployer read on exactly those
//! objects. A source is judged by the settings alone for its alias (a path
//! in the stagings' state bucket) and its overlap (a bucket runs write: the
//! Store's, the build sources'), and by an object `GET` of its metadata for
//! its existence. A read of the instance's identity ([`GcsStates::check`])
//! first asks Google, with `buckets.testIamPermissions`, for its own write
//! permissions on the bucket and refuses on any, or on no answer;
//! `sandcastle import` reads with its operator's credentials, unchecked.

use std::{sync::Arc, time::Duration};

use anyhow::{Context, bail};
use async_trait::async_trait;
use reqwest::{Method, StatusCode};
use sandcastle_core::{
    clock::Clock,
    providers::{Result, SharedStates},
};
use serde::Deserialize;
use url::form_urlencoded::byte_serialize;

use crate::credentials::Credentials;

/// The permissions a read asks for on a listed bucket: holding any is
/// holding a write there.
pub const WRITES: [&str; 6] = [
    "storage.objects.create",
    "storage.objects.delete",
    "storage.objects.update",
    "storage.buckets.update",
    "storage.buckets.delete",
    "storage.buckets.setIamPolicy",
];

/// How long a read waits on the injected clock for Google's answer to its
/// `buckets.testIamPermissions`: past it, no answer.
pub const PERMISSIONS_DEADLINE: Duration = Duration::from_secs(30);

/// The object of a `gcs` backend's state under `prefix`.
pub const STATE_OBJECT: &str = "default.tfstate";

pub struct GcsStates {
    /// Cloud Storage's JSON API ([`crate::Endpoints::storage`]).
    pub base: String,
    /// `cloud.gcp.read_state`.
    pub listed: Vec<String>,
    /// The stagings' state bucket: a source in it aliases their state.
    pub state_bucket: String,
    /// The buckets runs write (the Store's, the build sources').
    pub written: Vec<String>,
    pub credentials: Arc<Credentials>,
    /// Whether a read first asks for this identity's write permissions on
    /// the bucket (the instance's runs; not `sandcastle import`).
    pub check: bool,
    /// The clock [`PERMISSIONS_DEADLINE`] is read on.
    pub clock: Arc<dyn Clock>,
}

/// A `TestIamPermissionsResponse`: the permissions the caller holds of
/// those asked (absent: none).
#[derive(Deserialize)]
struct Tested {
    #[serde(default)]
    permissions: Vec<String>,
}

/// The bucket and the state object of `source`.
fn parts(source: &str) -> Option<(&str, String)> {
    let (bucket, prefix) = source.strip_prefix("gs://")?.split_once('/')?;
    Some((bucket, format!("{prefix}/{STATE_OBJECT}")))
}

fn escaped(text: &str) -> String {
    byte_serialize(text.as_bytes()).collect()
}

impl GcsStates {
    /// A `GET` of `url` with this process's token: the status and body.
    async fn get(&self, url: &str) -> Result<(StatusCode, Vec<u8>)> {
        let token = self.credentials.token().await?;
        let request = reqwest::Client::new().request(Method::GET, url);
        let answer = request.bearer_auth(token).send().await?;
        let status = answer.status();
        Ok((status, answer.bytes().await?.to_vec()))
    }

    /// The object's URL of `source`, refused when it is not listed or its
    /// bucket aliases or overlaps what runs write.
    fn judged(&self, source: &str) -> std::result::Result<(String, String), String> {
        if !self.listed.iter().any(|l| l == source) {
            return Err(format!(
                "{source} is not listed in the instance settings' cloud.gcp.read_state"
            ));
        }
        let Some((bucket, object)) = parts(source) else {
            return Err(format!("{source} is not gs://<bucket>/<prefix>"));
        };
        if bucket == self.state_bucket {
            return Err(format!(
                "{source} aliases into the stagings' own state: gs://{bucket} is their state bucket"
            ));
        }
        if self.written.iter().any(|w| w == bucket) {
            return Err(format!(
                "{source} overlaps what a run could write: gs://{bucket} is a bucket the instance writes"
            ));
        }
        let base = self.base.trim_end_matches('/');
        Ok((
            bucket.into(),
            format!("{base}/storage/v1/b/{bucket}/o/{}", escaped(&object)),
        ))
    }

    /// Refuses when this identity holds a write permission on `bucket`, or
    /// Google gives no answer.
    async fn no_writes(&self, bucket: &str) -> Result<()> {
        let asked: Vec<_> = WRITES.iter().map(|p| format!("permissions={p}")).collect();
        let base = self.base.trim_end_matches('/');
        let url = format!(
            "{base}/storage/v1/b/{bucket}/iam/testPermissions?{}",
            asked.join("&")
        );
        let unanswered = || format!("no answer to this identity's permissions on gs://{bucket}");
        let (status, body) = tokio::select! {
            biased;
            answer = self.get(&url) => answer.with_context(unanswered)?,
            () = self.clock.sleep(PERMISSIONS_DEADLINE) => bail!(
                "{} within {}s",
                unanswered(),
                PERMISSIONS_DEADLINE.as_secs()
            ),
        };
        if !status.is_success() {
            bail!("{}: Cloud Storage answered {status}", unanswered());
        }
        let tested: Tested = serde_json::from_slice(&body).with_context(unanswered)?;
        if !tested.permissions.is_empty() {
            bail!(
                "this identity holds a write on gs://{bucket}: {}",
                tested.permissions.join(", ")
            );
        }
        Ok(())
    }
}

#[async_trait]
impl SharedStates for GcsStates {
    async fn reach(&self, source: &str) -> Vec<String> {
        let url = match self.judged(source) {
            Ok((_, url)) => url,
            Err(problem) => return vec![problem],
        };
        match self.get(&url).await {
            Ok((status, _)) if status.is_success() => Vec::new(),
            Ok((StatusCode::NOT_FOUND, _)) => vec![format!("{source} does not exist")],
            Ok((status, _)) => vec![format!(
                "{source} cannot be judged: Cloud Storage answered {status}"
            )],
            Err(e) => vec![format!("{source} cannot be judged: {e:#}")],
        }
    }

    async fn read(&self, source: &str) -> Result<Vec<u8>> {
        let (bucket, url) = self
            .judged(source)
            .map_err(|p| anyhow::anyhow!("refused: {p}"))?;
        if self.check {
            self.no_writes(&bucket).await?;
        }
        let (status, body) = self.get(&format!("{url}?alt=media")).await?;
        match status {
            s if s.is_success() => Ok(body),
            StatusCode::NOT_FOUND => bail!("it does not exist"),
            // an error's body holds nothing of the object
            s => bail!(
                "Cloud Storage answered {s}: {}",
                String::from_utf8_lossy(&body).trim()
            ),
        }
    }
}
