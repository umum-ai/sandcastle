//! The reads a staging's run asks again (`docs/builds.md`, "The reads of a
//! run"), on the real client over HTTP: the kinds of a fault that may pass,
//! a body cut short, an archive that comes slowly, and what settles at once.

use std::{
    collections::VecDeque,
    io::{Read as _, Write as _},
    net::{TcpListener, TcpStream},
    path::Path,
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

use async_trait::async_trait;
use sandcastle_core::{
    again::{SILENCE, reading},
    clock::{Clock, ManualClock},
    providers::{GitHub, Passing},
};
use sandcastle_github::HttpGitHub;
use tokio::sync::{Notify, watch};

const REPO: &str = "demo/hello";
const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

/// What the server does with one request.
#[derive(Debug)]
enum Says {
    /// Answers with this status and body.
    Whole(u16, Vec<u8>),
    /// Begins a 200 with this much of a longer body, and closes.
    Cut(Vec<u8>),
    /// Closes with no answer.
    Closed,
    /// Says nothing until the client is gone.
    Silent,
    /// Begins a 200 of so many bytes, and sends each piece the test gives;
    /// nothing after the last.
    Pieces(usize, mpsc::Receiver<Vec<u8>>),
}

/// A server on a loopback port that does what its script says, one entry a
/// request.
struct Server {
    github: HttpGitHub,
    /// The path of each request.
    asked: Arc<Mutex<Vec<String>>>,
    /// Told of each request met by [`Says::Silent`].
    hung: Arc<Notify>,
}

impl Server {
    fn new(script: Vec<Says>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let github = HttpGitHub::new(&format!("http://{}", listener.local_addr().unwrap()));
        let (asked, hung) = (Arc::<Mutex<Vec<_>>>::default(), Arc::<Notify>::default());
        let (seen, told) = (asked.clone(), hung.clone());
        std::thread::spawn(move || {
            let mut script = VecDeque::from(script);
            while let (Some(says), Ok((stream, _))) = (script.pop_front(), listener.accept()) {
                seen.lock().unwrap().push(path_of(&stream));
                answer(stream, says, &told);
            }
        });
        Self {
            github,
            asked,
            hung,
        }
    }

    fn asked(&self) -> usize {
        self.asked.lock().unwrap().len()
    }

    /// `read` inside a staging's run, to its end: the clock moves a second
    /// on whenever the run sleeps, and 20 when the server went silent.
    async fn run<T>(&self, read: impl Future<Output = T>) -> T {
        let clock = Arc::new(ManualClock::new(Duration::ZERO));
        let mut read = std::pin::pin!(reading(clock.clone(), read));
        loop {
            tokio::select! {
                biased;
                end = &mut read => return end,
                () = self.hung.notified() => {
                    clock.until_limited().await;
                    clock.advance(SILENCE);
                }
                () = clock.until_sleeping(1) => clock.advance(Duration::from_secs(1)),
            }
        }
    }
}

/// Reads the request of `stream` to the end of its head: its path.
fn path_of(mut stream: &TcpStream) -> String {
    let (mut head, mut byte) = (Vec::new(), [0]);
    while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap_or(0) > 0 {
        head.push(byte[0]);
    }
    let head = String::from_utf8(head).unwrap();
    head.split(' ').nth(1).unwrap_or_default().to_owned()
}

fn answer(mut stream: TcpStream, says: Says, hung: &Notify) {
    let begin = |mut stream: &TcpStream, status: u16, length: usize| {
        let head = format!("HTTP/1.1 {status} .\r\nconnection: close\r\ncontent-length: {length}");
        stream.write_all(format!("{head}\r\n\r\n").as_bytes())
    };
    // a write to a client that is gone fails: the test sees what it asked
    let _ = match says {
        Says::Whole(status, body) => {
            begin(&stream, status, body.len()).and_then(|()| stream.write_all(&body))
        }
        Says::Cut(body) => {
            begin(&stream, 200, body.len() + 1).and_then(|()| stream.write_all(&body))
        }
        Says::Closed => Ok(()),
        Says::Silent => {
            hung.notify_one();
            stream.read(&mut [0]).map(drop)
        }
        Says::Pieces(length, pieces) => {
            let began = begin(&stream, 200, length);
            began.and_then(|()| pieces.iter().try_for_each(|piece| stream.write_all(&piece)))
        }
    };
}

/// A GitHub tarball whose one file `greeting.txt` says `text`.
fn archive(text: &str) -> Vec<u8> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut tar = tar::Builder::new(gz);
    let mut header = tar::Header::new_gnu();
    header.set_size(text.len() as u64);
    header.set_mode(0o644);
    let name = "demo-hello-0123456/greeting.txt";
    tar.append_data(&mut header, name, text.as_bytes()).unwrap();
    tar.into_inner().unwrap().finish().unwrap()
}

/// What `dest` holds: each file's name and text.
fn files(dest: &Path) -> Vec<(String, String)> {
    let files = std::fs::read_dir(dest).unwrap().map(|f| f.unwrap().path());
    files
        .map(|f| {
            let name = f.file_name().unwrap().to_str().unwrap().to_owned();
            (name, std::fs::read_to_string(&f).unwrap())
        })
        .collect()
}

fn greeting(text: &str) -> Vec<(String, String)> {
    vec![("greeting.txt".into(), text.into())]
}

