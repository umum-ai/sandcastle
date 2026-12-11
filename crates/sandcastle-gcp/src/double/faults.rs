//! The faults a test makes the requests of the double meet.
//!
//! Each comes a number of times instead of the answer, the request doing
//! nothing: an error, no answer at all or a part of one, a redirect, or a
//! success that cannot be read. A request met by none is answered as usual.

use std::collections::{BTreeMap, VecDeque};

use axum::{
    Json,
    body::{Body, Bytes},
    http::StatusCode,
    response::{IntoResponse, Redirect, Response},
};
use http_body_util::channel::Channel;
use serde_json::Value;
use tokio::sync::{
    mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
    watch,
};

/// A request that may meet a fault; a presence check's first, in the order
/// of one attempt.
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
    /// `HEAD` of a manifest by its tag.
    Tag,
    /// `GET` of a manifest.
    Manifest,
    /// `GET` of a blob.
    Blob,
    /// Cloud Build's `builds.create`.
    CreateBuild,
    /// Its `builds.get`.
    Build,
    /// Its `builds.list`, its first page or a further one.
    Builds,
    MoreBuilds,
    /// Secret Manager's `versions.get` of `latest`.
    Secret,
    /// Its `versions.access` of `latest`.
    SecretValue,
    /// Its `versions.list`, its first page or a further one.
    Versions,
    MoreVersions,
    /// Its `secrets.addVersion`.
    AddVersion,
    /// Its `versions.destroy`.
    DestroyVersion,
    /// IAM Credentials' `generateAccessToken`.
    Mint,
    /// Cloud Storage's `buckets.testIamPermissions`.
    Permissions,
    /// Its download of a state (`default.tfstate`).
    State,
    /// Its download of the record of a state's lock, the upload that takes
    /// it and that one's answer, the record written; its delete.
    Lock,
    TakeLock,
    TookLock,
    Unlock,
    /// Its download of the lock the tool itself keeps on a state
    /// (`default.tflock`).
    ToolLock,
    /// Its upload of a build's context and that one's answer, the context
    /// written; its delete.
    Stage,
    Staged,
    Unstage,
    /// Its list of the names in a bucket, a page.
    Names,
    /// `jobs.get`, and `jobs.run`.
    Job,
    RunJob,
    /// `jobs.executions.list`, its first page or a further one.
    Executions,
    MoreExecutions,
    /// `jobs.executions.get`.
    Execution,
    /// `jobs.executions.tasks.list`, its first page or a further one.
    Tasks,
    MoreTasks,
    /// Cloud Logging's `entries:list`, its first page or a further one.
    Entries,
    MoreEntries,
    /// `services.list`, its first page or a further one, and `jobs.list`.
    Services,
    MoreServices,
    Jobs,
    /// `services.get`; `services.delete` or `jobs.delete`.
    Service,
    Delete,
    /// `operations.get`.
    Operation,
    /// A download of a record of the Store, an upload of one and that one's
    /// answer, the record written: the records by how the keys of their kind
    /// begin (`roots/run/starts/`, a key whole). Noted from when the test
    /// gave such a request a fault, or a slow answer.
    Read(&'static str),
    Put(&'static str),
    Wrote(&'static str),
}

impl Asked {
    const fn of_a_record(self) -> bool {
        matches!(self, Self::Read(_) | Self::Put(_) | Self::Wrote(_))
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Fault {
    /// Answered with this status.
    Status(u16),
    /// No answer, ever.
    Silent,
    /// Answered 200 with this body.
    Says(&'static str),
    /// The connection closed without an answer (not to a `HEAD`, whose
    /// answer has no body to break off).
    Closed,
    /// Answered 200 with the beginning of a body ([`BEGUN`]), the connection
    /// closed then.
    Cut,
    /// Redirected (307) to this address.
    Redirect(&'static str),
}

/// What a body broken off ([`Fault::Cut`]) begins with.
pub const BEGUN: &str = "the beginning of it";

/// An answer whose connection closes once `begun`, if anything, was sent.
async fn broken(begun: Option<&'static str>) -> Response {
    let (mut pieces, body) = Channel::new(1);
    if let Some(begun) = begun {
        let _ = pieces.send_data(Bytes::from_static(begun.as_bytes())).await;
        tokio::spawn(async move {
            // taken only once the first piece was
            let _ = pieces.send_data(Bytes::new()).await;
            pieces.abort("broken off by the double");
        });
    } else {
        // its head goes with the first piece of its body
        pieces.abort("closed by the double");
    }
    Response::new(Body::new(body))
}

#[derive(Default)]
struct Inner {
    meets: BTreeMap<Asked, (usize, Fault)>,
    asked: Vec<Asked>,
    /// The requests that met a fault and that [`Faults::met`] did not tell.
    met: usize,
    /// The answers that come as the test lets them ([`Faults::slowly`]).
    slow: BTreeMap<Asked, VecDeque<UnboundedReceiver<()>>>,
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

    /// The answer to the next request `asked` (one already slowed: to the
    /// one after it) comes slowly: a blank before its JSON for each `()`
    /// sent, the JSON once the sender is dropped.
    #[must_use]
    pub fn slowly(&self, asked: Asked) -> UnboundedSender<()> {
        let (go, wait) = unbounded_channel();
        self.0
            .send_modify(|s| s.slow.entry(asked).or_default().push_back(wait));
        go
    }

    /// The answer `json` to a request `asked`, at once or slowly.
    pub(super) fn paced(&self, asked: Asked, json: &Value) -> Response {
        let mut slow = None;
        self.0
            .send_modify(|s| slow = s.slow.get_mut(&asked).and_then(VecDeque::pop_front));
        let Some(mut go) = slow else {
            return Json(json).into_response();
        };
        let (mut pieces, body) = Channel::<Bytes>::new(1);
        let json = json.to_string();
        tokio::spawn(async move {
            while go.recv().await.is_some() {
                let _ = pieces.send_data(Bytes::from_static(b" ")).await;
            }
            let _ = pieces.send_data(json.into()).await;
        });
        Response::new(Body::new(body))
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

    /// Returns once a request met a fault, for each such request once.
    pub async fn met(&self) {
        let mut seen = self.0.subscribe();
        let _ = seen.wait_for(|s| s.met > 0).await;
        self.0.send_modify(|s| s.met -= 1);
    }

    /// Returns once more than `n` requests came.
    pub async fn more(&self, n: usize) {
        let mut seen = self.0.subscribe();
        let _ = seen.wait_for(|s| s.asked.len() > n).await;
    }

    /// What the request `asked`, which just came, meets.
    pub(super) async fn answer(&self, asked: Asked) -> Option<Response> {
        let mut met = None;
        self.0.send_modify(|s| {
            let told = s.meets.contains_key(&asked) || s.slow.contains_key(&asked);
            if asked.of_a_record() && !told {
                return;
            }
            s.asked.push(asked);
            if let Some((times, fault)) = s.meets.get_mut(&asked)
                && *times > 0
            {
                *times -= 1;
                met = Some(*fault);
                s.met += 1;
            }
        });
        match met? {
            Fault::Status(status) => {
                let status = StatusCode::from_u16(status).expect("a status");
                Some((status, "the double was told to").into_response())
            }
            Fault::Silent => std::future::pending().await,
            Fault::Says(body) => Some(body.into_response()),
            Fault::Closed => Some(broken(None).await),
            Fault::Cut => Some(broken(Some(BEGUN)).await),
            Fault::Redirect(to) => Some(Redirect::temporary(to).into_response()),
        }
    }
}
