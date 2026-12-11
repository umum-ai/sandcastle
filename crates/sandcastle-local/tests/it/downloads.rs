//! The download of an `IaC` binary from its publisher, on the real client
//! over HTTP ([`HttpFetch`]): in a run a read asked again (`docs/builds.md`,
//! "The reads of a run"), outside one a single request.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    time::Duration,
};

use sandcastle_core::{
    again::{SILENCE, reading},
    binaries::{self, Binaries, FETCH_BOUND, Got, Resolved},
    bundles::IacBinary,
    clock::{Clock, ManualClock},
};
use sandcastle_local::adapters::HttpFetch;

use crate::scripted::{Says, Server, no_credential_is_shown};

const VERSION: &str = "1.12.0";
const EXE: &[u8] = b"#!/bin/sh\necho tofu 1.12.0\n";

/// The release's archive, its executable `exe`.
fn archive(exe: &[u8]) -> Vec<u8> {
    binaries::zip(&[("LICENSE", b"MPL"), ("tofu", exe)])
}

/// The answer with a `SHA256SUMS` that lists `archive`.
fn sums(archive: &[u8]) -> Says {
    let text = format!(
        "{}  tofu_1.12.0_linux_amd64.zip\n",
        binaries::sha256(archive)
    );
    Says::Whole(200, text.into_bytes())
}

/// The path of the `SHA256SUMS` and of the archive.
fn paths() -> [String; 2] {
    let (url, sums, _) = binaries::urls("tofu", "", VERSION, "linux_amd64");
    [sums, url]
}

/// The binary [`EXE`] a bundle recorded, downloaded from the publisher at
/// `base` and kept under `data`.
async fn download(base: &str, data: &Path, clock: Arc<dyn Clock>) -> anyhow::Result<Resolved> {
    let binaries = Binaries {
        dir: data.into(),
        source: base.into(),
        terraform_source: base.into(),
        platform: "linux_amd64".into(),
        shipped: None,
        fetch: Arc::new(HttpFetch::new().unwrap()),
        clock,
    };
    let iac = IacBinary {
        binary: "tofu".into(),
        version: VERSION.into(),
        checksum: binaries::sha256(EXE),
    };
    binaries.exact("d1", &iac).await
}

/// A clock for where the run's own counts, or none does.
fn still() -> Arc<ManualClock> {
    Arc::new(ManualClock::new(Duration::ZERO))
}

/// `data` holds the verified executable alone, and `got` is it.
fn is_kept(got: &Resolved, data: &Path) {
    assert!(matches!(got.got, Got::Downloaded { .. }));
    assert_eq!(std::fs::read(&got.path).unwrap(), EXE);
    assert_eq!(kept(data), std::slice::from_ref(&got.path));
}

/// Every file kept under `data`.
fn kept(data: &Path) -> Vec<PathBuf> {
    let dir = data.join("tofu").join(VERSION);
    let files = std::fs::read_dir(dir).into_iter().flatten();
    files.map(|f| f.unwrap().path()).collect()
}

#[tokio::test]
async fn each_kind_of_fault_of_the_sums_and_of_the_archive_is_asked_again_and_ends_verified() {
    let cut = |whole: Vec<u8>| Says::Cut(whole[..whole.len() - 1].to_vec());
    let faults: [fn() -> Option<Says>; 5] = [
        || Some(Says::Whole(503, b"unavailable".to_vec())),
        || Some(Says::Whole(429, Vec::new())),
        || Some(Says::Closed),
        || Some(Says::Silent),
        || None,
    ];
    for fault in faults {
        for at in 0..2 {
            let (whole, mut asked) = (archive(EXE), paths().to_vec());
            let mut script = vec![sums(&whole), Says::Whole(200, whole.clone())];
            // the broken archive is another, which must not be kept
            let fault = fault().unwrap_or_else(|| cut(archive(b"the broken one")));
            let met = format!("{fault:?}");
            script.insert(at, fault);
            asked.insert(at, asked[at].clone());
            let s = Server::new(script);
            let data = tempfile::tempdir().unwrap();
            let got = s.run(download(&s.base, data.path(), still())).await;
            is_kept(&got.unwrap_or_else(|e| panic!("{met}: {e:#}")), data.path());
            assert_eq!(*s.asked.lock().unwrap(), asked, "{met}");
        }
    }
}

