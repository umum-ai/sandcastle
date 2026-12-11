//! What a request meets on its way to the fake GitHub, instead of the fake's
//! answer: a status, or the redirect GitHub answers an archive with, to an
//! address that holds a temporary token and fails.

use std::sync::Mutex;

use axum::{
    http::{StatusCode, Uri, header},
    response::{IntoResponse, Response},
};

/// The credential in an address GitHub redirects a download to.
const CREDENTIAL: &str = "AKTHETEMPORARYONE";

/// What is met.
#[derive(Clone, Copy, Debug)]
pub enum Instead {
    Status(u16),
    /// A redirect to an address with [`CREDENTIAL`], which closes the
    /// connection.
    Breaks,
    /// The same, which answers this status and quotes that address.
    Answers(u16),
}

/// The requests that meet something: which, how many still, and what.
#[derive(Default)]
pub struct Meets(Mutex<Option<(String, usize, Instead)>>);

impl Meets {
    /// The next `times` of `request`, or of those that begin with it when it
    /// ends in a `/`, meet `instead`; no other does any more.
    pub fn set(&self, request: &str, times: usize, instead: Instead) {
        *self.0.lock().unwrap() = Some((request.into(), times, instead));
    }

    /// None meets anything any more.
    pub fn clear(&self) {
        *self.0.lock().unwrap() = None;
    }

    /// What `request`, which just came, meets.
    pub fn met(&self, request: &str) -> Option<Response> {
        let mut meets = self.0.lock().unwrap();
        let (_, left, instead) = meets.as_mut().filter(|(which, left, _)| {
            let begins = which.ends_with('/') && request.starts_with(which.as_str());
            *left > 0 && (begins || request == which.as_str())
        })?;
        *left -= 1;
        let instead = *instead;
        drop(meets);
        let then = match instead {
            Instead::Status(status) => {
                return Some(StatusCode::from_u16(status).unwrap().into_response());
            }
            Instead::Breaks => 0,
            Instead::Answers(status) => status,
        };
        let to = format!("/elsewhere?token={CREDENTIAL}&then={then}");
        Some((StatusCode::FOUND, [(header::LOCATION, to)]).into_response())
    }
}

/// The answer of the address a redirect of [`Meets`] led to, if `uri` is one.
pub fn elsewhere(uri: &Uri) -> Option<Response> {
    let then = (uri.path() == "/elsewhere").then(|| uri.query().unwrap())?;
    let status = then.rsplit('=').next().unwrap().parse().unwrap();
    if status == 0 {
        // ends the connection's task with no answer, printing nothing
        std::panic::resume_unwind(Box::new("no answer"));
    }
    let status = StatusCode::from_u16(status).unwrap();
    Some((status, format!("no such object: {uri}")).into_response())
}

/// `shown` holds neither the credential nor the address it was in.
pub fn shows_no_address(shown: &str) {
    for secret in [CREDENTIAL, "elsewhere"] {
        assert!(!shown.contains(secret), "{shown}");
    }
}
