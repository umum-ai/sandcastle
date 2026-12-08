//! The HTTP calls to an instance: its REST routes with the bearer.

use reqwest::{
    Method, StatusCode,
    header::{CONTENT_LENGTH, CONTENT_TYPE},
};
use sandcastle_server::SURFACE_HEADER;
use serde::Deserialize;
use url::Url;

use super::{Context, Failure, Instance, Res, chain, instance_url, said};

/// A REST call: method, path segments under `/v1`, query, request id, body.
pub(super) struct Call {
    method: Method,
    segments: Vec<String>,
    query: Vec<(&'static str, String)>,
    key: Option<String>,
    body: Option<serde_json::Value>,
}

impl Call {
    pub(super) fn new(method: Method, segments: &[&str]) -> Self {
        Self {
            method,
            segments: segments
                .iter()
                .map(std::string::ToString::to_string)
                .collect(),
            query: Vec::new(),
            key: None,
            body: None,
        }
    }

    pub(super) fn query(mut self, query: &[(&'static str, String)]) -> Self {
        self.query = query.to_vec();
        self
    }

    pub(super) fn key(mut self, key: Option<String>) -> Self {
        self.key = key;
        self
    }

    pub(super) fn body(mut self, body: serde_json::Value) -> Self {
        self.body = Some(body);
        self
    }
}

/// The instance a command talks to.
pub(super) struct At {
    /// Its URL, checked ([`instance_url`]): the key of its stored token.
    pub(super) base: String,
    /// Its HTTP client: no redirect followed, no proxy, the CLI's mark.
    pub(super) http: reqwest::Client,
}

/// The refusal of a REST route: `{code, message}`.
#[derive(Deserialize)]
struct Refusal {
    code: String,
    message: String,
}

impl At {
    pub(super) fn new(instance: &Instance, cx: &Context) -> Res<Self> {
        let given = instance
            .url
            .as_deref()
            .or_else(|| cx.var("SANDCASTLE_URL"))
            .ok_or_else(|| said("no instance: give --url <instance URL> or set SANDCASTLE_URL"))?;
        let base = instance_url(given).map_err(said)?;
        // every request the CLI sends carries its mark (attribution only)
        let mark = reqwest::header::HeaderMap::from_iter([(
            reqwest::header::HeaderName::from_static(SURFACE_HEADER),
            reqwest::header::HeaderValue::from_static("cli"),
        )]);
        let http = reqwest::Client::builder()
            .default_headers(mark)
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .map_err(|e| said(format!("the HTTP client cannot be built: {}", chain(&e))))?;
        Ok(Self { base, http })
    }

    /// The endpoint at `segments` under the instance URL.
    pub(super) fn endpoint(&self, segments: &[&str]) -> Url {
        let mut url = Url::parse(&self.base).expect("a checked instance URL");
        url.path_segments_mut()
            .expect("an http(s) URL has a path")
            .pop_if_empty()
            .extend(segments);
        url
    }

    /// Sends `request`: the status and the body of an answer that is not a
    /// redirect (which is not followed).
    pub(super) async fn send(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Res<(StatusCode, Vec<u8>)> {
        let unreachable = |e: reqwest::Error| {
            if e.is_builder() {
                said(format!("the request cannot be made: {}", chain(&e)))
            } else {
                said(format!(
                    "cannot reach the instance at {}: {}",
                    self.base,
                    chain(&e)
                ))
            }
        };
        let response = request.send().await.map_err(unreachable)?;
        let status = response.status();
        if status.is_redirection() {
            let to = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("nowhere");
            return Err(said(format!(
                "the instance at {} answered {status}, redirecting to {to}: not followed (a credential goes to the instance only)",
                self.base
            )));
        }
        let body = response.bytes().await.map_err(unreachable)?;
        Ok((status, body.to_vec()))
    }

    /// An answer that is neither a success nor an error of the expected shape.
    pub(super) fn odd(&self, status: StatusCode, body: &[u8]) -> Failure {
        let text = String::from_utf8_lossy(body);
        let text: String = text.trim().chars().take(300).collect();
        said(format!(
            "the instance at {} answered {status}: {text}",
            self.base
        ))
    }

    /// The REST call `call` with the bearer: the answer's JSON (in its
    /// order), or the refusal `{code, message}`.
    pub(super) async fn rest(&self, cx: &Context, call: Call) -> Res<serde_yaml::Value> {
        // a dot segment would change the route (the URL drops it): refused
        // as REST refuses a name's segment that starts with `.`
        if let Some(dot) = call.segments.iter().find(|s| *s == "." || *s == "..") {
            return Err(Failure::Refused {
                code: "invalid_path".into(),
                message: format!("{dot:?} is not a segment of [A-Za-z0-9._-]"),
            });
        }
        let token = self.bearer(cx).await?;
        let mut segments = vec!["v1"];
        segments.extend(call.segments.iter().map(String::as_str));
        let mut url = self.endpoint(&segments);
        if !call.query.is_empty() {
            url.query_pairs_mut().extend_pairs(&call.query);
        }
        let carries_body = [Method::POST, Method::PUT, Method::PATCH].contains(&call.method);
        let mut request = self.http.request(call.method, url).bearer_auth(token);
        if let Some(key) = call.key {
            request = request.header("idempotency-key", key);
        }
        if let Some(body) = call.body {
            request = request
                .header(CONTENT_TYPE, "application/json")
                .body(body.to_string());
        } else if carries_body {
            // a front that requires a length (Google's) answers one with none 411
            request = request.header(CONTENT_LENGTH, 0);
        }
        let (status, body) = self.send(request).await?;
        if status.is_success() {
            return serde_json::from_slice(&body).map_err(|_| self.odd(status, &body));
        }
        match serde_json::from_slice::<Refusal>(&body) {
            Ok(Refusal { code, message }) => Err(Failure::Refused { code, message }),
            Err(_) => Err(self.odd(status, &body)),
        }
    }

    /// The given seq, else the seq of the staging's latest result block.
    pub(super) async fn seq(&self, cx: &Context, name: &str, seq: Option<u64>) -> Res<u64> {
        if let Some(seq) = seq {
            return Ok(seq);
        }
        let block = self
            .rest(cx, Call::new(Method::GET, &["stagings", name]))
            .await?;
        block
            .get("seq")
            .and_then(serde_yaml::Value::as_u64)
            .ok_or_else(|| said("the instance's result block has no seq"))
    }
}