#[tokio::test]
async fn an_archive_is_asked_again_after_each_kind_of_fault_and_none_of_the_broken_one_is_kept() {
    let mut cut = archive("the broken one");
    cut.truncate(cut.len() - 1);
    for fault in [
        Says::Whole(503, b"unavailable".to_vec()),
        Says::Whole(429, Vec::new()),
        Says::Closed,
        Says::Silent,
        Says::Cut(cut),
    ] {
        let met = format!("{fault:?}");
        let s = Server::new(vec![fault, Says::Whole(200, archive("hello"))]);
        let dest = tempfile::tempdir().unwrap();
        let end = s.run(s.github.fetch(REPO, SHA, dest.path())).await;
        end.unwrap_or_else(|e| panic!("{met}: {e:#}"));
        assert_eq!(files(dest.path()), greeting("hello"), "{met}");
        let asked = s.asked.lock().unwrap().clone();
        let path = format!("/repos/{REPO}/tarball/{SHA}");
        assert_eq!(asked, [path.clone(), path], "{met}");
    }
}

#[tokio::test]
async fn the_default_branch_and_a_commits_lookup_are_asked_again_after_a_fault() {
    let fault = || Says::Whole(503, Vec::new());
    let main = Says::Whole(200, br#"{"default_branch": "main"}"#.to_vec());
    let s = Server::new(vec![fault(), main]);
    assert_eq!(s.run(s.github.default_branch(REPO)).await.unwrap(), "main");
    let commit = Says::Whole(200, format!(r#"{{"sha": "{SHA}"}}"#).into_bytes());
    let s = Server::new(vec![fault(), commit]);
    let found = s.run(s.github.resolve(REPO, SHA)).await.unwrap();
    assert_eq!((found.as_deref(), s.asked()), (Some(SHA), 2));
}

/// A client with an execution's token: a refusal of it is remembered, so
/// that the execution ends as a crash.
#[tokio::test]
async fn an_answer_that_settles_is_asked_once_and_a_refused_token_is_remembered() {
    for (status, refused) in [(404, false), (401, true), (403, true)] {
        let mut s = Server::new(vec![Says::Whole(status, Vec::new())]);
        s.github = s.github.with_token(Some("t".into()), vec![REPO.into()]);
        let dest = tempfile::tempdir().unwrap();
        let end = s.run(s.github.fetch(REPO, SHA, dest.path())).await;
        let e = format!("{:#}", end.unwrap_err());
        assert!(e.contains(&status.to_string()), "{e}");
        assert_eq!((s.asked(), s.github.refused()), (1, refused), "{status}");
    }
}

#[tokio::test]
async fn outside_a_run_each_read_is_one_request() {
    let faults = [(); 3].map(|()| Says::Whole(503, Vec::new()));
    let s = Server::new(faults.into());
    let dest = tempfile::tempdir().unwrap();
    let ends = [
        s.github.default_branch(REPO).await.map(drop),
        s.github.resolve(REPO, SHA).await.map(drop),
        s.github.fetch(REPO, SHA, dest.path()).await,
    ];
    for end in ends {
        assert!(end.unwrap_err().is::<Passing>());
    }
    assert_eq!(s.asked(), 3);
}

/// A test's clock that counts the limits begun: one for the beginning of an
/// answer and one for each piece of its body.
struct Limits(ManualClock, watch::Sender<usize>);

#[async_trait]
impl Clock for Limits {
    fn now(&self) -> Duration {
        self.0.now()
    }

    async fn sleep(&self, duration: Duration) {
        self.0.sleep(duration).await;
    }

    async fn limit(&self, duration: Duration) {
        self.1.send_modify(|n| *n += 1);
        self.0.limit(duration).await;
    }
}

/// An archive whose pieces come 19 s apart for 228 s is asked once; one
/// that stops then is dropped 20 s after its last piece and asked anew,
/// though three minutes are gone since it was first asked.
#[tokio::test]
async fn a_slow_archive_comes_whole_and_one_that_stalls_is_asked_anew() {
    for stalls in [false, true] {
        let body = archive("slow");
        let (give, pieces) = mpsc::channel();
        let slow = Says::Pieces(body.len(), pieces);
        let s = Server::new(vec![slow, Says::Whole(200, archive("anew"))]);
        let clock = Arc::new(Limits(
            ManualClock::new(Duration::ZERO),
            watch::Sender::new(0),
        ));
        let dest = tempfile::tempdir().unwrap();
        let fetch = reading(clock.clone(), s.github.fetch(REPO, SHA, dest.path()));
        let drive = async {
            let mut limits = clock.1.subscribe();
            let pieces: Vec<_> = body.chunks(body.len().div_ceil(13)).collect();
            assert_eq!(pieces.len(), 13);
            // the limit of the answer's beginning, then that of each piece
            for (i, piece) in pieces[usize::from(stalls)..].iter().enumerate() {
                limits.wait_for(|n| *n >= i + 2).await.unwrap();
                clock.0.until_limited().await;
                clock.0.advance(Duration::from_secs(19));
                give.send(piece.to_vec()).unwrap();
            }
            if stalls {
                limits.wait_for(|n| *n >= 14).await.unwrap();
                clock.0.until_limited().await;
                clock.0.advance(Duration::from_secs(19));
                tokio::task::yield_now().await;
                assert_eq!(s.asked(), 1, "dropped early");
                clock.0.advance(Duration::from_secs(1));
                clock.0.until_sleeping(1).await;
                // the client is gone: the server takes its next request
                drop(give);
                clock.0.advance(Duration::from_secs(5));
            }
        };
        let (end, ()) = tokio::join!(fetch, drive);
        end.unwrap();
        let (text, asked) = if stalls { ("anew", 2) } else { ("slow", 1) };
        assert_eq!((files(dest.path()), s.asked()), (greeting(text), asked));
        assert!(clock.now() > Duration::from_mins(3));
    }
}
