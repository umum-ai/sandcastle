//! Where the flow ends without a code: the error page for an unknown client,
//! redirect URI or pending authorization, the client's redirect URI for an
//! invalid request, a decline, a refused account or a failure upstream.

use super::*;

#[tokio::test]
async fn an_unknown_client_or_redirect_uri_and_a_callback_without_a_pending_authorization_get_the_error_page()
 {
    let h = Harness::new();
    let mut b = Browser::new(&h.router);
    for client in [
        "nobody",
        "https://client.test/metadata.json",
        "http://localhost:9/metadata.json",
    ] {
        b.get(&authorize(client, REDIRECT, &[], &[]))
            .await
            .error_page();
    }
    for redirect in [
        "http://evil.test/callback",
        "http://client.test/callback",
        "http://client.test/callback?app=1&x",
    ] {
        b.get(&authorize(CLIENT, redirect, &[], &[]))
            .await
            .error_page();
    }
    // a repeated client or a missing redirect URI is refused the same way
    b.get(&format!(
        "{}&client_id={CLIENT}",
        authorize(CLIENT, REDIRECT, &[], &[])
    ))
    .await
    .error_page();
    b.get(&authorize(CLIENT, REDIRECT, &[], &["redirect_uri"]))
        .await
        .error_page();
    // the other client's redirect URI is not the demo client's
    b.get(&authorize(OTHER, OTHER_REDIRECT, &[], &[]))
        .await
        .error_page();
    for callback in [
        "/oauth/callback?code=x&state=nothing",
        "/oauth/callback",
        "/oauth/callback?error=access_denied&state=y",
    ] {
        b.get(callback).await.error_page();
    }
}

#[tokio::test]
async fn an_invalid_request_of_a_known_client_ends_at_its_redirect_uri_without_a_consent_page() {
    let h = Harness::new();
    let mut b = Browser::new(&h.router);
    let malformed = s256(VERIFIER).replace(|c: char| c.is_ascii_alphabetic(), "+");
    for (url, error) in [
        (
            authorize(CLIENT, REDIRECT, &[], &["code_challenge"]),
            "invalid_request",
        ),
        (
            authorize(CLIENT, REDIRECT, &[("code_challenge_method", "plain")], &[]),
            "invalid_request",
        ),
        (
            authorize(CLIENT, REDIRECT, &[], &["code_challenge_method"]),
            "invalid_request",
        ),
        (
            authorize(CLIENT, REDIRECT, &[("code_challenge", "short")], &[]),
            "invalid_request",
        ),
        (
            authorize(CLIENT, REDIRECT, &[("code_challenge", &malformed)], &[]),
            "invalid_request",
        ),
        (
            authorize(CLIENT, REDIRECT, &[("response_type", "token")], &[]),
            "unsupported_response_type",
        ),
        (
            authorize(CLIENT, REDIRECT, &[], &["response_type"]),
            "invalid_request",
        ),
    ] {
        let answer = b.get(&url).await;
        answer.error_at_client(error);
        assert!(
            answer.cookie.is_none() && !answer.body.contains("Approve"),
            "{url}"
        );
    }
    assert_eq!(*h.github.calls.lock().unwrap(), 0);
}

#[tokio::test]
async fn a_decline_a_refused_account_or_a_failure_upstream_ends_at_the_client_with_its_state_and_no_code()
 {
    let h = Harness::new();
    // declined on Sandcastle's consent page: GitHub is never asked
    let mut b = Browser::new(&h.router);
    let page = consent(&mut b).await;
    b.decide(&page, "decline")
        .await
        .error_at_client("access_denied");
    assert_eq!(*h.github.calls.lock().unwrap(), 0);
    // declined at GitHub
    let github = to_github(&mut b).await;
    b.get(&common::FakeGitHub::deny(&github))
        .await
        .error_at_client("access_denied");
    // an account outside allow
    let github = to_github(&mut b).await;
    b.get(&h.github.approve(&github, "outsider"))
        .await
        .error_at_client("access_denied");
    // a code GitHub never issued, with a valid state and cookie
    let github = to_github(&mut b).await;
    let state = &query_of(&github)["state"];
    let forged = format!("/oauth/callback?code=ghcode_never_issued&state={state}");
    b.get(&forged)
        .await
        .error_at_client("temporarily_unavailable");
    // GitHub not answering
    let github = to_github(&mut b).await;
    let back = h.github.approve(&github, "demo-agent");
    *h.github.down.lock().unwrap() = Some("connection refused".into());
    b.get(&back)
        .await
        .error_at_client("temporarily_unavailable");
    let said = h.said().join("\n");
    assert!(said.contains("declined on the consent page"), "{said}");
    assert!(said.contains("bad_verification_code"), "{said}");
}
