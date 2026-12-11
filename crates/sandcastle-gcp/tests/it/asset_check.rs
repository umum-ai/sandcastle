//! The presence check of an asset bundle on Artifact Registry, over HTTP:
//! its three requests (the challenge, the token service, the digest), which
//! failure of each may pass, and that nothing is sent after one. The wire
//! is a server of bytes, so that a connection breaks at any point; the
//! process's own Google token is the metadata server's double's.

use std::{
    io::{Read as _, Write as _},
    net::{SocketAddr, TcpListener},
    sync::{Arc, Mutex},
    time::Duration,
};

use sandcastle_core::{
    clock::ManualClock,
    providers::{Passing, Registry as _},
    sweep,
};
use sandcastle_gcp::{
    Endpoints,
    assets::{ArtifactAssets, Tokens},
    credentials::Credentials,
    double::{
        Google,
        faults::{Asked, Fault},
    },
};

const IMAGES: &str = "europe-west1-docker.pkg.dev/p/images";
const DIGEST: &str = "sha256:1111111111111111111111111111111111111111111111111111111111111111";

/// The requests of one attempt, by their place in it.
const REQUESTS: [&str; 3] = [
    "GET /v2/",
    "GET /token?",
    "HEAD /v2/p/images/assets-demo-1/manifests/sha256:",
];

/// How the faulty request ends.
#[derive(Debug, Clone, Copy)]
enum Ends {
    Status(u16),
    /// The connection closed once the request was read.
    Closed,
    /// The answer begun and broken off.
    Cut,
    /// Nothing listens any more.
    Gone,
}

/// A socket bound to `at` that listens to nothing: a connection is refused,
/// and no other test's server can take the port.
fn deaf(at: SocketAddr) -> tokio::net::TcpSocket {
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.set_reuseaddr(true).unwrap();
    socket.bind(at).unwrap();
    socket
}

/// An address where nothing listens, kept until the test's process ends.
fn deaf_address() -> SocketAddr {
    let socket = deaf("127.0.0.1:0".parse().unwrap());
    let at = socket.local_addr().unwrap();
    std::mem::forget(socket);
    at
}

/// The usual answer to the `n`th request of an attempt, at `at`.
fn usual(n: usize, at: SocketAddr) -> String {
    let challenge = format!(
        "WWW-Authenticate: Bearer realm=\"http://{at}/token\",service=\"europe-west1-docker.pkg.dev\"\r\n"
    );
    let token = r#"{"token": "registry-token"}"#;
    match n {
        0 => answer(401, &challenge, "{}"),
        1 => answer(200, "", token),
        _ => answer(200, &format!("Docker-Content-Digest: {DIGEST}\r\n"), ""),
    }
}

fn answer(status: u16, headers: &str, body: &str) -> String {
    let length = body.len();
    format!(
        "HTTP/1.1 {status} Said\r\n{headers}Content-Length: {length}\r\nConnection: close\r\n\r\n{body}"
    )
}

/// The bytes the request `n`, which ends as `ends`, is answered with.
fn broken(n: usize, ends: Ends) -> String {
    match ends {
        // the words go with the answer to a GET alone
        Ends::Status(status) if n == 2 => answer(status, "", ""),
        Ends::Status(status) => answer(status, "", "the registry's words"),
        Ends::Closed | Ends::Gone => String::new(),
        Ends::Cut if n == 2 => "HTTP/1.1 200 OK\r\nDocker-Con".into(),
        Ends::Cut => answer(200, "", "half of it").replace("Length: 10", "Length: 100"),
    }
}

/// A server whose request `faulty` of an attempt ends as `ends`, the others
/// as usual: its address and the request lines that came.
fn wire(faulty: usize, ends: Ends) -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = listener.local_addr().unwrap();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    std::thread::spawn(move || {
        let mut listener = Some(listener);
        let mut held = None;
        for n in 0.. {
            if matches!(ends, Ends::Gone) && n == faulty {
                break;
            }
            let (mut stream, _) = listener.as_ref().unwrap().accept().unwrap();
            let (mut request, mut byte) = (Vec::new(), [0]);
            while !request.ends_with(b"\r\n\r\n") {
                if stream.read(&mut byte).unwrap() == 0 {
                    break;
                }
                request.push(byte[0]);
            }
            let request = String::from_utf8(request).unwrap();
            let line = request.lines().next().unwrap_or_default();
            seen.lock().unwrap().push(line.to_owned());
            if matches!(ends, Ends::Gone) && n + 1 == faulty {
                drop(listener.take());
                held = Some(deaf(at));
            }
            let bytes = if n == faulty {
                broken(n, ends)
            } else {
                usual(n, at)
            };
            stream.write_all(bytes.as_bytes()).unwrap();
        }
        // never listening again, its port kept
        let _held = held;
        std::thread::park();
    });
    (at, asked)
}

