//! The CLI behind a front that requires a length, as Google's in front of
//! Cloud Run does: a POST with neither `Content-Length` nor
//! `Transfer-Encoding` gets 411 there and never reaches the instance. The
//! CLI's body-less POSTs (`approve-config`, `approve`, `unlock`) carry a
//! zero length and get the instance's own answer.

use axum::{
    extract::Request,
    http::{
        Method, StatusCode,
        header::{CONTENT_LENGTH, TRANSFER_ENCODING},
    },
    middleware::Next,
    response::{IntoResponse, Response},
};

use super::*;

/// Google's front: 411 to a POST that gives no length.
async fn requires_length(request: Request, next: Next) -> Response {
    let headers = request.headers();
    if request.method() == Method::POST
        && !headers.contains_key(CONTENT_LENGTH)
        && !headers.contains_key(TRANSFER_ENCODING)
    {
        return (StatusCode::LENGTH_REQUIRED, "Error 411 (Length Required)").into_response();
    }
    next.run(request).await
}

#[tokio::test]
async fn body_less_posts_reach_an_instance_behind_a_front_that_requires_a_length() {
    let h = Harness::new();
    let (listener, url) = listen().await;
    let router = instance(&h, &url, KEY);
    serve(
        listener,
        router
            .clone()
            .layer(axum::middleware::from_fn(requires_length)),
    );
    let s = Stand {
        h,
        url,
        router,
        tokens: tempfile::tempdir().unwrap(),
        silent: Arc::default(),
    };
    // the front refuses a POST with no length
    let bare = http().post(format!("{}/v1/config/abc", s.url)).send().await;
    assert_eq!(bare.unwrap().status(), StatusCode::LENGTH_REQUIRED);

    // the approver (second-agent): each answer is the instance's own
    let login = ["login", "--github-token"];
    let out = s.cli_with(&[], "gho_second_agent_secret\n", &login).await;
    assert_eq!(out.code, 0, "{out:?}");
    let id = "0123456789abcdef";
    for (args, code) in [
        (vec!["approve-config", id], "unknown_config"),
        (vec!["approve", id], "unknown_approval"),
        (vec!["unlock", "demo", id], "not_found"),
    ] {
        let out = s.cli(&args).await;
        assert_eq!(out.code, 1, "{out:?}");
        assert!(
            out.stderr.starts_with(&format!("{code}: ")),
            "{args:?}: {out:?}"
        );
    }
}
