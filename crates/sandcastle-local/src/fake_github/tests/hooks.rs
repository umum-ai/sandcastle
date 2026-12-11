//! The App's delivery log: its JWT routes, its pages and cursor, a
//! redelivery of the same `guid`, the three days it keeps, the stand's
//! redelivery of the exact request, and the switch of the API reads.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU16, Ordering},
    },
    time::Duration,
};

use axum::http::HeaderMap;
use sandcastle_core::clock::ManualClock;
use serde_json::{Value, json};

use super::*;

/// A request the webhook got: its headers and bytes.
pub(super) type Got = (HeaderMap, Vec<u8>);

/// A webhook of the test's: every request it got (headers and bytes), and
/// the status it answers.
#[derive(Clone, Default)]
pub(super) struct Hook {
    pub(super) got: Arc<Mutex<Vec<Got>>>,
    pub(super) status: Arc<AtomicU16>,
}

impl Hook {
    /// Serves it on a loopback port: its URL.
    pub(super) async fn serve(&self) -> String {
        self.status.store(204, Ordering::SeqCst);
        let hook = self.clone();
        let router = axum::Router::new().fallback(
            move |headers: HeaderMap, body: axum::body::Bytes| async move {
                hook.got.lock().unwrap().push((headers, body.to_vec()));
                StatusCode::from_u16(hook.status.load(Ordering::SeqCst)).unwrap()
            },
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/github/webhook", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        url
    }
}

pub(super) fn fake(url: &str, clock: Arc<ManualClock>) -> Router {
    router_with_app(demo(), None, Some(installation(url)), clock)
}

/// The stand's log, as JSON, once it holds `n` entries (the deliveries go
/// in the background).
pub(super) async fn log(router: &Router, n: usize) -> Vec<Value> {
    for _ in 0..100_000 {
        let request = axum::http::Request::get("/_stand/hook-deliveries")
            .header(header::ACCEPT, "application/json");
        let (status, _, body) = call(router, request, "").await;
        assert_eq!(status, StatusCode::OK);
        let entries: Vec<Value> = serde_json::from_str(&body).unwrap();
        if entries.len() >= n {
            return entries;
        }
        tokio::task::yield_now().await;
    }
    panic!("the log never held {n} entries")
}

pub(super) async fn comment(router: &Router, body: &str) -> u64 {
    let path = "/repos/demo/hello/issues/1/comments";
    let json = json!({ "body": body }).to_string();
    let (status, _, answer) = call(router, api("POST", path, USERS[0].1), &json).await;
    assert_eq!(status, StatusCode::CREATED, "{answer}");
    serde_json::from_str::<Value>(&answer).unwrap()["id"]
        .as_u64()
        .unwrap()
}

/// `method path` as the App (its JWT at `now`): status, `Link`, body.
pub(super) async fn as_app(
    router: &Router,
    method: &str,
    path: &str,
    now: Duration,
) -> (StatusCode, String, Value) {
    let jwt = jwt(APP_ID, &APP_KEY.0, now);
    let request = api(method, path, &jwt);
    let request = request.body(Body::empty()).unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let link = response.headers().get(header::LINK);
    let link = link.map_or("", |l| l.to_str().unwrap()).to_owned();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        link,
        serde_json::from_slice(&body).unwrap_or_default(),
    )
}

