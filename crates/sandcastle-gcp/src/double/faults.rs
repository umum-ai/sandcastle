//! The faults a test makes the requests of a presence check meet.
//!
//! Each comes a number of times instead of the answer: an error, no answer
//! at all, or a success that cannot be read. A request met by none is
//! answered as usual.

use std::collections::BTreeMap;

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use tokio::sync::watch;

/// A request of a presence check, in the order of one attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Asked {
    /// `GET /v2/` of a repository host.
    Challenge,
    /// The metadata server's token of the default identity.
    GoogleToken,
    /// The hosts' token service.
    RegistryToken,
    /// `HEAD` of a manifest by its digest.
    Digest,
}

#[derive(Debug, Clone, Copy)]
pub enum Fault {
    /// Answered with this status.
    Status(u16),
    /// No answer, ever.
    Silent,
    /// Answered 200 with this body.
    Says(&'static str),
}

#[derive(Default)]
struct Inner {
    meets: BTreeMap<Asked, (usize, Fault)>,
    asked: Vec<Asked>,
}

pub struct Faults(watch::Sender<Inner>);

impl Default for Faults {
    fn default() -> Self {
        Self(watch::Sender::new(Inner::default()))
    }
}

impl Faults {
    /// The next `times` requests `asked` meet `fault`.
    pub fn meet(&self, asked: Asked, fault: Fault, times: usize) {
        self.0.send_modify(|s| {
            s.meets.insert(asked, (times, fault));
        });
    }

    /// Every such request so far, in order.
    #[must_use]
    pub fn asked(&self) -> Vec<Asked> {
        self.0.borrow().asked.clone()
    }

    /// Returns once `n` requests `asked` came.
    pub async fn until(&self, asked: Asked, n: usize) {
        let mut seen = self.0.subscribe();
        let came = |s: &Inner| s.asked.iter().filter(|a| **a == asked).count() >= n;
        let _ = seen.wait_for(came).await;
    }

    /// What the request `asked`, which just came, meets.
    pub(super) async fn answer(&self, asked: Asked) -> Option<Response> {
        let mut met = None;
        self.0.send_modify(|s| {
            s.asked.push(asked);
            if let Some((times, fault)) = s.meets.get_mut(&asked)
                && *times > 0
            {
                *times -= 1;
                met = Some(*fault);
            }
        });
        match met? {
            Fault::Status(status) => {
                let status = StatusCode::from_u16(status).expect("a status");
                Some((status, "the double was told to").into_response())
            }
            Fault::Silent => std::future::pending().await,
            Fault::Says(body) => Some(body.into_response()),
        }
    }
}
