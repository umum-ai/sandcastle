//! The suite's calls of Google's REST APIs: JSON in and out, a token of the
//! `Credentials` on each, and the long-running operations waited for.

use std::{sync::Arc, time::Duration};

use anyhow::{Context, bail};
use reqwest::{Method, StatusCode};
use sandcastle_gcp::credentials::Credentials;
use serde_json::Value;

/// The base URLs of the APIs where the suite makes what it removes:
/// Google's, or one double's.
pub struct Bases {
    pub storage: String,
    pub run: String,
    pub artifacts: String,
    /// Resource Manager: the tag keys and values, and the project's policy.
    pub resources: String,
    /// IAM: the service accounts.
    pub iam: String,
}

pub struct Api {
    pub credentials: Arc<Credentials>,
}

/// A path segment or a query value, escaped (a space as `%20`, which both
/// take, never the form's `+`, a `+` in a path).
pub fn escape(text: &str) -> String {
    let form: String = url::form_urlencoded::byte_serialize(text.as_bytes()).collect();
    form.replace('+', "%20")
}

impl Api {
    /// Sends `body` (JSON) to `url`: the status and the answer's JSON (its
    /// text as a JSON string when it is none, `null` when empty). A 429 is
    /// asked again for two minutes: nothing was done, and the quota of a
    /// minute may be spent by others, as `gcloud`'s client is everybody's.
    pub async fn send(
        &self,
        method: Method,
        url: &str,
        body: Option<&Value>,
    ) -> anyhow::Result<(StatusCode, Value)> {
        let mut answer = self.once(method.clone(), url, body).await?;
        for _ in 0..12 {
            if answer.0 != StatusCode::TOO_MANY_REQUESTS {
                break;
            }
            tokio::time::sleep(Duration::from_secs(10)).await;
            answer = self.once(method.clone(), url, body).await?;
        }
        Ok(answer)
    }

    async fn once(
        &self,
        method: Method,
        url: &str,
        body: Option<&Value>,
    ) -> anyhow::Result<(StatusCode, Value)> {
        let token = self.credentials.token().await?;
        let mut request = reqwest::Client::new()
            .request(method.clone(), url)
            .bearer_auth(token);
        if let Some(body) = body {
            request = request
                .header("Content-Type", "application/json")
                .body(body.to_string());
        }
        let answer = (request.send().await).with_context(|| format!("{method} {url}"))?;
        let status = answer.status();
        let text = answer.text().await?;
        let json = match text.trim() {
            "" => Value::Null,
            t => serde_json::from_str(t).unwrap_or_else(|_| Value::String(t.into())),
        };
        Ok((status, json))
    }

    /// The answer of a success; else an error naming the request and the
    /// answer.
    pub async fn ok(
        &self,
        method: Method,
        url: &str,
        body: Option<&Value>,
    ) -> anyhow::Result<Value> {
        let (status, answer) = self.send(method.clone(), url, body).await?;
        if !status.is_success() {
            bail!("{method} {url}: {status}: {answer}");
        }
        Ok(answer)
    }

    /// Deletes `url`; an answer 404 is done too. The answer, `null` for a 404.
    pub async fn delete(&self, url: &str) -> anyhow::Result<Value> {
        let (status, answer) = self.send(Method::DELETE, url, None).await?;
        match status {
            StatusCode::NOT_FOUND => Ok(Value::Null),
            s if s.is_success() => Ok(answer),
            s => bail!("DELETE {url}: {s}: {answer}"),
        }
    }

    /// The long-running operation `operation` once done, read at
    /// `<base>/<version>/<name>` every two seconds, for ten minutes at most:
    /// an error when it ended in one.
    pub async fn done(
        &self,
        base: &str,
        version: &str,
        mut operation: Value,
    ) -> anyhow::Result<Value> {
        for _ in 0..300 {
            if operation["done"] == true {
                if !operation["error"].is_null() {
                    bail!(
                        "the operation {} failed: {}",
                        operation["name"],
                        operation["error"]
                    );
                }
                return Ok(operation);
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
            let name = operation["name"]
                .as_str()
                .context("an operation with no name")?;
            operation = self
                .ok(Method::GET, &format!("{base}/{version}/{name}"), None)
                .await?;
        }
        bail!(
            "the operation {} was not done in ten minutes",
            operation["name"]
        )
    }

    /// Every item of the list `url` answers under `field`, every page read
    /// (`pageToken` after `nextPageToken`).
    pub async fn list(&self, url: &str, field: &str) -> anyhow::Result<Vec<Value>> {
        let mut items = Vec::new();
        let mut page = url.to_owned();
        loop {
            let answer = self.ok(Method::GET, &page, None).await?;
            items.extend(answer[field].as_array().cloned().unwrap_or_default());
            let Some(token) = answer["nextPageToken"].as_str().filter(|t| !t.is_empty()) else {
                return Ok(items);
            };
            let join = if url.contains('?') { '&' } else { '?' };
            page = format!("{url}{join}pageToken={}", escape(token));
        }
    }
}
