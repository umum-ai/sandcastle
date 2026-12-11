//! The one request of the registry's double made to fail, and how it fails.

use axum::body::Body;
use http_body_util::channel::Channel;

use super::*;

/// How the request made to fail fails; either way it does nothing.
#[derive(Clone, Copy, Debug)]
pub(super) enum Fault {
    /// 500 `UNKNOWN`
    Error,
    /// this status
    Status(u16),
    /// the connection closed with no answer
    Silence,
    /// no answer, ever; the test is told by [`Double::hung`]
    Hang,
    /// 200 and the beginning of a body, then the connection closed
    Cut,
}

/// Which request fails, once.
pub(super) enum Trigger {
    /// the request of this index in the log
    Nth(usize),
    /// the next one of this method whose path contains this
    Matches(Method, &'static str),
}

/// The fault the request `method path`, which just came and is recorded,
/// meets, once, and who is told of one that hangs.
pub(super) fn meets(double: &Shared, method: &Method, path: &str) -> Option<(Fault, Arc<Notify>)> {
    let mut d = double.lock().unwrap();
    d.requests.push((method.to_string(), path.to_owned()));
    let last = d.requests.len() - 1;
    let met = d.fail.take_if(|(trigger, _)| match trigger {
        Trigger::Nth(n) => *n == last,
        Trigger::Matches(m, part) => m == method && path.contains(*part),
    });
    Some((met?.1, d.hung.clone()))
}

impl Fault {
    pub(super) async fn answer(self, hung: &Notify) -> Response {
        match self {
            Self::Error => error(StatusCode::INTERNAL_SERVER_ERROR, "UNKNOWN"),
            Self::Status(s) => error(StatusCode::from_u16(s).unwrap(), "UNKNOWN"),
            Self::Silence => no_answer(),
            Self::Hang => {
                hung.notify_one();
                std::future::pending().await
            }
            Self::Cut => cut().await,
        }
    }
}

/// Ends the connection's task with no answer, and prints nothing.
pub(super) fn no_answer() -> ! {
    std::panic::resume_unwind(Box::new("no answer"))
}

/// A 200 whose connection closes after the first piece of its body.
async fn cut() -> Response {
    let (mut pieces, body) = Channel::<Bytes, std::io::Error>::new(1);
    pieces.send_data(Bytes::from_static(b"{")).await.unwrap();
    tokio::spawn(async move {
        // taken only once the first piece was
        let _ = pieces.send_data(Bytes::new()).await;
        pieces.abort(std::io::Error::other("cut"));
    });
    Response::new(Body::new(body))
}
