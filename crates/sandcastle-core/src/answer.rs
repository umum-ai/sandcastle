//! The whole answer of one HTTP read, for the adapters: which of its faults
//! may pass, and what its errors tell.

use reqwest::{RequestBuilder, StatusCode, header::HeaderMap};

use crate::{
    again::heard,
    providers::{Passing, refused},
};

/// An answer that came whole and settles its read.
pub struct Answer {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
    redirected: bool,
}

impl Answer {
    /// The body, for an error to show: empty when a redirect led to it, as
    /// it may quote that address.
    #[must_use]
    pub fn text(&self) -> String {
        if self.redirected {
            return String::new();
        }
        String::from_utf8_lossy(&self.body).trim().to_owned()
    }
}

/// The answer of `request`, which changes nothing outside, its body read
/// piece by piece ([`heard`]).
///
/// # Errors
///
/// A [`Passing`] fault when it did not come whole, or its status says that
/// it may be another the next time (408, 429, any 5xx). No error names an
/// address, and none shows the body of an answer that a redirect led to:
/// a service answers a download with a redirect to an address that holds a
/// temporary credential.
pub async fn whole(request: RequestBuilder) -> anyhow::Result<Answer> {
    let (http, request) = request.build_split();
    let request = request.map_err(unanswered)?;
    let asked = request.url().clone();
    let mut answer = heard(http.execute(request)).await?.map_err(unanswered)?;
    let (status, redirected) = (answer.status(), *answer.url() != asked);
    let headers = std::mem::take(answer.headers_mut());
    let mut body = Vec::new();
    while let Some(piece) = heard(answer.chunk()).await?.map_err(unanswered)? {
        body.extend_from_slice(&piece);
    }
    let answer = Answer {
        status,
        headers,
        body,
        redirected,
    };
    if matches!(status.as_u16(), 408 | 429 | 500..=599) {
        let said = match answer.text().as_str() {
            "" => format!("answered {status}"),
            // a gateway answers with a whole page
            text => {
                let shown: String = text.chars().take(500).collect();
                format!("answered {status}: {shown}")
            }
        };
        return Err(refused(status.as_u16(), said));
    }
    Ok(answer)
}

/// The error of a request that ended without a whole answer, its address
/// left out: [`Passing`], unless it never was a request (a realm that makes
/// no URL) or was answered by redirects without end.
#[must_use]
pub fn unanswered(e: reqwest::Error) -> anyhow::Error {
    let settled = e.is_builder() || e.is_redirect();
    let e = anyhow::Error::from(e.without_url());
    if settled {
        return e;
    }
    Passing(format!("{e:#}")).into()
}
