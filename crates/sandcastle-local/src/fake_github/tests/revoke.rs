//! The stand's revocation of installation tokens: one issued, by its id,
//! and the next execution's token minted, armed beforehand.

use serde_json::{Value, json};

use super::scopes::{app_router, mint_on};
use super::*;

const SCOPED: &str = r#"{"repositories": ["hello"], "permissions": {"contents": "read"}}"#;

/// `POST path` on the `/_stand` routes: status and JSON.
async fn stand(router: &Router, path: &str) -> (StatusCode, Value) {
    let (status, _, body) = call(router, post(path), "").await;
    (status, serde_json::from_str(&body).unwrap_or(Value::Null))
}

/// A read of `demo/hello` with the token of a mint's `answer`.
async fn read(router: &Router, answer: &Value) -> StatusCode {
    let token = answer["token"].as_str().unwrap();
    call(router, api("GET", "/repos/demo/hello", token), "")
        .await
        .0
}

async fn tokens(router: &Router) -> Value {
    let request =
        axum::http::Request::get("/_stand/tokens").header(header::ACCEPT, "application/json");
    serde_json::from_str(&call(router, request, "").await.2).unwrap()
}

/// A token revoked by its id is refused 401 `Bad credentials` from then on,
/// recorded as refused; an unknown id is 404.
#[tokio::test]
async fn a_token_revoked_by_its_id_is_refused() {
    let router = app_router();
    let (_, answer) = mint_on(&router, 1, SCOPED).await;
    assert_eq!(read(&router, &answer).await, StatusCode::OK);
    let revoked = stand(&router, "/_stand/tokens/1/revoke").await;
    assert_eq!(revoked, (StatusCode::OK, json!({"id": 1, "revoked": true})));
    assert_eq!(read(&router, &answer).await, StatusCode::UNAUTHORIZED);
    for unknown in ["/_stand/tokens/2/revoke", "/_stand/tokens/0/revoke"] {
        assert_eq!(stand(&router, unknown).await.0, StatusCode::NOT_FOUND);
    }
    let page = tokens(&router).await;
    let token = &page["tokens"][0];
    assert_eq!(token["revoked"], true, "{page:#}");
    assert_eq!(token["refused"][0]["status"], 401, "{page:#}");
}

/// Armed, the next execution's token minted is revoked as it is issued
/// (its first read refused 401), and the arming is spent; an unscoped mint
/// in between (the App's own token) neither takes nor spends it.
#[tokio::test]
async fn an_armed_revocation_takes_the_next_scoped_token_alone() {
    let router = app_router();
    let armed = stand(&router, "/_stand/tokens/revoke-next").await;
    assert_eq!(armed, (StatusCode::OK, json!({"revoke_next": true})));
    let (_, own) = mint_on(&router, 1, "").await;
    assert_eq!(read(&router, &own).await, StatusCode::OK);
    assert_eq!(tokens(&router).await["revoke_next"], true);

    let (status, first) = mint_on(&router, 1, SCOPED).await;
    assert_eq!(status, StatusCode::CREATED, "{first}");
    assert_eq!(read(&router, &first).await, StatusCode::UNAUTHORIZED);
    let (_, next) = mint_on(&router, 1, SCOPED).await;
    assert_eq!(read(&router, &next).await, StatusCode::OK);

    let page = tokens(&router).await;
    assert_eq!(page["revoke_next"], false, "{page:#}");
    let revoked: Vec<&Value> = (page["tokens"].as_array().unwrap().iter())
        .map(|t| &t["revoked"])
        .collect();
    assert_eq!(revoked, [&json!(false), &json!(true), &json!(false)]);
}
