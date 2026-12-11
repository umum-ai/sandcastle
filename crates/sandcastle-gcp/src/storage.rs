//! The Store on Cloud Storage's JSON API.
//!
//! One object per key in the Store's bucket, every write and delete conditional on the object's generation
//! (`ifGenerationMatch`, 0: only if absent), through the JSON API.
//!
//! The `Store` trait is synchronous: each call blocks its thread on the
//! request with `block_in_place`, so the Store needs a multi-threaded Tokio
//! runtime (`serve`'s, `reconcile`'s, `converge`'s). One in which nothing
//! moves for [`SILENCE`] fails, like any other fault of the Store.

use std::{
    convert::Infallible,
    pin::{Pin, pin},
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};

use bytes::Bytes;
use http_body::{Body, Frame, SizeHint};
use reqwest::{Method, StatusCode, header::HeaderMap};
use sandcastle_core::store::{Store, StoreError, Versioned, check_key};
use serde::Deserialize;
use tokio::sync::Notify;
use url::form_urlencoded::byte_serialize;

use crate::credentials::Credentials;

/// Cloud Storage's JSON API.
pub const STORAGE: &str = "https://storage.googleapis.com";

/// How long a call may go with no further part of what it sends taken and
/// nothing of its answer come.
pub const SILENCE: Duration = Duration::from_mins(1);

/// The most of a record given to the connection at once.
const PART: usize = 64 << 10;

/// A record being sent, part by part: the connection asks for the next one
/// once it took the last, which `moved` then tells.
struct Parts {
    left: Bytes,
    moved: Arc<Notify>,
}

impl Body for Parts {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        self.moved.notify_one();
        let part = self.left.len().min(PART);
        let part = self.left.split_to(part);
        Poll::Ready((!part.is_empty()).then(|| Ok(Frame::data(part))))
    }

    fn is_end_stream(&self) -> bool {
        self.left.is_empty()
    }

    /// Exact: sent as the `Content-Length`.
    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.left.len() as u64)
    }
}

pub struct GcsStore {
    http: reqwest::Client,
    base: String,
    bucket: String,
    credentials: Arc<Credentials>,
}

#[derive(Deserialize)]
struct Object {
    /// An int64 as a JSON string.
    generation: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Listed {
    #[serde(default)]
    items: Vec<Named>,
    next_page_token: Option<String>,
}

#[derive(Deserialize)]
struct Named {
    name: String,
}

fn io(e: impl std::fmt::Display) -> StoreError {
    StoreError::Io(e.to_string())
}

/// `text` escaped as one segment of a URL's path, an object's name whole, or
/// as a query's value: a space is `%20` (a `+` is a plus in a path).
pub(crate) fn escaped(text: &str) -> String {
    let form: String = byte_serialize(text.as_bytes()).collect();
    form.replace('+', "%20")
}

fn generation(text: &str) -> Result<u64, StoreError> {
    text.parse()
        .map_err(|_| io(format!("Cloud Storage gave the generation {text:?}")))
}

/// The generation the `headers` of an object's download tell.
pub(crate) fn generation_told(headers: &HeaderMap) -> Result<u64, StoreError> {
    let told = headers.get("x-goog-generation");
    let told = told.and_then(|h| h.to_str().ok());
    generation(told.ok_or_else(|| io("no generation"))?)
}

impl GcsStore {
    /// The Store in `bucket` of the JSON API at `base` ([`STORAGE`], or a
    /// double's).
    #[must_use]
    pub fn new(base: &str, bucket: &str, credentials: Arc<Credentials>) -> Self {
        Self {
            http: reqwest::Client::new(),
            base: base.trim_end_matches('/').into(),
            bucket: bucket.into(),
            credentials,
        }
    }

    /// The URL of the object `name`, a path segment of it.
    fn object(&self, name: &str) -> String {
        let (base, bucket) = (&self.base, &self.bucket);
        let name = escaped(name);
        format!("{base}/storage/v1/b/{bucket}/o/{name}")
    }

    /// [`Store::get`] of an object of any name Cloud Storage takes.
    ///
    /// # Errors
    ///
    /// When Cloud Storage fails.
    pub fn read(&self, name: &str) -> Result<Option<Versioned>, StoreError> {
        let url = format!("{}?alt=media", self.object(name));
        block(async {
            let (status, headers, body) = self.send(Method::GET, &url, None).await?;
            match status {
                StatusCode::NOT_FOUND => Ok(None),
                s if s.is_success() => Ok(Some(Versioned {
                    generation: generation_told(&headers)
                        .map_err(|e| io(format!("GET {url}: {e}")))?,
                    value: body,
                })),
                s => Err(Self::failed("GET", &url, s, &body)),
            }
        })
    }