/// The adapter on the registry at `docker`, its Google token from `google`.
async fn adapter(docker: SocketAddr, google: &Arc<Google>) -> (ArtifactAssets, Arc<ManualClock>) {
    let base = google.clone().serve().await;
    let clock = Arc::new(ManualClock::new(Duration::from_hours(1)));
    let registry = ArtifactAssets {
        base: base.clone(),
        docker: format!("http://{docker}"),
        images: IMAGES.into(),
        credentials: Arc::new(Credentials::metadata(&base, clock.clone())),
        clock: clock.clone(),
        tokens: Tokens::default(),
    };
    (registry, clock)
}

/// The check's error when its request `faulty` ends as `ends`: the attempt
/// sent that request last, and the error names the bundle.
async fn failing(faulty: usize, ends: Ends) -> anyhow::Error {
    let (at, asked) = if matches!(ends, Ends::Gone) && faulty == 0 {
        (deaf_address(), Arc::default())
    } else {
        wire(faulty, ends)
    };
    let (registry, _) = adapter(at, &Arc::default()).await;
    let e = registry.contains("demo-1", DIGEST).await.unwrap_err();
    let sent = asked.lock().unwrap().clone();
    let reached = faulty + usize::from(!matches!(ends, Ends::Gone));
    assert_eq!(sent.len(), reached, "{faulty} {ends:?}: {sent:?}");
    for (line, request) in sent.iter().zip(REQUESTS) {
        assert!(line.starts_with(request), "{sent:?}");
    }
    let named = format!("checking {IMAGES}/assets-demo-1@{DIGEST} in Artifact Registry");
    assert!(format!("{e:#}").contains(&named), "{e:#}");
    e
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_that_ends_without_a_whole_answer_may_pass_at_each_of_the_three() {
    for faulty in 0..3 {
        for ends in [Ends::Closed, Ends::Cut, Ends::Gone] {
            let e = failing(faulty, ends).await;
            assert!(e.is::<Passing>(), "{faulty} {ends:?}: {e:#}");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_status_that_may_pass_is_told_from_a_refusal_at_each_of_the_three() {
    let passing = [408, 429, 500, 502, 503, 504].map(|s| (s, true));
    let refusals = [400, 401, 403, 404, 422].map(|s| (s, false));
    for faulty in 0..3 {
        for (status, may_pass) in passing.into_iter().chain(refusals) {
            if (faulty, status) == (2, 404) {
                continue; // an answer: the digest is not there
            }
            let e = failing(faulty, Ends::Status(status)).await;
            assert_eq!(e.is::<Passing>(), may_pass, "{faulty} {status}: {e:#}");
            let e = format!("{e:#}");
            assert!(e.contains(&status.to_string()), "{faulty}: {e}");
            let worded = faulty < 2 && (faulty, status) != (0, 401);
            assert_eq!(e.contains("the registry's words"), worded, "{e}");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_a_404_to_the_request_for_the_digest_is_its_absence() {
    let (at, asked) = wire(2, Ends::Status(404));
    let (registry, _) = adapter(at, &Arc::default()).await;
    assert!(!registry.contains("demo-1", DIGEST).await.unwrap());
    assert_eq!(asked.lock().unwrap().len(), 3);
    let (at, asked) = wire(usize::MAX, Ends::Closed);
    let (registry, _) = adapter(at, &Arc::default()).await;
    assert!(registry.contains("demo-1", DIGEST).await.unwrap());
    assert_eq!(asked.lock().unwrap().len(), 3);
}

/// An error of the Google token's own fetch settles the check; one that
/// hangs is the attempt's silence, and the next attempt fetches it again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_google_tokens_fetch_settles_the_check_when_it_fails_and_is_made_again_when_it_hangs() {
    let google: Arc<Google> = Arc::default();
    google
        .faults
        .meet(Asked::GoogleToken, Fault::Status(503), 1);
    let (at, asked) = wire(usize::MAX, Ends::Closed);
    let (registry, _) = adapter(at, &google).await;
    let e = registry.contains("demo-1", DIGEST).await.unwrap_err();
    assert!(!e.is::<Passing>(), "{e:#}");
    assert!(format!("{e:#}").contains("503"), "{e:#}");
    assert_eq!(asked.lock().unwrap().len(), 1);
    assert_eq!(google.faults.asked(), [Asked::GoogleToken]);

    // the whole attempt on the Google double, which holds no bundle
    let google: Arc<Google> = Arc::default();
    google.faults.meet(Asked::GoogleToken, Fault::Silent, 1);
    let base = google.clone().serve().await;
    let (mut registry, clock) = adapter(deaf_address(), &google).await;
    registry.docker = Endpoints::all(&base).docker;
    let attempt = sweep::answered(&*clock, registry.contains("demo-1", DIGEST));
    let (answer, ()) = tokio::join!(attempt, async {
        google.faults.until(Asked::GoogleToken, 1).await;
        clock.advance(sweep::REGISTRY_ANSWER);
    });
    assert!(answer.is_none(), "{answer:?}");
    assert!(!registry.contains("demo-1", DIGEST).await.unwrap());
    let again = [Asked::Challenge, Asked::GoogleToken];
    let rest = [Asked::RegistryToken, Asked::Digest];
    assert_eq!(
        google.faults.asked(),
        [&again[..], &again[..], &rest[..]].concat()
    );
}
