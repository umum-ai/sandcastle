//! The download of an asset bundle in a staging's run, seen at the server:
//! never cut while its pieces keep coming, dropped once they stop, and asked
//! anew, its time counted from that fault.

use std::{sync::Arc, time::Duration};

use async_trait::async_trait;
use axum::{
    Router,
    body::{Body, Bytes},
    extract::State,
    response::Response,
    routing::get,
};
use http_body_util::channel::{Channel, Sender};
use sandcastle_core::{
    again::{self, SILENCE},
    assets,
    clock::{Clock, ManualClock},
    providers::Registry as _,
};
use sandcastle_gcp::{
    Endpoints,
    assets::{ArtifactAssets, Tokens},
    credentials::Credentials,
    double::Google,
};
use tokio::{
    sync::{mpsc, watch},
    task::JoinHandle,
};

const BUNDLE: &str = "europe-west1-docker.pkg.dev/p/images/assets-demo-1:a1";

/// Pieces a second less than [`SILENCE`] apart, so many that they take
/// longer than the three minutes of a read's repeats.
const PIECES: usize = 12;

/// The test's clock, which tells each wait for a request's next piece.
struct Waits {
    clock: ManualClock,
    begun: watch::Sender<usize>,
}

#[async_trait]
impl Clock for Waits {
    fn now(&self) -> Duration {
        self.clock.now()
    }

    async fn sleep(&self, duration: Duration) {
        self.clock.sleep(duration).await;
    }

    async fn limit(&self, duration: Duration) {
        self.begun.send_modify(|n| *n += 1);
        self.clock.limit(duration).await;
    }
}

/// The body of one answer, fed by the test.
type Feed = Sender<Bytes, &'static str>;

/// A request of the bundle's blob: its answer's body, and the waits begun
/// with the one for that answer, the last before its first piece's.
type Asked = (Feed, usize);

#[derive(Clone)]
struct Blob {
    clock: Arc<Waits>,
    asked: mpsc::UnboundedSender<Asked>,
}

struct World {
    clock: Arc<Waits>,
    asked: mpsc::UnboundedReceiver<Asked>,
    layer: Bytes,
    pull: JoinHandle<anyhow::Result<Vec<u8>>>,
}

/// Answers once the request is waited for: no wait of it begins unseen.
async fn blob(State(blob): State<Blob>) -> Response {
    blob.clock.clock.until_limited().await;
    let begun = *blob.clock.begun.borrow();
    let (feed, body) = Channel::new(1);
    blob.asked.send((feed, begun)).unwrap();
    Response::new(Body::new(body))
}

impl World {
    /// The bundle's pull in a staging's run, its blob fed by the test.
    async fn new() -> Self {
        let google = Arc::new(Google::default());
        let made = assets::artifact(b"the files of the bundle, packed".to_vec());
        let blobs = vec![(made.layer_digest, made.layer.clone())];
        let pulled = google.artifacts.publish(BUNDLE, made.manifest, blobs);
        let clock = Arc::new(Waits {
            clock: ManualClock::new(Duration::from_hours(1)),
            begun: watch::Sender::new(0),
        });
        let (tell, asked) = mpsc::unbounded_channel();
        let state = Blob {
            clock: clock.clone(),
            asked: tell,
        };
        let path = "/{host}/v2/{project}/{repository}/{package}/blobs/{digest}";
        let router = Router::new().route(path, get(blob)).with_state(state);
        let router = router.fallback_service(google.router());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await });
        let apis = Endpoints::all(&base);
        let registry = ArtifactAssets {
            base: apis.artifacts,
            docker: apis.docker,
            images: "europe-west1-docker.pkg.dev/p/images".into(),
            credentials: Arc::new(Credentials::metadata(&base, clock.clone())),
            clock: clock.clone(),
            tokens: Tokens::default(),
        };
        // as the core repeats the registry's own calls
        let run = again::reading(clock.clone(), async move {
            again::download("pulling it", || registry.pull("demo-1", &pulled)).await
        });
        Self {
            clock,
            asked,
            layer: made.layer.into(),
            pull: tokio::spawn(run),
        }
    }

    /// The body of the blob's next answer, once the download waits for its
    /// first piece.
    async fn asked(&mut self) -> Feed {
        let (feed, begun) = self.asked.recv().await.unwrap();
        self.waits_past(begun).await;
        feed
    }

    /// Sends `piece`, the one the download waits for, and returns once it
    /// waits for the next.
    async fn send(&self, feed: &mut Feed, piece: Bytes) {
        let begun = *self.clock.begun.borrow();
        feed.send_data(piece).await.unwrap();
        self.waits_past(begun).await;
    }

    /// Returns once the download waits after more than `begun` waits. The
    /// clock moved while a piece is still on its way would count the wait
    /// for the next from a time the test does not know.
    async fn waits_past(&self, begun: usize) {
        let mut waits = self.clock.begun.subscribe();
        waits.wait_for(|n| *n > begun).await.unwrap();
        self.clock.clock.until_limited().await;
    }

    /// Feeds the bundle but its last byte for longer than three minutes:
    /// that byte.
    async fn slowly(&self, feed: &mut Feed) -> Bytes {
        let mut rest = self.layer.clone();
        let last = rest.split_off(rest.len() - 1);
        for n in 0..PIECES {
            let piece = if n + 1 == PIECES { rest.len() } else { 1 };
            if n > 0 {
                self.clock
                    .clock
                    .advance(SILENCE.checked_sub(Duration::from_secs(1)).unwrap());
            }
            self.send(feed, rest.split_to(piece)).await;
        }
        last
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_download_whose_pieces_keep_coming_is_never_cut() {
    let mut w = World::new().await;
    let began = w.clock.now();
    let mut feed = w.asked().await;
    let last = w.slowly(&mut feed).await;
    assert!(w.clock.now().checked_sub(began).unwrap() > Duration::from_mins(3));
    feed.send_data(last).await.unwrap();
    drop(feed);
    assert_eq!(w.pull.await.unwrap().unwrap(), w.layer);
    assert!(w.asked.try_recv().is_err(), "asked again");
}

/// It stalls after three minutes of pieces: dropped 20 s after the last,
/// it is asked anew 5 s later, though more than three minutes are gone; that
/// answer is cut short, and the bundle is what the third brings alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_download_that_stalls_or_breaks_off_is_asked_anew_and_nothing_of_it_is_kept() {
    let mut w = World::new().await;
    let mut feed = w.asked().await;
    w.slowly(&mut feed).await;
    let last = w.clock.now();
    w.clock.clock.advance(SILENCE);
    w.clock
        .clock
        .until_sleeping_for(Duration::from_secs(5))
        .await;
    w.clock.clock.advance(Duration::from_secs(5));
    let mut second = w.asked().await;
    assert_eq!(
        w.clock.now().checked_sub(last).unwrap(),
        SILENCE + Duration::from_secs(5)
    );

    w.send(&mut second, w.layer.slice(..3)).await;
    second.abort("broken off");
    w.clock
        .clock
        .until_sleeping_for(Duration::from_secs(10))
        .await;
    w.clock.clock.advance(Duration::from_secs(10));
    let mut third = w.asked().await;
    third.send_data(w.layer.clone()).await.unwrap();
    drop(third);
    assert_eq!(w.pull.await.unwrap().unwrap(), w.layer);
    // the first answer never ended, it only stalled
    drop(feed);
}
