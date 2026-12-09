//! Only the current config selects; a refused edit of the reply, or one
//! never written, is published by the next pass from the PR's record.

use super::*;

use common::{APPROVER, BASE, KEY, push_config, token_for};
use sandcastle_core::config::config_id;

/// A root that only the pending config lists selects nothing and gets the
/// PR no comment; once an approver's `approve-config` (REST) makes that
/// config current, a push to the PR selects the root and gets it its reply.
#[tokio::test]
async fn roots_current_config_only() {
    let h = harness_on(CONFIG);
    let pending = with_roots().replace("{instance}", "test");
    push_config(&h.github, &h.settings, &pending);
    sandcastle_server::reconcile(&h.ops).await;
    let first = push(&h, 1, 1, &[("roots/dns/main.tf", Some("# v2\n"))]);
    assert_eq!(deliver(&h, &event("opened", 1, &first)).await, 204);
    assert_eq!(h.comments.on(REPO, 1), []);
    assert_eq!(record(&h, 1), None);

    let token = token_for(KEY, APPROVER, BASE, 4_000_000_000);
    let request =
        axum::http::Request::post(format!("/v1/config/{}", config_id(pending.as_bytes())))
            .header("authorization", format!("Bearer {token}"))
            .body(axum::body::Body::empty())
            .unwrap();
    let (status, answer) = send(h.router.clone(), request).await;
    assert_eq!(status, 200, "{answer}");

    let second = push(&h, 1, 2, &[("roots/dns/main.tf", Some("# v3\n"))]);
    assert_eq!(deliver(&h, &event("synchronize", 1, &second)).await, 202);
    selects(&h, 1, &second, &["dns"]);
}

/// A reply whose edit GitHub refused is published by the next reconciler
/// pass with no new delivery: the PR's one comment then shows the new id
/// and the old one void.
#[tokio::test]
async fn roots_reply_republished() {
    let h = harness();
    let first = push(&h, 1, 1, &[("roots/dns/main.tf", Some("# v2\n"))]);
    assert_eq!(deliver(&h, &event("opened", 1, &first)).await, 202);
    let old = selects(&h, 1, &first, &["dns"]);

    *h.comments.refuse.lock().unwrap() = true;
    let second = push(&h, 1, 2, &[("roots/network/main.tf", Some("# v2\n"))]);
    assert_eq!(deliver(&h, &event("synchronize", 1, &second)).await, 202);
    let body = reply(&h, 1);
    assert!(body.contains(&old) && !body.contains("~~"), "{body}");
    assert_eq!(h.comments.edits.lock().unwrap().len(), 1);

    *h.comments.refuse.lock().unwrap() = false;
    let pass = sandcastle_server::reconcile(&h.ops).await;
    let new = selects(&h, 1, &second, &["network"]);
    let body = reply(&h, 1);
    assert!(body.contains(&format!("~~`{old}`~~")), "{pass:?} {body}");
    assert!(body.contains(&new), "{body}");
    // shown: the next pass edits nothing
    sandcastle_server::reconcile(&h.ops).await;
    assert_eq!(h.comments.edits.lock().unwrap().len(), 2);
}

/// `serve` stopped once a selection is recorded and before its reply is:
/// the next reconciler pass publishes it from the PR's record, with no new
/// delivery, once: a first selection posted, a later one edited in place.
#[tokio::test]
async fn roots_reply_republished_after_a_stop_between_its_writes() {
    let mut h = harness();
    let first = push(&h, 1, 1, &[("roots/dns/main.tf", Some("# v2\n"))]);
    stopped_after_the_record(&h, &event("opened", 1, &first)).await;
    assert_eq!(h.comments.on(REPO, 1), []);
    h.restart();
    sandcastle_server::reconcile(&h.ops).await;
    let old = selects(&h, 1, &first, &["dns"]);
    let posted = comments(&h, 1)[0].id;

    let second = push(&h, 1, 2, &[("roots/network/main.tf", Some("# v2\n"))]);
    stopped_after_the_record(&h, &event("synchronize", 1, &second)).await;
    assert!(!reply(&h, 1).contains("~~"));
    h.restart();
    sandcastle_server::reconcile(&h.ops).await;
    selects(&h, 1, &second, &["network"]);
    assert!(reply(&h, 1).contains(&format!("~~`{old}`~~")));
    assert_eq!(comments(&h, 1)[0].id, posted);
    sandcastle_server::reconcile(&h.ops).await;
    assert_eq!(h.comments.edits.lock().unwrap().len(), 1);
}

/// Delivers `event`, stopped for good once the PR's record is written.
async fn stopped_after_the_record(h: &Harness, event: &Value) {
    let reached = h.faults.arm("after-root-pr-record");
    tokio::select! {
        biased;
        _ = reached => {}
        status = deliver(h, event) => panic!("{status}"),
    }
}
