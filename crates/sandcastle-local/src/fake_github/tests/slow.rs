//! The slow apply of the roots example ([`super::super::slow`]).

use axum::http::Request;
use serde_json::{Value, json};

use super::kept::kept;
use super::*;

const IDS: [&str; 3] = [
    "2026ccc7-520e-7896-85d2-e66341eb885b",
    "fc7cc070-1e80-b6ac-84b4-965e5677dbf3",
    "c74fe9c4-5a28-353d-2bdc-f9fabaccc225",
];

/// Armed once, the first resource never seen waits 300 seconds and every
/// other none, each request answered by another instance of the fake on the
/// same state; taken back, none waits.
#[tokio::test]
async fn one_new_resource_takes_the_armed_slow_apply() {
    let dir = tempfile::tempdir().unwrap();
    let fake = || kept(demo().with_state_dir(dir.path()).unwrap());
    let wait = async |id: &str| {
        let request = Request::get(format!("/roots-wait?of={id}"));
        let (status, _, body) = call(&fake(), request, "").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let state: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(state["version"], 4, "{state}");
        let seconds = &state["outputs"]["seconds"];
        assert_eq!(seconds["type"], "number", "{state}");
        seconds["value"].as_u64().unwrap()
    };
    let arm = async |armed: Value| {
        let json = (header::CONTENT_TYPE, "application/json");
        let request = Request::post("/_stand/roots-slow").header(json.0, json.1);
        let body = json!({"armed": armed}).to_string();
        call(&fake(), request, &body).await.0
    };
    let [old, new, next] = IDS;
    assert_eq!(wait(old).await, 0);
    assert_eq!(arm(json!(true)).await, StatusCode::OK);
    assert_eq!(wait(old).await, 0, "a plan of an unchanged root");
    assert_eq!(wait(new).await, 300);
    assert_eq!(wait(new).await, 0);
    assert_eq!(wait(next).await, 0);

    assert_eq!(arm(json!(true)).await, StatusCode::OK);
    assert_eq!(arm(json!(false)).await, StatusCode::OK);
    assert_eq!(wait(&next.replace('c', "d")).await, 0, "taken back");
    let refused = StatusCode::UNPROCESSABLE_ENTITY;
    assert_eq!(arm(json!("yes")).await, refused);
    for path in ["/roots-wait", "/roots-wait?of=network"] {
        let (status, _, body) = call(&fake(), Request::get(path), "").await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }
}
