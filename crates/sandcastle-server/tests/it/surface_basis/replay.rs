//! A request id replayed against its receipt before any lookup: the same
//! command (basis included) gets its first answer with GitHub down and
//! writes no second comment; another basis is `request_id_reused`; a
//! recorded refusal is answered again.

use super::*;

#[tokio::test]
async fn a_replayed_request_id_answers_its_receipt_with_github_down_and_no_second_comment() {
    let h = harness();
    let create = json!({"name": "hello-3", "overrides": {"web": "main"}, "basis": "demo/hello#3"});
    let first = rest(&h, "POST", "/stagings", Some("r1"), Some(create.clone())).await;
    assert_eq!(first.0, 200, "{}", first.1);
    assert_eq!(posts(&h), 1);
    *h.github.down.lock().unwrap() = Some("503 Service Unavailable".into());
    *h.comments.refuse.lock().unwrap() = true;

    let again = rest(&h, "POST", "/stagings", Some("r1"), Some(create.clone())).await;
    assert_eq!(again, first);
    let mut other = create.clone();
    other["basis"] = json!("demo/hello#1");
    let reused = rest(&h, "POST", "/stagings", Some("r1"), Some(other)).await;
    assert_eq!(
        (reused.0, reused.1["code"].as_str()),
        (422, Some("request_id_reused"))
    );
    // a basis GitHub could no longer read is still only another command
    let mut unreadable = create.clone();
    unreadable["basis"] = json!("demo/hello#999");
    let reused = rest(&h, "POST", "/stagings", Some("r1"), Some(unreadable)).await;
    assert_eq!(reused.1["code"], "request_id_reused");
    *h.comments.refuse.lock().unwrap() = false;
    assert_eq!(posts(&h), 1);
    assert_eq!(h.comments.on(REPO, 3).len(), 1);
}

#[tokio::test]
async fn a_recorded_bound_elsewhere_is_answered_again_and_another_basis_under_its_key_is_reused() {
    let h = harness();
    let create = json!({"basis": "demo/hello#3"});
    assert_eq!(
        rest(&h, "POST", "/stagings", None, Some(create)).await.0,
        200
    );
    let other = json!({"name": "hello-3", "basis": "demo/hello#1"});
    let first = rest(&h, "POST", "/stagings", Some("b1"), Some(other.clone())).await;
    assert_eq!(first.1["code"], "bound_elsewhere");
    *h.github.down.lock().unwrap() = Some("503 Service Unavailable".into());
    let again = rest(&h, "POST", "/stagings", Some("b1"), Some(other.clone())).await;
    assert_eq!(again, first);
    let mut changed = other;
    changed["basis"] = json!("demo/hello#3");
    let reused = rest(&h, "POST", "/stagings", Some("b1"), Some(changed)).await;
    assert_eq!(reused.1["code"], "request_id_reused");
    *h.github.down.lock().unwrap() = None;
    h.ops.publish().await;
    assert_eq!(posts(&h), 1, "the create's comment alone");
    assert_eq!(h.comments.on(REPO, 1), []);
}
