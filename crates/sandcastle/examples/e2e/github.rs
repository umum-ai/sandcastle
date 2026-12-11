//! The fake GitHub of a stand, and an HTTP call as the tests make one.

use std::time::Duration;

use anyhow::{Context, ensure};
use reqwest::{Client, Method, RequestBuilder, Response};
use serde_json::Value;

/// An answer as it came.
pub struct Answer {
    pub status: u16,
    pub text: String,
}

impl Answer {
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.text).unwrap_or_default()
    }
}

pub struct GitHub {
    pub http: Client,
    pub url: String,
    /// The demo agent's token.
    pub token: String,
    /// The password of its pages and controls (the Google Cloud stand's).
    pub credential: Option<String>,
}

impl GitHub {
    /// Calls it: an API route as the demo agent, a page or a control of the
    /// stand with the stand's credential where it has one. `body` is its
    /// content type and text.
    pub async fn call(
        &self,
        method: Method,
        path: &str,
        body: Option<(&str, String)>,
    ) -> anyhow::Result<Answer> {
        let answer = self.asked(&method, path, body).await?;
        ensure!(
            (200..300).contains(&answer.status),
            "{method} {path} of the fake GitHub: {} {}",
            answer.status,
            answer.text
        );
        Ok(answer)
    }

    /// The text of the file `path` of `repo` at `branch`; `None` when that
    /// branch has none.
    pub async fn file(
        &self,
        repo: &str,
        branch: &str,
        path: &str,
    ) -> anyhow::Result<Option<String>> {
        let path = format!("/repos/{repo}/contents/{path}?ref={branch}");
        let answer = self.asked(&Method::GET, &path, None).await?;
        ensure!(
            answer.status == 200 || answer.status == 404,
            "GET {path} of the fake GitHub: {} {}",
            answer.status,
            answer.text
        );
        Ok((answer.status == 200).then_some(answer.text))
    }

    /// [`Self::call`], whatever the answer's status.
    async fn asked(
        &self,
        method: &Method,
        path: &str,
        body: Option<(&str, String)>,
    ) -> anyhow::Result<Answer> {
        let mut request = self
            .http
            .request(method.clone(), format!("{}{path}", self.url))
            .header("Accept", "application/vnd.github.raw+json");
        if path.starts_with("/repos/") {
            request = request.bearer_auth(&self.token);
        } else if let Some(credential) = &self.credential {
            request = request.basic_auth("stand", Some(credential));
        }
        let (kind, body) = body.unwrap_or(("application/json", String::new()));
        told(filled(request, method, kind, body)).await
    }
}

/// `request` with its body; a POST says the length of an empty one too, or
/// Cloud Run's front end answers 411.
pub fn filled(
    request: RequestBuilder,
    method: &Method,
    kind: &str,
    body: String,
) -> RequestBuilder {
    if *method == Method::GET {
        return request;
    }
    request
        .header("Content-Type", kind)
        .header("Content-Length", body.len())
        .body(body)
}

/// Sends `request`: its answer, read whole ([`sent`]).
pub async fn told(request: RequestBuilder) -> anyhow::Result<Answer> {
    let answer = sent(request).await?;
    let status = answer.status().as_u16();
    let text = answer.text().await.map_err(reqwest::Error::without_url)?;
    Ok(Answer { status, text })
}

/// Sends `request`. What cannot connect is tried again twice; the error names
/// no query, which may hold a credential.
pub async fn sent(request: RequestBuilder) -> anyhow::Result<Response> {
    let mut tries = 0;
    loop {
        let again = request.try_clone().context("a request with a stream")?;
        match again.send().await {
            Ok(answer) => return Ok(answer),
            Err(e) if e.is_connect() && tries < 2 => {
                tries += 1;
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            Err(e) => return Err(e.without_url().into()),
        }
    }
}
