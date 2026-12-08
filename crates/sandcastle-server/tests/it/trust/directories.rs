//! What an approval records of each directory it approves, under `trust/`
//! (the app-only area): the commit approved and the digest of the
//! directory's own files, durable before the staging waiting goes on.

use super::*;

use axum::{body::Body, http::Request};
use common::{BASE, KEY, token_for};
use sandcastle_core::trust;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_approval_records_each_directory_under_trust_before_the_staging_goes_on() {
    let h = Harness::new();
    let commit = h.change_stack("infra-new");
    let id = approval(&waiting(&h, "aa").await).id;
    // the write that turns aa back to converging waits
    let release = h.store.hold(|key, _| key == "journal/aa");
    let token = token_for(KEY, APPROVER, BASE, 4_000_000_000);
    let request = Request::post(format!("/v1/approvals/{id}"))
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();
    let approve = tokio::spawn(common::send(h.router.clone(), request));
    h.store.entered.notified().await;
    let records = h.store.dump();
    for path in ["modules/web", "stack"] {
        let key = trust::dir_key("demo/infra", path);
        assert!(key.starts_with("trust/dirs/"), "{key}");
        let record: trust::DirApproved = serde_json::from_slice(&records[&key].value).unwrap();
        assert_eq!(
            (
                record.repo.as_str(),
                record.path.as_str(),
                record.commit.as_str()
            ),
            ("demo/infra", path, commit.as_str())
        );
        assert_eq!(
            (record.approval.as_str(), record.by.as_str()),
            (id.as_str(), APPROVER)
        );
        assert_eq!(record.digest.len(), 64);
    }
    release.send(()).unwrap();
    let (status, body) = approve.await.unwrap();
    assert_eq!(status, 200, "{body}");
    assert_eq!(h.run("aa", 1).await.status, Status::Ready);
}
