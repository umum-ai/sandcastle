//! The `Remnants` on Cloud Run.
//!
//! They are the services and the jobs labelled with a staging
//! (`sandcastle=<name>`) and the instance (`sandcastle-instance=<instance>`,
//! the module's `var.prefix`), which a stack may have left outside its
//! state: its services, and its migration jobs.
//!
//! Cloud Run's Admin API v2 lists a location's services and jobs in pages
//! (`GET /v2/{parent}/services`, `GET /v2/{parent}/jobs`,
//! `nextPageToken`) and filters on nothing, so every page is read and the
//! labels are matched here. One being deleted (`deleteTime` set) is no
//! remnant. Each is a `Labelled` of its full resource name and its `uid`,
//! by which the state holds it, its `createTime`, and whether its `creator`
//! is the instance's deployer.
//!
//! A remnant is removed only while it is the one found: a `GET` of it must
//! answer the `uid` found, and its `DELETE` carries the `etag` that `GET`
//! answered, which Cloud Run refuses (`409 ABORTED`) once it changed or
//! another took its name; the long-running `Operation` the delete answers
//! is read every [`POLL`] on the clock until it is done.

use std::{collections::BTreeMap, sync::Arc};

use anyhow::{Context, bail};
use async_trait::async_trait;
use reqwest::{Method, StatusCode};
use sandcastle_core::{
    clock::Clock,
    ops::POLL,
    providers::{Labelled, Remnants},
    staging::parse_rfc3339,
};
use serde::{Deserialize, de::DeserializeOwned};

use crate::credentials::Credentials;

pub struct CloudRunServices {
    http: reqwest::Client,
    base: String,
    parent: String,
    instance: String,
    deployer: String,
    credentials: Arc<Credentials>,
    clock: Arc<dyn Clock>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Listed {
    #[serde(default)]
    services: Vec<Service>,
    #[serde(default)]
    jobs: Vec<Service>,
    next_page_token: Option<String>,
}

/// The fields of a `Service` or a `Job` read here.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Service {
    name: String,
    uid: String,
    #[serde(default)]
    labels: BTreeMap<String, String>,
    delete_time: Option<String>,
    create_time: Option<String>,
    #[serde(default)]
    creator: String,
    #[serde(default)]
    etag: String,
}

/// A long-running `Operation`, the fields read here.
#[derive(Deserialize)]
struct Operation {
    name: String,
    #[serde(default)]
    done: bool,
    error: Option<serde_json::Value>,
}

impl CloudRunServices {
    /// The services of `project` in `region` on the Admin API at `base`
    /// (`Endpoints::run`), of the instance `instance`, whose deployer is the
    /// service account `deployer`.
    #[must_use]
    pub fn new(
        base: &str,
        (project, region): (&str, &str),
        (instance, deployer): (&str, &str),
        credentials: Arc<Credentials>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            http: reqwest::Client::new(),
            base: base.trim_end_matches('/').into(),
            parent: format!("projects/{project}/locations/{region}"),
            instance: instance.into(),
            deployer: deployer.into(),
            credentials,
            clock,
        }
    }

    /// A call on `path` (under `/v2/`) with `query`: its status and body.
    async fn send(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
    ) -> anyhow::Result<(StatusCode, Vec<u8>)> {
        let url = format!("{}/v2/{path}", self.base);
        let answer = (self.http.request(method.clone(), &url))
            .query(query)
            .bearer_auth(self.credentials.token().await?)
            .send()
            .await
            .with_context(|| format!("{method} {url}"))?;
        let status = answer.status();
        Ok((status, answer.bytes().await?.to_vec()))
    }

    /// The JSON of a successful answer, else an error naming the call.
    fn parse<T: DeserializeOwned>(
        path: &str,
        status: StatusCode,
        body: &[u8],
    ) -> anyhow::Result<T> {
        if !status.is_success() {
            bail!("{path}: {status}: {}", String::from_utf8_lossy(body).trim());
        }
        serde_json::from_slice(body).with_context(|| format!("{path}: the answer"))
    }

    /// One page of the list of `kind` (`services`, `jobs`).
    async fn page(&self, kind: &str, token: Option<&str>) -> anyhow::Result<Listed> {
        let url = format!("{}/v2/{}/{kind}", self.base, self.parent);
        let mut request = self.http.get(&url);
        if let Some(token) = token {
            request = request.query(&[("pageToken", token)]);
        }
        let answer = request
            .bearer_auth(self.credentials.token().await?)
            .send()
            .await
            .with_context(|| format!("GET {url}"))?;
        let status = answer.status();
        let body = answer.bytes().await?;
        anyhow::ensure!(
            status.is_success(),
            "GET {url}: {status}: {}",
            String::from_utf8_lossy(&body).trim()
        );
        serde_json::from_slice(&body).with_context(|| format!("GET {url}: the answer"))
    }
}

#[async_trait]
impl Remnants for CloudRunServices {
    async fn containers(&self, name: &str) -> anyhow::Result<Vec<Labelled>> {
        let mut found = Vec::new();
        for kind in ["services", "jobs"] {
            let mut token: Option<String> = None;
            loop {
                let page = self.page(kind, token.as_deref()).await?;
                let all = page.services.into_iter().chain(page.jobs);
                found.extend(
                    all.filter(|s| {
                        s.labels.get("sandcastle").map(String::as_str) == Some(name)
                            && s.labels.get("sandcastle-instance") == Some(&self.instance)
                            && s.delete_time.is_none()
                    })
                    .map(|s| Labelled {
                        // `creator`: the email of the identity that created it
                        by_instance: s.creator == self.deployer,
                        created: s.create_time.as_deref().and_then(parse_rfc3339),
                        name: s.name,
                        id: s.uid,
                    }),
                );
                // an empty token is the last page too, as proto3 JSON may give it
                match page.next_page_token.filter(|t| !t.is_empty()) {
                    Some(next) => token = Some(next),
                    None => break,
                }
            }
        }
        Ok(found)
    }
    async fn remove(&self, found: &Labelled) -> anyhow::Result<bool> {
        let (status, body) = self.send(Method::GET, &found.name, &[]).await?;
        if status == StatusCode::NOT_FOUND {
            return Ok(false);
        }
        let service: Service = Self::parse(&found.name, status, &body)?;
        if service.uid != found.id || service.delete_time.is_some() {
            return Ok(false);
        }
        let path = &found.name;
        let etag = [("etag", service.etag.as_str())];
        let (status, body) = self.send(Method::DELETE, path, &etag).await?;
        if matches!(
            status,
            StatusCode::NOT_FOUND | StatusCode::CONFLICT | StatusCode::PRECONDITION_FAILED
        ) {
            return Ok(false);
        }
        let mut operation: Operation = Self::parse(path, status, &body)?;
        while !operation.done {
            self.clock.sleep(POLL).await;
            let (status, body) = self.send(Method::GET, &operation.name, &[]).await?;
            operation = Self::parse(&operation.name, status, &body)?;
        }
        if let Some(error) = operation.error {
            bail!("DELETE {}: the operation failed: {error}", found.name);
        }
        Ok(true)
    }
}
