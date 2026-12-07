//! The App's webhook delivery log: every attempt to deliver an event to the
//! installation's webhook URL, a first delivery or a redelivery, with its
//! outcome, in memory on the fake's clock.

use std::{
    sync::{Arc, Mutex, OnceLock, Weak},
    time::Duration,
};

use axum::http::header;
use sandcastle_core::{clock::Clock, staging::rfc3339};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// How long GitHub keeps a delivery in its log, and redelivers it: three
/// days.
pub(super) const RETAINED: Duration = Duration::from_hours(72);

/// How long GitHub waits for the webhook's answer: 10 seconds, on the
/// fake's clock.
const ANSWER: Duration = Duration::from_secs(10);

/// One request as first sent, kept to be sent again exactly: its delivery
/// id (`X-GitHub-Delivery`), its headers and its bytes.
#[derive(Serialize, Deserialize)]
pub(super) struct Sent {
    pub(super) guid: String,
    pub(super) event: String,
    pub(super) action: String,
    pub(super) headers: Vec<(String, String)>,
    /// The JSON sent, exactly.
    pub(super) body: String,
    /// What it delivers, for the fake's log line (`issue_comment created of
    /// comment <id>`).
    pub(super) about: String,
}

/// A delivery held: what it sends, and whether it is a redelivery.
type Held = (Arc<Sent>, bool);

/// One attempt and its outcome.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Entry {
    pub(super) id: u64,
    pub(super) sent: Arc<Sent>,
    at: Duration,
    pub(super) redelivery: bool,
    duration: f64,
    /// `OK`, or why not.
    pub(super) status: String,
    /// The answer's status, 0 when none came.
    code: u16,
    response: Option<(Vec<(String, String)>, String)>,
}

/// The log, and what it sends with: in memory, and in the fake's kept
/// state when it has one (`persist`).
pub(super) struct HookLog {
    clock: Arc<dyn Clock>,
    http: reqwest::Client,
    url: Option<String>,
    pub(super) entries: Mutex<Vec<Entry>>,
    /// The fake's kept state, which logs each attempt as a change of its
    /// own.
    pub(super) persist: OnceLock<Weak<super::persist::Persist>>,
    /// While a request's change is not yet written, the deliveries it
    /// sends, held ([`Self::hold`]).
    held: Mutex<Option<Vec<Held>>>,
}

impl HookLog {
    /// The log of deliveries to `url` (none without an installation).
    pub(super) fn new(clock: Arc<dyn Clock>, url: Option<String>) -> Self {
        Self {
            clock,
            http: reqwest::Client::new(),
            url,
            entries: Mutex::default(),
            persist: OnceLock::new(),
            held: Mutex::default(),
        }
    }

    /// Holds what is sent from now on until [`Self::release`].
    pub(super) fn hold(&self) {
        *self.held.lock().unwrap() = Some(Vec::new());
    }

    /// Sends what was held, with `send`; else drops it.
    pub(super) fn release(self: &Arc<Self>, send: bool) {
        let held = self.held.lock().unwrap().take();
        for (sent, redelivery) in held.into_iter().flatten().filter(|_| send) {
            self.send(sent, redelivery);
        }
    }

