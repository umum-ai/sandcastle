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
//!
//! In a staging's run each of these reads, a list's every page, is asked
//! again after a fault that may pass ([`sandcastle_core::again`]); the
//! `DELETE` is sent once, whatever becomes of its answer.

use std::{collections::BTreeMap, sync::Arc};

use anyhow::{Context, bail};
use async_trait::async_trait;
use reqwest::StatusCode;
use sandcastle_core::{
    again::{heard, read},
    answer::{Answer, whole},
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

    /// The answer of a `GET` of `path` (under `/v2/`), the read `what`,
    /// asked again after a fault that may pass.
    async fn get(&self, what: &str, path: &str, page: Option<&str>) -> anyhow::Result<Answer> {
        let url = format!("{}/v2/{path}", self.base);
        let asked = || async {
            let token = heard(self.credentials.token()).await??;
            let mut request = self.http.get(&url).bearer_auth(token);
            if let Some(page) = page {
                request = request.query(&[("pageToken", page)]);
            }
            whole(request).await.with_context(|| format!("GET {url}"))
        };
        read(what, asked).await
    }

    /// The answer of the one `DELETE` of `path` while its `etag` is still
    /// this one, never sent again: its status and body.
    async fn delete(&self, path: &str, etag: &str) -> anyhow::Result<(StatusCode, Vec<u8>)> {
        let url = format!("{}/v2/{path}", self.base);
        let answer = (self.http.delete(&url))
            .query(&[("etag", etag)])
            .bearer_auth(self.credentials.token().await?)
            .send()
            .await
            .with_context(|| format!("DELETE {url}"))?;
        let status = answer.status();
        Ok((status, answer.bytes().await?.to_vec()))
    }

    /// The JSON of a successful answer, else an error naming `path` and
    /// showing `text`.
    fn parse<T: DeserializeOwned>(
        path: &str,
        (status, body): (StatusCode, &[u8]),
        text: &str,
    ) -> anyhow::Result<T> {
        if !status.is_success() {
            bail!("{path}: {status}: {}", text.trim());
        }
        serde_json::from_slice(body).with_context(|| format!("{path}: the answer"))
    }
}

#[async_trait]
impl Remnants for CloudRunServices {
    async fn containers(&self, name: &str) -> anyhow::Result<Vec<Labelled>> {
        let mut found = Vec::new();
        for kind in ["services", "jobs"] {
            let mut token: Option<String> = None;
            loop {
                let path = format!("{}/{kind}", self.parent);
                let what = format!("listing the Cloud Run {kind} of {}", self.parent);
                let answer = self.get(&what, &path, token.as_deref()).await?;
                let page: Listed =
                    Self::parse(&path, (answer.status, &answer.body), &answer.text())?;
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
        let path = &found.name;
        let what = format!("reading {path} before its removal");
        let answer = self.get(&what, path, None).await?;
        if answer.status == StatusCode::NOT_FOUND {
            return Ok(false);
        }
        let service: Service = Self::parse(path, (answer.status, &answer.body), &answer.text())?;
        if service.uid != found.id || service.delete_time.is_some() {
            return Ok(false);
        }
        let (status, body) = self.delete(path, &service.etag).await?;
        if matches!(
            status,
            StatusCode::NOT_FOUND | StatusCode::CONFLICT | StatusCode::PRECONDITION_FAILED
        ) {
            return Ok(false);
        }
        let text = String::from_utf8_lossy(&body);
        let mut operation: Operation = Self::parse(path, (status, &body), &text)?;
        let what = format!("reading the operation of the removal of {path}");
        while !operation.done {
            self.clock.sleep(POLL).await;
            let path = operation.name;
            let answer = self.get(&what, &path, None).await?;
            operation = Self::parse(&path, (answer.status, &answer.body), &answer.text())?;
        }
        if let Some(error) = operation.error {
            bail!("DELETE {}: the operation failed: {error}", found.name);
        }
        Ok(true)
    }
}
