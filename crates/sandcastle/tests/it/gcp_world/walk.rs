//! A staging walked over REST on the stand: a create (an update, given the
//! name of a staging that exists) to where its execution ends, an approval,
//! and both to `ready`.

use sandcastle_core::staging::{ResultBlock, Status};
use serde_json::{Value, json};

use super::{AGENT, APPROVER, Serve, Stand, exchange, rest};

/// The create of `name` with `overrides`: the result its execution ended
/// with.
pub async fn create(stand: &Stand, serve: &Serve, name: &str, overrides: Value) -> ResultBlock {
    let agent = exchange(&serve.router, AGENT).await;
    let body = json!({"name": name, "overrides": overrides});
    let (status, handle) = rest(&serve.router, "POST", "/v1/stagings", &agent, body).await;
    assert_eq!(status, 200, "{handle}");
    stand.finished().await.result.unwrap()
}

/// The approval `id`: its answer, and the result the restarted seq's
/// execution ended with.
pub async fn approve(stand: &Stand, serve: &Serve, id: &str) -> (Value, ResultBlock) {
    let approver = exchange(&serve.router, APPROVER).await;
    let path = format!("/v1/approvals/{id}");
    let (status, body) = rest(&serve.router, "POST", &path, &approver, Value::Null).await;
    assert_eq!(status, 200, "{body}");
    (body, stand.finished().await.result.unwrap())
}

/// The create of `name` with `overrides`, approved when it waits for it:
/// its result, `ready`.
pub async fn ready(stand: &Stand, serve: &Serve, name: &str, overrides: Value) -> ResultBlock {
    let mut result = create(stand, serve, name, overrides).await;
    if result.status == Status::AwaitingApproval {
        let id = result.approval.clone().unwrap().id;
        result = approve(stand, serve, &id).await.1;
    }
    assert_eq!(result.status, Status::Ready, "{result:?}");
    result
}

/// `GET /v1/stagings/{name}`: the result block of its latest seq.
pub async fn get(serve: &Serve, name: &str) -> Value {
    let agent = exchange(&serve.router, AGENT).await;
    let path = format!("/v1/stagings/{name}");
    let (status, body) = rest(&serve.router, "GET", &path, &agent, Value::Null).await;
    assert_eq!(status, 200, "{body}");
    body
}
