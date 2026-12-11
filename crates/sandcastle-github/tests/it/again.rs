//! The reads a staging's run asks again (`docs/builds.md`, "The reads of a
//! run"), on the real client over HTTP: the kinds of a fault that may pass,
//! a body cut short, an archive that comes slowly, and what settles at once.

use std::{
    path::Path,
    sync::{Arc, mpsc},
    time::Duration,
};

use async_trait::async_trait;
use sandcastle_core::{
    again::reading,
    clock::{Clock, ManualClock},
    providers::{GitHub, Passing},
};
use sandcastle_github::HttpGitHub;
use tokio::sync::watch;

use crate::scripted::{Says, Server, no_credential_is_shown};

const REPO: &str = "demo/hello";
const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

fn github(s: &Server) -> HttpGitHub {
    HttpGitHub::new(&s.base)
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
        let end = s.run(github(&s).fetch(REPO, SHA, dest.path())).await;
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
    assert_eq!(
        s.run(github(&s).default_branch(REPO)).await.unwrap(),
        "main"
    );
    let commit = Says::Whole(200, format!(r#"{{"sha": "{SHA}"}}"#).into_bytes());
    let s = Server::new(vec![fault(), commit]);
    let found = s.run(github(&s).resolve(REPO, SHA)).await.unwrap();
    assert_eq!((found.as_deref(), s.asked()), (Some(SHA), 2));
}

/// A client with an execution's token: a refusal of it is remembered, so
/// that the execution ends as a crash.
#[tokio::test]
async fn an_answer_that_settles_is_asked_once_and_a_refused_token_is_remembered() {
    for (status, refused) in [(404, false), (401, true), (403, true)] {
        let s = Server::new(vec![Says::Whole(status, Vec::new())]);
        let github = github(&s).with_token(Some("t".into()), vec![REPO.into()]);
        let dest = tempfile::tempdir().unwrap();
        let end = s.run(github.fetch(REPO, SHA, dest.path())).await;
        let e = format!("{:#}", end.unwrap_err());
        assert!(e.contains(&status.to_string()), "{e}");
        assert_eq!((s.asked(), github.refused()), (1, refused), "{status}");
    }
}

#[tokio::test]
async fn outside_a_run_each_read_is_one_request() {
    let faults = [(); 3].map(|()| Says::Whole(503, Vec::new()));
    let s = Server::new(faults.into());
    let dest = tempfile::tempdir().unwrap();
    let ends = [
        github(&s).default_branch(REPO).await.map(drop),
        github(&s).resolve(REPO, SHA).await.map(drop),
        github(&s).fetch(REPO, SHA, dest.path()).await,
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
        let github = github(&s);
        let fetch = reading(clock.clone(), github.fetch(REPO, SHA, dest.path()));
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

#[tokio::test]
async fn the_archives_error_shows_no_address_it_was_redirected_to_nor_its_token() {
    no_credential_is_shown(Vec::new, |base| async move {
        let dest = tempfile::tempdir().unwrap();
        HttpGitHub::new(&base).fetch(REPO, SHA, dest.path()).await
    })
    .await;
}
