//! The real fetcher of client metadata documents against the fake GitHub's
//! handler, served inside the test process.

use std::io::Write;

use axum::{response::Redirect, routing::get};
use sandcastle_core::providers::{DOCUMENT_LIMIT, Documents};
use sandcastle_github::HttpDocuments;
use sandcastle_local::fake_github::{DEMO_DOCUMENT, Repos, WRONG_DOCUMENTS, router};

/// The fake GitHub, with a redirect to the demo document at `/moved.json`:
/// its base URL.
async fn fake() -> String {
    let repos = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../demo/repos");
    let app = router(Repos::load(&repos).unwrap())
        .route("/moved.json", get(|| async { Redirect::to(DEMO_DOCUMENT) }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

#[tokio::test]
async fn gives_the_body_of_a_200_and_refuses_any_other_answer_or_none() {
    let base = fake().await;
    let documents = HttpDocuments::default();
    let body = documents
        .fetch(&format!("{base}{DEMO_DOCUMENT}"))
        .await
        .unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(doc["client_id"], format!("{base}{DEMO_DOCUMENT}"));
    // the wrong ones are the product's to refuse, but for the too large one
    for (path, _) in WRONG_DOCUMENTS {
        let fetched = documents.fetch(&format!("{base}{path}")).await;
        assert_eq!(fetched.is_ok(), path != "/clients/too-large.json", "{path}");
    }
    for refused in ["/clients/none.json", "/moved.json"] {
        let e = documents
            .fetch(&format!("{base}{refused}"))
            .await
            .unwrap_err();
        assert!(format!("{e:#}").contains(&base), "{e:#}");
    }
    let gone = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let nowhere = format!("http://{}/client.json", gone.local_addr().unwrap());
    drop(gone);
    assert!(documents.fetch(&nowhere).await.is_err());
}

/// A chunked body with no `Content-Length` that passes the limit and never
/// ends is refused once it passes the limit.
#[tokio::test]
async fn a_chunked_body_is_refused_as_it_passes_the_limit_before_it_ends() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/client.json", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        let mut head = [0; 1024];
        let _ = std::io::Read::read(&mut conn, &mut head);
        let chunk = vec![b' '; 16 * 1024];
        let _ = conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n");
        for _ in 0..=DOCUMENT_LIMIT / chunk.len() {
            let _ = write!(conn, "{:x}\r\n", chunk.len());
            let _ = conn.write_all(&chunk);
            let _ = conn.write_all(b"\r\n");
        }
        // the body never ends: the connection stays open until the client drops it
        let _ = std::io::Read::read(&mut conn, &mut head);
    });
    let e = HttpDocuments::default().fetch(&url).await.unwrap_err();
    assert!(format!("{e:#}").contains("larger than"), "{e:#}");
}
