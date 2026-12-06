//! A browser on the router: it keeps its cookie and records every answer.

use std::collections::BTreeMap;

use axum::{Router, body::Body, http::Request};
use http_body_util::BodyExt;
use tower::ServiceExt;

use super::BASE;

/// An answer: status, the headers that matter here, and the body.
#[derive(Debug, Clone)]
pub struct Answer {
    pub status: u16,
    pub location: Option<String>,
    pub cookie: Option<String>,
    #[allow(
        dead_code,
        reason = "the server's tests read it; the CLI's, which include this file, do not"
    )]
    pub headers: BTreeMap<String, String>,
    pub body: String,
}

/// A browser on the router: it keeps the cookie it is given and records
/// every answer.
pub struct Browser {
    pub router: Router,
    pub cookie: Option<String>,
    pub seen: Vec<String>,
}

impl Browser {
    pub fn new(router: &Router) -> Self {
        Self {
            router: router.clone(),
            cookie: None,
            seen: Vec::new(),
        }
    }

    pub async fn send(&mut self, request: axum::http::request::Builder, body: Body) -> Answer {
        let request = match &self.cookie {
            Some(cookie) => request.header("cookie", format!("other=1; {cookie}")),
            None => request,
        };
        let response = self
            .router
            .clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        let headers: BTreeMap<String, String> = response
            .headers()
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_str().unwrap().to_owned()))
            .collect();
        let status = response.status().as_u16();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let answer = Answer {
            status,
            location: headers.get("location").cloned(),
            cookie: headers.get("set-cookie").cloned(),
            headers,
            body: String::from_utf8(body.to_vec()).unwrap(),
        };
        if let Some(set) = &answer.cookie {
            self.cookie = Some(set.split(';').next().unwrap().to_owned());
        }
        self.seen.push(format!("{answer:?}"));
        answer
    }

    /// GETs a path, or an absolute URL of the instance.
    pub async fn get(&mut self, url: &str) -> Answer {
        let path = url.strip_prefix(BASE).unwrap_or(url);
        self.send(Request::get(path), Body::empty()).await
    }

    pub async fn post(&mut self, path: &str, fields: &[(&str, &str)]) -> Answer {
        let request =
            Request::post(path).header("content-type", "application/x-www-form-urlencoded");
        self.send(request, Body::from(form(fields))).await
    }

    /// Answers the consent page with `decision`.
    pub async fn decide(&mut self, consent: &Answer, decision: &str) -> Answer {
        let id = pending_id(consent);
        self.post("/authorize", &[("id", &id), ("decision", decision)])
            .await
    }
}

pub fn form(fields: &[(&str, &str)]) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(fields)
        .finish()
}

/// The pending authorization's id in the consent page's form.
pub fn pending_id(consent: &Answer) -> String {
    let at = consent.body.find("name=\"id\" value=\"").unwrap() + 17;
    consent.body[at..].split('"').next().unwrap().to_owned()
}