#[tokio::test]
async fn the_logs_routes_take_only_the_apps_jwt() {
    let router = fake(
        "http://127.0.0.1:9/github/webhook",
        Arc::new(ManualClock::new(START)),
    );
    comment(&router, "a").await;
    let id = log(&router, 1).await[0]["id"].clone();
    let (other, _) = crate::secrets::app_key_pair().unwrap();
    let wrong = jwt(APP_ID, &other, START);
    for (method, path) in [
        ("GET", "/app/hook/deliveries".to_owned()),
        ("GET", format!("/app/hook/deliveries/{id}")),
        ("POST", format!("/app/hook/deliveries/{id}/attempts")),
    ] {
        let (status, _, _) = call(&router, api(method, &path, &wrong), "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
        let none = axum::http::Request::builder().method(method).uri(&path);
        assert_eq!(call(&router, none, "").await.0, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(log(&router, 1).await.len(), 1, "nothing redelivered");
}

/// A delivery nobody answers is logged failed; one redelivery is a new
/// entry of the same `guid`, newest first; the log reads in pages by
/// cursor, and keeps three days.
#[tokio::test]
async fn a_failed_delivery_is_redelivered_under_its_guid_and_the_log_pages_by_cursor() {
    let clock = Arc::new(ManualClock::new(START));
    let router = fake("http://127.0.0.1:9/github/webhook", clock.clone());
    let id = comment(&router, "sandcastle create").await;
    let [first] = log(&router, 1).await.try_into().unwrap();
    assert_eq!(first["status"], "failed to connect to host");
    assert_eq!(
        (&first["status_code"], &first["redelivery"]),
        (&json!(0), &json!(false))
    );
    assert_eq!(
        (&first["event"], &first["action"]),
        (&json!("issue_comment"), &json!("created"))
    );
    assert_eq!(first["comment_id"], id);

    let now = clock.now();
    let path = format!("/app/hook/deliveries/{}", first["id"]);
    let (status, _, detail) = as_app(&router, "GET", &path, now).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["guid"], first["guid"]);
    assert_eq!(
        detail["request"]["headers"]["x-github-delivery"],
        first["guid"]
    );
    assert_eq!(detail["request"]["payload"]["comment"]["id"], id);
    let attempts = format!("{path}/attempts");
    assert_eq!(
        as_app(&router, "POST", &attempts, now).await.0,
        StatusCode::ACCEPTED
    );
    let [again, _] = log(&router, 2).await.try_into().unwrap();
    assert_eq!(again["guid"], first["guid"]);
    assert_eq!(again["redelivery"], true);
    assert!(again["id"].as_u64() > first["id"].as_u64());

    // two entries, one a page: the next page by the Link's cursor
    let (status, link, page) = as_app(&router, "GET", "/app/hook/deliveries?per_page=1", now).await;
    assert_eq!(
        (status, page[0]["id"].clone()),
        (StatusCode::OK, again["id"].clone())
    );
    let next = link
        .strip_prefix('<')
        .unwrap()
        .split_once(">; rel=\"next\"")
        .unwrap()
        .0;
    let next = &next[next.find("/app/").unwrap()..];
    let (_, link, page) = as_app(&router, "GET", next, now).await;
    assert_eq!(
        (page[0]["id"].clone(), link.as_str()),
        (first["id"].clone(), "")
    );

    // past three days: neither listed nor redelivered, still on the stand's page
    clock.advance(Duration::from_hours(72) + Duration::from_secs(1));
    let now = clock.now();
    let (_, _, page) = as_app(&router, "GET", "/app/hook/deliveries", now).await;
    assert_eq!(page, json!([]));
    assert_eq!(
        as_app(&router, "POST", &attempts, now).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(log(&router, 2).await.len(), 2);
}

/// The stand's control sends a delivery again exactly as first sent: its
/// bytes and headers, the same `guid`; a status other than 2xx is a
/// failure, a 2xx `OK`.
#[tokio::test]
async fn the_stands_redelivery_sends_the_exact_request_and_the_status_is_logged() {
    let hook = Hook::default();
    let url = hook.serve().await;
    let router = fake(&url, Arc::new(ManualClock::new(START)));
    hook.status.store(502, Ordering::SeqCst);
    comment(&router, "sandcastle list").await;
    let [first] = log(&router, 1).await.try_into().unwrap();
    assert_eq!(first["status"], "Invalid HTTP Response: 502");
    assert_eq!(first["status_code"], 502);

    hook.status.store(202, Ordering::SeqCst);
    let path = format!("/_stand/hook-deliveries/{}/redeliver", first["id"]);
    let form = "back=%2F_stand%2Fhook-deliveries";
    let (status, location, _) = call(&router, post(&path), form).await;
    assert_eq!(
        (status, location.as_str()),
        (StatusCode::SEE_OTHER, "/_stand/hook-deliveries")
    );
    let [again, _] = log(&router, 2).await.try_into().unwrap();
    assert_eq!(
        (&again["status"], &again["status_code"]),
        (&json!("OK"), &json!(202))
    );
    assert_eq!(
        (&again["guid"], &again["redelivery"]),
        (&first["guid"], &json!(true))
    );
    let got = hook.got.lock().unwrap().clone();
    let [(h1, b1), (h2, b2)] = got.as_slice() else {
        panic!("{got:?}")
    };
    assert_eq!(b1, b2);
    for name in [
        "x-github-delivery",
        "x-github-event",
        "x-hub-signature-256",
        "content-type",
    ] {
        assert_eq!(h1[name], h2[name], "{name}");
    }

    let (status, page) = get_from(router.clone(), "/_stand/hook-deliveries").await;
    let page = String::from_utf8(page).unwrap();
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains(first["guid"].as_str().unwrap()), "{page}");
    assert!(page.contains("Invalid HTTP Response: 502"), "{page}");
    let missing = call(&router, post("/_stand/hook-deliveries/999/redeliver"), "").await;
    assert_eq!(missing.0, StatusCode::NOT_FOUND);
}

/// While the API reads are refused, the reads (the repositories', `/user`,
/// the code exchange) answer 503; the pages, the comments' writes and
/// their deliveries, the App's routes and the stand's controls still work.
#[tokio::test]
async fn the_api_reads_switch_refuses_reads_and_leaves_pages_writes_and_deliveries() {
    let clock = Arc::new(ManualClock::new(START));
    let installed = Some(installation("http://127.0.0.1:9/github/webhook"));
    let app = App {
        client_id: "Iv23.x".into(),
        client_secret: "the-secret".into(),
    };
    let router = router_with_app(demo(), Some(app), installed, clock.clone());
    let switch = |refused: bool| {
        post("/_stand/api-reads")
            .body(Body::from(format!("refused={refused}")))
            .unwrap()
    };
    let switched = router.clone().oneshot(switch(true)).await.unwrap();
    assert_eq!(switched.status(), StatusCode::OK);
    assert_eq!(
        get_from(router.clone(), "/_stand/api-reads").await.1,
        br#"{"refused":true}"#
    );

    let refused = [
        api("GET", "/repos/demo/hello", USERS[0].1),
        axum::http::Request::get("/repos/demo/hello/commits/main"),
        api("GET", "/user", USERS[0].1),
        post("/login/oauth/access_token"),
    ];
    for request in refused {
        let (status, _, body) = call(&router, request, "").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    }
    comment(&router, "sandcastle create").await;
    assert_eq!(log(&router, 1).await.len(), 1, "delivered");
    let (status, page) = get_from(router.clone(), "/demo/hello/issues/1").await;
    let page = String::from_utf8(page).unwrap();
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("GitHub's API reads: refused"), "{page}");
    let (status, _, listed) = as_app(&router, "GET", "/app/hook/deliveries", clock.now()).await;
    assert_eq!(
        (status, listed.as_array().unwrap().len()),
        (StatusCode::OK, 1)
    );
    let lookup = as_app(
        &router,
        "GET",
        "/repos/demo/hello/installation",
        clock.now(),
    )
    .await;
    assert_eq!(lookup.0, StatusCode::OK);

    router.clone().oneshot(switch(false)).await.unwrap();
    let (status, _, _) = call(&router, axum::http::Request::get("/repos/demo/hello"), "").await;
    assert_eq!(status, StatusCode::OK);
    let (_, tokens) = get_from(router.clone(), "/_stand/tokens").await;
    assert!(
        String::from_utf8(tokens)
            .unwrap()
            .starts_with("<!doctype html>")
    );
}
