//! An HTTP server that answers as a test scripts it, for the real clients:
//! GitHub's here, and the release sources' in `sandcastle-local`'s tests,
//! which include this file. And what holds for both: an error shows nothing
//! of the address a redirect led to.

use std::{
    collections::VecDeque,
    io::{Read as _, Write as _},
    net::{TcpListener, TcpStream},
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

use sandcastle_core::{
    again::{SILENCE, reading},
    clock::ManualClock,
};
use tokio::sync::Notify;

/// An address a service redirects a download to, with a temporary token.
const SIGNED: &str = "/elsewhere?token=AKTHETEMPORARYONE";

/// What the server does with one request.
#[derive(Debug)]
pub enum Says {
    /// Answers with this status and body.
    Whole(u16, Vec<u8>),
    /// Redirects to [`SIGNED`].
    Moved,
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
pub struct Server {
    pub base: String,
    /// The path of each request.
    pub asked: Arc<Mutex<Vec<String>>>,
    /// Told of each request met by [`Says::Silent`] or [`Says::Pieces`].
    pub hung: Arc<Notify>,
}

impl Server {
    pub fn new(script: Vec<Says>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (asked, hung) = (Arc::<Mutex<Vec<_>>>::default(), Arc::<Notify>::default());
        let (seen, told) = (asked.clone(), hung.clone());
        std::thread::spawn(move || {
            let mut script = VecDeque::from(script);
            while let (Some(says), Ok((stream, _))) = (script.pop_front(), listener.accept()) {
                seen.lock().unwrap().push(path_of(&stream));
                answer(stream, says, &told);
            }
        });
        Self { base, asked, hung }
    }

    pub fn asked(&self) -> usize {
        self.asked.lock().unwrap().len()
    }

    /// `read` inside a staging's run, to its end: the clock moves a second
    /// on whenever the run sleeps, and 20 when the server went silent.
    pub async fn run<T>(&self, read: impl Future<Output = T>) -> T {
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
        Says::Moved => {
            let head = "HTTP/1.1 302 .\r\nconnection: close\r\ncontent-length: 0\r\nlocation: ";
            stream.write_all(format!("{head}{SIGNED}\r\n\r\n").as_bytes())
        }
        Says::Closed => Ok(()),
        Says::Silent => {
            hung.notify_one();
            stream.read(&mut [0]).map(drop)
        }
        Says::Pieces(length, pieces) => {
            hung.notify_one();
            let head = begin(&stream, 200, length);
            head.and_then(|()| pieces.iter().try_for_each(|piece| stream.write_all(&piece)))
        }
    };
}

/// What the server does with the next requests, made anew for each error.
type Answers<'a> = &'a (dyn Fn() -> Vec<Says> + Sync);

/// The error of `download`, a read of one file of the server at the base it
/// is given, which answers it with a redirect to [`SIGNED`] after `before`:
/// it says what happened there, and neither it nor a cause of it shows that
/// address. Answers that break off and a 503 are asked again until the
/// repeats are used up; a whole 403 is asked once, and so are redirects
/// without end.
pub async fn no_credential_is_shown<T: Send, D: Future<Output = anyhow::Result<T>> + Send>(
    before: impl Fn() -> Vec<Says> + Send + Sync,
    download: impl Fn(String) -> D + Send + Sync,
) {
    let quoted = || format!("no such object: {SIGNED}").into_bytes();
    let there: [(Answers<'_>, usize, &str); 5] = [
        (&|| vec![Says::Closed], 6, "error sending request"),
        (
            &|| vec![Says::Cut(quoted())],
            6,
            "error decoding response body",
        ),
        (&|| vec![Says::Whole(503, quoted())], 6, "answered 503"),
        (&|| vec![Says::Whole(403, quoted())], 1, "403"),
        // the client follows ten
        (
            &|| [(); 10].map(|()| Says::Moved).into(),
            1,
            "too many redirects",
        ),
    ];
    for (answers, times, said) in there {
        let mut script = before();
        for _ in 0..times {
            script.push(Says::Moved);
            script.extend(answers());
        }
        let (requests, s) = (script.len(), Server::new(script));
        let Err(e) = s.run(download(s.base.clone())).await else {
            panic!("{said}: no error")
        };
        let shown = format!("{e:#}");
        assert!(shown.contains(said), "{shown}");
        let used_up = format!("asked {times} times, the last time: ");
        assert_eq!(shown.contains(&used_up), times > 1, "{shown}");
        assert_eq!(s.asked(), requests, "{said}");
        let causes = e.chain().map(|c| format!("{c} {c:?}"));
        for text in causes.chain([shown, format!("{e:?}")]) {
            for secret in ["AKTHETEMPORARYONE", "elsewhere"] {
                assert!(!text.contains(secret), "{text}");
            }
        }
    }
}
