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
//! In a staging's run that question, then the download, are asked again
//! after a fault that may pass ([`sandcastle_core::again`]).

use std::{sync::Arc, time::Duration};

use anyhow::bail;
use async_trait::async_trait;
use reqwest::StatusCode;
use sandcastle_core::{
    again::{self, heard},
    answer::{Answer, unanswered, whole},
    clock::Clock,
    providers::{Passing, Result, SharedStates, refused},
};
use serde::Deserialize;

use crate::{credentials::Credentials, storage::escaped};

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

/// How long one attempt of a read's `buckets.testIamPermissions` waits on
/// the injected clock for Google's whole answer.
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

/// One `GET` of `url` with the process's token.
pub(crate) async fn get(credentials: &Credentials, url: &str) -> Result<Answer> {
    let token = heard(credentials.token()).await??;
    whole(reqwest::Client::new().get(url).bearer_auth(token)).await
}

impl GcsStates {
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

    /// One attempt of the `buckets.testIamPermissions` at `url`, its silence
    /// left to [`PERMISSIONS_DEADLINE`].
    async fn tested(&self, url: &str) -> Result<Tested> {
        let token = self.credentials.token().await?;
        let answer = reqwest::Client::new().get(url).bearer_auth(token).send();
        let answer = answer.await.map_err(unanswered)?;
        let status = answer.status();
        let body = answer.bytes().await.map_err(unanswered)?;
        if !status.is_success() {
            let said = format!("Cloud Storage answered {status}");
            return Err(refused(status.as_u16(), said));
        }
        Ok(serde_json::from_slice(&body)?)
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
        let what = format!("no answer to this identity's permissions on gs://{bucket}");
        let tested = again::read(&what, || async {
            tokio::select! {
                biased;
                tested = self.tested(&url) => tested,
                () = self.clock.limit(PERMISSIONS_DEADLINE) => Err(Passing(format!(
                    "none within {}s",
                    PERMISSIONS_DEADLINE.as_secs()
                ))
                .into()),
            }
        })
        .await?;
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
        match get(&self.credentials, &url).await {
            Ok(answer) => match answer.status {
                s if s.is_success() => Vec::new(),
                StatusCode::NOT_FOUND => vec![format!("{source} does not exist")],
                s => vec![format!(
                    "{source} cannot be judged: Cloud Storage answered {s}"
                )],
            },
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
        let (what, url) = (format!("downloading {source}"), format!("{url}?alt=media"));
        let answer = again::download(&what, || get(&self.credentials, &url)).await?;
        match answer.status {
            s if s.is_success() => Ok(answer.body),
            StatusCode::NOT_FOUND => bail!("it does not exist"),
            // an error's body holds nothing of the object
            s => bail!("Cloud Storage answered {s}: {}", answer.text()),
        }
    }
}
