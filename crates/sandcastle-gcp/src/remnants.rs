//! The `Remnants` on Cloud Run.
//!
//! They are the services labelled with a staging (`sandcastle=<name>`) and
//! the instance (`sandcastle-instance=<instance>`, the module's
//! `var.prefix`), which a stack may have left outside its state.
//!
//! Cloud Run's Admin API v2 lists a location's services in pages
//! (`GET /v2/{parent}/services`, `nextPageToken`) and filters on nothing,
//! so every page is read and the labels are matched here. A service being
//! deleted (`deleteTime` set) is no remnant. Each is a `Labelled` of its
//! full resource name and its `uid`, by which the state holds it.

use std::{collections::BTreeMap, sync::Arc};

use anyhow::Context;
use async_trait::async_trait;
use sandcastle_core::providers::{Labelled, Remnants};
use serde::Deserialize;

use crate::credentials::Credentials;

pub struct CloudRunServices {
    http: reqwest::Client,
    base: String,
    parent: String,
    instance: String,
    credentials: Arc<Credentials>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Listed {
    #[serde(default)]
    services: Vec<Service>,
    next_page_token: Option<String>,
}

/// The fields of a `Service` read here.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Service {
    name: String,
    uid: String,
    #[serde(default)]
    labels: BTreeMap<String, String>,
    delete_time: Option<String>,
}

impl CloudRunServices {
    /// The services of `project` in `region` on the Admin API at `base`
    /// (`Endpoints::run`), of the instance `instance`.
    #[must_use]
    pub fn new(
        base: &str,
        project: &str,
        region: &str,
        instance: &str,
        credentials: Arc<Credentials>,
    ) -> Self {
        Self {
            http: reqwest::Client::new(),
            base: base.trim_end_matches('/').into(),
            parent: format!("projects/{project}/locations/{region}"),
            instance: instance.into(),
            credentials,
        }
    }

    /// One page of the list.
    async fn page(&self, token: Option<&str>) -> anyhow::Result<Listed> {
        let url = format!("{}/v2/{}/services", self.base, self.parent);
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
        let mut token: Option<String> = None;
        loop {
            let page = self.page(token.as_deref()).await?;
            found.extend(
                page.services
                    .into_iter()
                    .filter(|s| {
                        s.labels.get("sandcastle").map(String::as_str) == Some(name)
                            && s.labels.get("sandcastle-instance") == Some(&self.instance)
                            && s.delete_time.is_none()
                    })
                    .map(|s| Labelled {
                        name: s.name,
                        id: s.uid,
                    }),
            );
            // an empty token is the last page too, as proto3 JSON may give it
            match page.next_page_token.filter(|t| !t.is_empty()) {
                Some(next) => token = Some(next),
                None => return Ok(found),
            }
        }
    }
}
