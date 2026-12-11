//! The fetcher of clients' metadata documents (PRD §11.2) over HTTP.

use anyhow::{Context, bail};
use async_trait::async_trait;
use reqwest::{StatusCode, redirect::Policy};
use sandcastle_core::providers::{DOCUMENT_LIMIT, Documents};

pub struct HttpDocuments {
    // Follows no redirect: a document is the answer at its own URL.
    client: reqwest::Client,
}

impl Default for HttpDocuments {
    fn default() -> Self {
        let client = reqwest::Client::builder()
            .redirect(Policy::none())
            .build()
            .expect("an HTTP client");
        Self { client }
    }
}

#[async_trait]
impl Documents for HttpDocuments {
    async fn fetch(&self, url: &str) -> anyhow::Result<Vec<u8>> {
        let mut response = self
            .client
            .get(url)
            .header("accept", "application/json")
            .header("user-agent", "sandcastle")
            .send()
            .await
            .with_context(|| format!("GET {url}"))?;
        if response.status() != StatusCode::OK {
            bail!("GET {url}: {}", response.status());
        }
        let too_large = || format!("GET {url}: the body is larger than {DOCUMENT_LIMIT} bytes");
        if response
            .content_length()
            .is_some_and(|n| n > DOCUMENT_LIMIT as u64)
        {
            bail!(too_large());
        }
        // Read chunk by chunk, so that a body past the limit is dropped there.
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .with_context(|| format!("GET {url}: reading the body"))?
        {
            if body.len() + chunk.len() > DOCUMENT_LIMIT {
                bail!(too_large());
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }
}