/// Its pieces come 19 s apart, for longer than a fetch outside a run may
/// take.
#[tokio::test]
async fn an_archive_that_keeps_coming_past_two_minutes_completes_asked_once() {
    let whole = archive(EXE);
    let (give, pieces) = mpsc::channel();
    let s = Server::new(vec![sums(&whole), Says::Pieces(whole.len(), pieces)]);
    let (clock, data) = (still(), tempfile::tempdir().unwrap());
    let run = reading(clock.clone(), download(&s.base, data.path(), clock.clone()));
    let drive = async {
        s.hung.notified().await;
        for piece in whole.chunks(whole.len().div_ceil(8)) {
            clock.until_limited_anew(SILENCE).await;
            clock.advance(Duration::from_secs(19));
            give.send(piece.to_vec()).unwrap();
        }
    };
    let (got, ()) = tokio::join!(run, drive);
    is_kept(&got.unwrap(), data.path());
    assert!(clock.now() > FETCH_BOUND, "{:?}", clock.now());
    assert_eq!(*s.asked.lock().unwrap(), paths());
}

#[tokio::test]
async fn a_download_that_cannot_be_the_release_fails_at_once_and_nothing_is_kept() {
    let (whole, other) = (archive(EXE), archive(b"another build"));
    for (script, said) in [
        (
            vec![sums(&whole), Says::Whole(200, other.clone())],
            "its release publishes",
        ),
        (
            vec![Says::Whole(200, b"nothing of it\n".to_vec())],
            "lists no SHA-256 of tofu_1.12.0_linux_amd64.zip",
        ),
        (
            vec![sums(&other), Says::Whole(200, other)],
            "the bundle d1 runs tofu 1.12.0 whose executable has the SHA-256",
        ),
        (vec![Says::Whole(404, Vec::new())], "answered 404"),
        (
            vec![sums(&whole), Says::Whole(404, Vec::new())],
            "answered 404",
        ),
    ] {
        let (asked, s) = (script.len(), Server::new(script));
        let data = tempfile::tempdir().unwrap();
        let e = s.run(download(&s.base, data.path(), still())).await;
        let e = format!("{:#}", e.unwrap_err());
        assert!(e.contains(said), "{e}");
        assert_eq!((s.asked(), kept(data.path())), (asked, vec![]), "{said}");
    }
}

#[tokio::test]
async fn the_downloads_error_shows_no_address_it_was_redirected_to_nor_its_token() {
    let get = |base: String| async move {
        let data = tempfile::tempdir().unwrap();
        download(&base, data.path(), still()).await
    };
    no_credential_is_shown(Vec::new, get).await;
    no_credential_is_shown(|| vec![sums(&archive(EXE))], get).await;
}

/// `sandcastle import`'s, which is in no run.
#[tokio::test]
async fn outside_a_run_a_download_is_one_request_bounded_at_120_seconds() {
    let [sums, _] = paths();
    let data = tempfile::tempdir().unwrap();
    let s = Server::new(vec![Says::Whole(503, Vec::new()), Says::Silent]);
    let e = download(&s.base, data.path(), still()).await.unwrap_err();
    let said = format!(
        "tofu 1.12.0: downloading {}{sums} failed: answered 503 Service Unavailable",
        s.base
    );
    assert_eq!((format!("{e:#}"), s.asked()), (said, 1));
    let clock = still();
    let silent = download(&s.base, data.path(), clock.clone());
    let drive = async {
        s.hung.notified().await;
        clock.until_sleeping_for(FETCH_BOUND).await;
        clock.advance(FETCH_BOUND);
    };
    let (end, ()) = tokio::join!(silent, drive);
    let said = format!("tofu 1.12.0: {}{sums} did not answer within 120s", s.base);
    assert_eq!((format!("{:#}", end.unwrap_err()), s.asked()), (said, 2));
}