    /// [`Store::delete`] of an object of any name Cloud Storage takes.
    ///
    /// # Errors
    ///
    /// As [`Store::delete`], but for the name.
    pub fn remove(&self, name: &str, if_generation: u64) -> Result<(), StoreError> {
        let url = format!("{}?ifGenerationMatch={if_generation}", self.object(name));
        block(async {
            let (status, _, body) = self.send(Method::DELETE, &url, None).await?;
            match status {
                StatusCode::PRECONDITION_FAILED | StatusCode::NOT_FOUND => {
                    Err(StoreError::Conflict(name.into()))
                }
                s if s.is_success() => Ok(()),
                s => Err(Self::failed("DELETE", &url, s, &body)),
            }
        })
    }

    /// Sends a request with the token, answering its status and body, unless
    /// nothing of it moves for [`SILENCE`].
    async fn send(
        &self,
        method: Method,
        url: &str,
        body: Option<Vec<u8>>,
    ) -> Result<(StatusCode, HeaderMap, Vec<u8>), StoreError> {
        let failed = |e: anyhow::Error| io(format!("{method} {url}: {e:#}"));
        let broken = |e: reqwest::Error| failed(e.without_url().into());
        let moved = Arc::new(Notify::new());
        let token = self.moving(&moved, self.credentials.token()).await;
        let token = token.map_err(failed)?.map_err(failed)?;
        let mut request = self.http.request(method.clone(), url).bearer_auth(token);
        if let Some(body) = body {
            let (left, moved) = (body.into(), moved.clone());
            request = request
                .header("Content-Type", "application/octet-stream")
                .body(reqwest::Body::wrap(Parts { left, moved }));
        }
        let answer = self.moving(&moved, request.send()).await;
        let mut answer = answer.map_err(failed)?.map_err(broken)?;
        let (status, headers) = (answer.status(), answer.headers().clone());
        let mut body = Vec::new();
        loop {
            let piece = self.moving(&moved, answer.chunk()).await;
            match piece.map_err(failed)?.map_err(broken)? {
                Some(piece) => body.extend_from_slice(&piece),
                None => return Ok((status, headers, body)),
            }
        }
    }

    /// What `next` comes to, unless [`SILENCE`] passes on the clock with
    /// neither it nor anything `moved`.
    async fn moving<T>(&self, moved: &Notify, next: impl Future<Output = T>) -> anyhow::Result<T> {
        let mut next = pin!(next);
        loop {
            tokio::select! {
                biased;
                next = &mut next => return Ok(next),
                () = moved.notified() => {}
                () = self.credentials.clock.limit(SILENCE) => {
                    anyhow::bail!("nothing moved for {}s", SILENCE.as_secs())
                }
            }
        }
    }

    /// A failure's error, naming the request and Cloud Storage's answer.
    fn failed(method: &str, url: &str, status: StatusCode, body: &[u8]) -> StoreError {
        let text = String::from_utf8_lossy(body);
        io(format!("{method} {url}: {status}: {}", text.trim()))
    }
}

/// Runs `call` to its end on this thread, inside the multi-threaded runtime.
fn block<T>(call: impl Future<Output = T>) -> T {
    tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(call))
}

impl Store for GcsStore {
    fn get(&self, key: &str) -> Result<Option<Versioned>, StoreError> {
        check_key(key)?;
        self.read(key)
    }

    fn put(&self, key: &str, value: &[u8], if_generation: u64) -> Result<u64, StoreError> {
        check_key(key)?;
        let (base, bucket) = (&self.base, &self.bucket);
        let url = format!(
            "{base}/upload/storage/v1/b/{bucket}/o?uploadType=media&name={}&ifGenerationMatch={if_generation}",
            escaped(key)
        );
        block(async {
            let (status, _, body) = self.send(Method::POST, &url, Some(value.to_vec())).await?;
            match status {
                StatusCode::PRECONDITION_FAILED => Err(StoreError::Conflict(key.into())),
                s if s.is_success() => {
                    let object: Object = serde_json::from_slice(&body).map_err(io)?;
                    generation(&object.generation)
                }
                s => Err(Self::failed("POST", &url, s, &body)),
            }
        })
    }

    fn delete(&self, key: &str, if_generation: u64) -> Result<(), StoreError> {
        check_key(key)?;
        self.remove(key, if_generation)
    }

    /// Cloud Storage lists names in lexicographic order, page by page.
    fn list(&self, prefix: &str) -> Result<Vec<String>, StoreError> {
        let (base, bucket) = (&self.base, &self.bucket);
        let first = format!(
            "{base}/storage/v1/b/{bucket}/o?prefix={}&fields=items(name),nextPageToken",
            escaped(prefix)
        );
        block(async {
            let mut names = Vec::new();
            let mut url = first.clone();
            loop {
                let (status, _, body) = self.send(Method::GET, &url, None).await?;
                if !status.is_success() {
                    return Err(Self::failed("GET", &url, status, &body));
                }
                let page: Listed = serde_json::from_slice(&body).map_err(io)?;
                names.extend(page.items.into_iter().map(|o| o.name));
                match page.next_page_token {
                    Some(token) => url = format!("{first}&pageToken={}", escaped(&token)),
                    None => return Ok(names),
                }
            }
        })
    }
}