    /// Sends `sent` in the background, and logs the attempt once it has its
    /// outcome: a 2xx is `OK`; another status, no connection or no answer
    /// within 10 seconds is a failure. A line on stderr says it too.
    pub(super) fn send(self: &Arc<Self>, sent: Arc<Sent>, redelivery: bool) {
        let Some(url) = self.url.clone() else {
            return;
        };
        if let Some(held) = self.held.lock().unwrap().as_mut() {
            return held.push((sent, redelivery));
        }
        let log = self.clone();
        tokio::spawn(async move {
            let at = log.clock.now();
            let started = std::time::Instant::now();
            let mut request = log.http.post(&url).body(sent.body.clone());
            for (name, value) in &sent.headers {
                request = request.header(name, value);
            }
            let outcome = tokio::select! {
                answer = request.send() => answer.map_err(|e| {
                    if e.is_connect() { "failed to connect to host".to_owned() } else { e.to_string() }
                }),
                () = log.clock.sleep(ANSWER) => Err("timed out".to_owned()),
            };
            let (status, code, response, shown) = match outcome {
                Ok(answer) => {
                    let shown = answer.status().to_string();
                    let code = answer.status().as_u16();
                    let headers = answer
                        .headers()
                        .iter()
                        .map(|(n, v)| (n.to_string(), v.to_str().unwrap_or_default().to_owned()))
                        .collect();
                    let body = answer.text().await.unwrap_or_default();
                    let status = if (200..300).contains(&code) {
                        "OK".to_owned()
                    } else {
                        format!("Invalid HTTP Response: {code}")
                    };
                    (status, code, Some((headers, body)), shown)
                }
                Err(why) => (why.clone(), 0, None, format!("failed: {why}")),
            };
            let again = if redelivery { " (redelivery)" } else { "" };
            // the stand's log of the fake (github.log), which the walks read
            eprintln!("delivery {}: {}: {shown}{again}", sent.guid, sent.about);
            let entry = Entry {
                id: 0,
                sent,
                at,
                redelivery,
                // to the millisecond, so that the kept state keeps it exactly
                duration: (started.elapsed().as_secs_f64() * 1000.0).round() / 1000.0,
                status,
                code,
                response,
            };
            let logged = || {
                let mut entries = log.entries.lock().unwrap();
                let id = entries.last().map_or(1, |e| e.id + 1);
                entries.push(Entry {
                    id,
                    ..entry.clone()
                });
            };
            match log.persist.get().and_then(Weak::upgrade) {
                Some(persist) => persist.apply(logged).await,
                None => logged(),
            }
        });
    }

    /// The entries `pick` maps, newest first; `all` includes those older
    /// than [`RETAINED`].
    pub(super) fn listed<T>(&self, all: bool, pick: impl Fn(&Entry) -> T) -> Vec<T> {
        let since = self.clock.now().saturating_sub(RETAINED);
        let entries = self.entries.lock().unwrap();
        let kept = entries.iter().rev().filter(|e| all || e.at >= since);
        let picked = kept.map(pick).collect();
        drop(entries);
        picked
    }

    /// The request of the entry `id`, among those `all` includes.
    pub(super) fn sent(&self, id: u64, all: bool) -> Option<Arc<Sent>> {
        let found = self.listed(all, |e| (e.id == id).then(|| e.sent.clone()));
        found.into_iter().flatten().next()
    }

    /// The entry `id` as GitHub's `GET /app/hook/deliveries/{id}` shows it,
    /// while it is retained.
    pub(super) fn detail(&self, id: u64) -> Option<Value> {
        let found = self.listed(false, |e| (e.id == id).then(|| detail(e)));
        found.into_iter().flatten().next()
    }
}

/// An entry as GitHub lists it.
pub(super) fn summary(e: &Entry) -> Value {
    json!({
        "id": e.id,
        "guid": e.sent.guid,
        "delivered_at": rfc3339(Duration::from_secs(e.at.as_secs())),
        "redelivery": e.redelivery,
        "duration": e.duration,
        "status": e.status,
        "status_code": e.code,
        "event": e.sent.event,
        "action": e.sent.action,
        "installation_id": 1,
        "repository_id": 1,
        "throttled_at": null,
    })
}

fn headers(list: &[(String, String)]) -> Value {
    let map: Map<String, Value> = list
        .iter()
        .map(|(n, v)| (n.clone(), Value::String(v.clone())))
        .collect();
    Value::Object(map)
}

fn detail(e: &Entry) -> Value {
    let mut value = summary(e);
    let payload = serde_json::from_str::<Value>(&e.sent.body).unwrap_or(Value::Null);
    value["request"] = json!({"headers": headers(&e.sent.headers), "payload": payload});
    value["response"] = e.response.as_ref().map_or_else(
        || json!({"headers": {}, "payload": null}),
        |(h, body)| json!({"headers": headers(h), "payload": body}),
    );
    value
}

/// The headers GitHub sends with an event's delivery.
pub(super) fn delivery_headers(
    event: &str,
    guid: &str,
    signature: String,
) -> Vec<(String, String)> {
    vec![
        (header::CONTENT_TYPE.to_string(), "application/json".into()),
        (
            header::USER_AGENT.to_string(),
            "GitHub-Hookshot/fake".into(),
        ),
        (sandcastle_core::webhook::EVENT_HEADER.into(), event.into()),
        (
            sandcastle_core::webhook::DELIVERY_HEADER.into(),
            guid.into(),
        ),
        (sandcastle_core::webhook::SIGNATURE_HEADER.into(), signature),
    ]
}
