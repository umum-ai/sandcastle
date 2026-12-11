//! The Store on Cloud Storage keeps the shared contract against the double,
//! whose generations are nonsequential, its lists in pages.

use std::{sync::Arc, time::Duration};

use sandcastle_core::{
    clock::{Clock, ManualClock},
    store::{Store, StoreError},
};
use sandcastle_gcp::{
    credentials::Credentials,
    double::{
        Google,
        faults::{Asked, Fault},
    },
    storage::{GcsStore, SILENCE},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpSocket,
    sync::mpsc,
    task::JoinHandle,
};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_cloud_storage_store_keeps_the_contract() {
    let google = Arc::new(Google::default());
    google.page(2);
    let base = google.clone().serve().await;
    let clock = Arc::new(ManualClock::new(Duration::from_hours(1)));
    let credentials = Arc::new(Credentials::metadata(&base, clock));
    let store = GcsStore::new(&base, "store", credentials);
    sandcastle_core::store::contract(&store);
    assert_eq!(
        google.names("store"),
        ["journal/a", "journal/ab", "receipts/b"]
    );
    // the generations are Cloud Storage's, not a count
    assert!(store.get("journal/ab").unwrap().unwrap().generation > 1_000);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_without_a_valid_token_fails_naming_the_answer() {
    let google = Arc::new(Google::default());
    let base = google.clone().serve().await;
    let clock = Arc::new(ManualClock::new(Duration::ZERO));
    let store = GcsStore::new(&base, "store", Arc::new(Credentials::fixed("nope", clock)));
    let error = store.get("journal/a").unwrap_err().to_string();
    assert!(
        error.contains("401") && error.contains("Invalid Credentials"),
        "{error}"
    );
}

/// The Store in the bucket `store` of the API at `base`, and its clock.
fn at(base: &str) -> (Arc<GcsStore>, Arc<ManualClock>) {
    let clock = Arc::new(ManualClock::new(Duration::from_hours(1)));
    let credentials = Arc::new(Credentials::metadata(base, clock.clone()));
    (Arc::new(GcsStore::new(base, "store", credentials)), clock)
}

/// Moves the clock a second at a time until `put`, which nothing answers any
/// more, is cut, no sooner than [`SILENCE`] from now. Not at once: the call
/// may hear late that a last part of what it sent was taken.
async fn is_cut(clock: &ManualClock, mut put: JoinHandle<Result<u64, StoreError>>) {
    let began = clock.now();
    let end = loop {
        tokio::select! {
            biased;
            end = &mut put => break end.unwrap(),
            () = clock.until_limited() => clock.advance(Duration::from_secs(1)),
        }
    };
    let waited = clock.now().checked_sub(began).unwrap();
    assert!(waited >= SILENCE, "{waited:?}");
    let failed = end.unwrap_err().to_string();
    assert!(failed.starts_with("store: "), "{failed}");
    assert!(failed.ends_with("nothing moved for 60s"), "{failed}");
}

/// Each request of a call in turn never answered: the call fails once
/// [`SILENCE`] passed, as a Store that failed does.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_call_in_which_nothing_moves_for_a_minute_fails() {
    let google = Arc::new(Google::default());
    let (store, clock) = at(&google.clone().serve().await);
    for asked in [Asked::GoogleToken, Asked::Stage, Asked::Staged] {
        google.faults.meet(asked, Fault::Silent, 1);
        let put = tokio::spawn({
            let store = store.clone();
            async move { store.put("contexts/a", b"a", 0) }
        });
        google.faults.until(asked, 1).await;
        is_cut(&clock, put).await;
    }
}

/// Two pages of a listing, each 45 s and then, after a piece of its answer,
/// 45 s more in coming.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn an_answer_whose_pieces_and_pages_keep_coming_is_taken_whole() {
    const STEP: Duration = Duration::from_secs(45);
    let google = Arc::new(Google::default());
    google.page(1);
    for name in ["journal/a", "journal/b"] {
        google.put("store", name, b"", None);
    }
    let pages = [Asked::Names, Asked::Names].map(|page| google.faults.slowly(page));
    let (store, clock) = at(&google.clone().serve().await);
    let listed = tokio::spawn(async move { store.list("journal/") });
    for (n, page) in pages.into_iter().enumerate() {
        google.faults.until(Asked::Names, n + 1).await;
        clock.until_limited_anew(SILENCE).await;
        clock.advance(STEP);
        page.send(()).unwrap();
        clock.until_limited_anew(SILENCE).await;
        clock.advance(STEP);
    }
    assert_eq!(listed.await.unwrap().unwrap(), ["journal/a", "journal/b"]);
}

/// A server that takes the body of an upload as the test lets it, far more
/// at a time than the connection holds on its way: 45 s between two reads,
/// in sum over two minutes, cut nothing; 60 s without one do.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn an_upload_is_cut_only_when_no_part_of_it_is_taken_for_a_minute() {
    const READ: usize = 16 << 20;
    // a buffer of a fixed size: the kernel's own may grow to hold two reads
    let socket = TcpSocket::new_v4().unwrap();
    socket.set_recv_buffer_size(64 << 10).unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let listener = socket.listen(1).unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (take, mut takes) = mpsc::channel::<()>(1);
    let (tell, mut progress) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        loop {
            let (connection, _) = listener.accept().await.unwrap();
            let mut connection = BufReader::new(connection);
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                head.push(connection.read_u8().await.unwrap());
            }
            tell.send(String::from_utf8(head).unwrap().to_lowercase())
                .unwrap();
            let mut part = vec![0; READ];
            for _ in 0..4 {
                takes.recv().await.unwrap();
                connection.read_exact(&mut part).await.unwrap();
                tell.send(String::new()).unwrap();
            }
            let answer = b"HTTP/1.1 200 OK\r\ncontent-length: 18\r\nconnection: close\r\n\r\n{\"generation\":\"7\"}";
            connection.write_all(answer).await.unwrap();
        }
    });
    let clock = Arc::new(ManualClock::new(Duration::ZERO));
    let credentials = Arc::new(Credentials::fixed("token", clock.clone()));
    let store = Arc::new(GcsStore::new(&base, "source", credentials));
    for reads in [4, 1] {
        let store = store.clone();
        let put = tokio::spawn(async move { store.put("contexts/a", &vec![0; 4 * READ], 0) });
        let head = progress.recv().await.unwrap();
        let length = format!("content-length: {}\r\n", 4 * READ);
        assert!(head.contains(&length), "{head}");
        for _ in 0..reads {
            clock.until_limited_anew(SILENCE).await;
            clock.advance(Duration::from_secs(45));
            take.send(()).await.unwrap();
            progress.recv().await.unwrap();
        }
        if reads == 1 {
            clock.until_limited_anew(SILENCE).await;
            is_cut(&clock, put).await;
        } else {
            assert_eq!(put.await.unwrap().unwrap(), 7);
        }
    }
}
