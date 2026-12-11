//! The GitHub App's webhook delivery log, read and redelivered as the App
//! (its JWT): `GET /app/hook/deliveries` by its `Link` pages, and `POST
//! /app/hook/deliveries/{id}/attempts`.

use std::time::Duration;

use anyhow::{Context, bail};
use async_trait::async_trait;
use sandcastle_core::{
    providers::{HookDeliveries, HookDelivery, HookPage},
    watermark::second,
};
use serde_json::Value;

use crate::HttpGitHub;

/// The most entries GitHub gives a page.
const PER_PAGE: u32 = 100;

impl HttpGitHub {
    /// Sends `request` as the App: its answer when 2xx, else an error naming
    /// `what` and the status, never the JWT.
    async fn as_app(
        &self,
        request: reqwest::RequestBuilder,
        what: &str,
    ) -> anyhow::Result<reqwest::Response> {
        let installations = self.installations.as_ref();
        let installations = installations.context("no GitHub App key (github-app-key)")?;
        let response = installations.as_app(request)?.send().await;
        let response = response.with_context(|| what.to_owned())?;
        if !response.status().is_success() {
            bail!("{what}: {}", response.status());
        }
        Ok(response)
    }
}

/// The URL of the `Link` header's `rel="next"`, if any.
fn next_link(response: &reqwest::Response) -> Option<String> {
    let link = response.headers().get("link")?.to_str().ok()?;
    link.split(',').find_map(|part| {
        let (url, rel) = part.trim().split_once(';')?;
        let next = rel.split(';').any(|p| p.trim() == "rel=\"next\"");
        let url = url.trim().strip_prefix('<')?.strip_suffix('>')?;
        next.then(|| url.to_owned())
    })
}

fn entry(value: &Value) -> anyhow::Result<HookDelivery> {
    let id = value["id"].as_u64().context("an entry without id")?;
    let guid = value["guid"].as_str().context("an entry without guid")?;
    let at = value["delivered_at"].as_str().and_then(second);
    let at = at.context("an entry without delivered_at")?;
    let code = value["status_code"].as_u64().unwrap_or_default();
    Ok(HookDelivery {
        id,
        guid: guid.into(),
        delivered_at: Duration::from_secs(at),
        delivered: (200..300).contains(&code),
    })
}

#[async_trait]
impl HookDeliveries for HttpGitHub {
    async fn page(&self, next: Option<&str>) -> anyhow::Result<HookPage> {
        let first = format!("{}/app/hook/deliveries?per_page={PER_PAGE}", self.base);
        let url = next.unwrap_or(&first);
        // the JWT goes to GitHub only, never to a Link elsewhere
        if !url.starts_with(&format!("{}/", self.base)) {
            bail!("the delivery log's next page {url} is not on {}", self.base);
        }
        let what = format!("GET {url}");
        let response = self.as_app(self.client.get(url), &what).await?;
        let next = next_link(&response);
        let page: Vec<Value> = response.json().await.with_context(|| what.clone())?;
        let deliveries = page.iter().map(entry).collect::<anyhow::Result<_>>();
        Ok(HookPage {
            deliveries: deliveries.with_context(|| what.clone())?,
            next,
        })
    }

    async fn redeliver(&self, id: u64) -> anyhow::Result<()> {
        let url = format!("{}/app/hook/deliveries/{id}/attempts", self.base);
        let what = format!("POST {url}");
        // no body, said: Cloud Run's front end answers 411 to a POST without its length
        let request = self
            .client
            .post(&url)
            .header(reqwest::header::CONTENT_LENGTH, 0);
        self.as_app(request, &what).await?;
        Ok(())
    }
}
