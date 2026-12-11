//! GitHub's webhook endpoint on the real router (PRD §11.2): a delivery is
//! taken only signed with the instance's secret over the exact bytes sent;
//! a missing or wrong signature, or an instance without a secret, is
//! refused 401 `unauthorized`, and nothing is recorded.

use crate::common;

use axum::{Router, body::Body, http::Request};
use common::{Harness, KEY, WEBHOOK_SECRET};
use http_body_util::BodyExt;
use sandcastle_core::{store::Store, webhook::signature};
use sandcastle_server::WEBHOOK_PATH;
use serde_json::Value;
use tower::ServiceExt;

/// An `issue_comment` delivery's body, as GitHub sends it (its first bytes).
const BODY: &str = r#"{"action":"created","issue":{"number":1},"comment":{"id":1,"body":"sandcastle list","user":{"login":"demo-agent","type":"User"}}}"#;

async fn deliver(router: &Router, signed: Option<&str>, body: &str) -> (u16, String) {
    let mut request = Request::post(WEBHOOK_PATH)
        .header("content-type", "application/json")
        .header("x-github-event", "issue_comment")
        .header("x-github-delivery", "72d3162e-cc78-11e3-81ab-4c9367dc0958");
    if let Some(signed) = signed {
        request = request.header("x-hub-signature-256", signed);
    }
    let reply = router
        .clone()
        .oneshot(request.body(Body::from(body.to_owned())).unwrap())
        .await
        .unwrap();
    let status = reply.status().as_u16();
    let bytes = reply.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

#[tokio::test]
async fn only_a_delivery_signed_with_the_secret_over_its_bytes_is_taken() {
    let h = Harness::new();
    let before = h.store.list("").unwrap();
    let signed = signature(WEBHOOK_SECRET.as_bytes(), BODY.as_bytes());
    assert_eq!(deliver(&h.router, Some(&signed), BODY).await.0, 204);

    let other = signature(b"another secret", BODY.as_bytes());
    // the same JSON with one more space is other bytes
    let respaced = BODY.replacen(':', ": ", 1);
    for (signed, body) in [
        (None, BODY),
        (Some(other.as_str()), BODY),
        (Some(signed.as_str()), respaced.as_str()),
        (Some(&signed["sha256=".len()..]), BODY),
    ] {
        let (status, answer) = deliver(&h.router, signed, body).await;
        assert_eq!(status, 401, "{signed:?}: {answer}");
        let answer: Value = serde_json::from_str(&answer).unwrap();
        assert_eq!(answer["code"], "unauthorized", "{answer}");
    }
    // a digest not of 64 hex digits, though it decodes to the right bytes
    let (signed, body) = (0..usize::MAX)
        .map(|n| format!("{BODY}{}", " ".repeat(n)))
        .map(|body| (signature(WEBHOOK_SECRET.as_bytes(), body.as_bytes()), body))
        .find(|(signed, _)| (7..71).step_by(2).any(|i| &signed[i..=i] == "0"))
        .unwrap();
    let at = (7..71)
        .step_by(2)
        .find(|i| &signed[*i..=*i] == "0")
        .unwrap();
    let plus = format!("{}+{}", &signed[..at], &signed[at + 1..]);
    assert_eq!(deliver(&h.router, Some(&plus), &body).await.0, 401);
    assert_eq!(deliver(&h.router, Some(&signed), &body).await.0, 204);
    let signed = signature(WEBHOOK_SECRET.as_bytes(), BODY.as_bytes());
    // an instance without a secret takes none
    let bare = sandcastle_server::router(h.ops.clone(), KEY, None, None);
    assert_eq!(deliver(&bare, Some(&signed), BODY).await.0, 401);
    assert_eq!(h.store.list("").unwrap(), before, "nothing is recorded");
}
