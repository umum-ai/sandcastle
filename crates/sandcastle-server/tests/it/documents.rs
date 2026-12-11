//! The browser flow of PRD §11.2 for clients identified by the URL of their
//! Client ID Metadata Document, on the real router and core: the document
//! fetched through the `Documents` double within its deadline on the clock,
//! checked, shown on the consent page, and the client's codes and tokens
//! bound to its URL.

use crate::common;

use axum::Router;
use common::{Fetched, Harness, KEY, SETTINGS, browser::*};
use serde_json::{Value, json};

/// The document client's id, on another host than its redirect URI.
const DOC: &str = "https://docs.example/oauth/app.json";

/// A document of the public client `DOC` listing `REDIRECT`, with `changed`
/// fields (a null one removed).
fn document(changed: &Value) -> Vec<u8> {
    let mut doc = json!({
        "client_id": DOC,
        "client_name": "Doc <app> & co",
        "redirect_uris": ["http://client.test/elsewhere", REDIRECT],
        "token_endpoint_auth_method": "none",
    });
    for (name, value) in changed.as_object().unwrap() {
        match value {
            Value::Null => doc.as_object_mut().unwrap().remove(name),
            value => doc
                .as_object_mut()
                .unwrap()
                .insert(name.clone(), value.clone()),
        };
    }
    serde_json::to_vec(&doc).unwrap()
}

/// A harness whose `DOC` answers `fetched`.
fn serving(fetched: Fetched) -> Harness {
    let h = Harness::new();
    h.documents.serve(DOC, fetched);
    h
}

/// The whole flow of the client `client` on `router` for demo-agent, from
/// its consent page: the parameters the client gets back.
async fn approved(h: &Harness, router: &Router, client: &str) -> (Answer, Value) {
    let mut b = Browser::new(router);
    let page = b.get(&authorize(client, REDIRECT, &[], &[])).await;
    assert_eq!(page.status, 200, "{page:?}");
    let github = b.decide(&page, "approve").await.location.unwrap();
    let params = b
        .get(&h.github.approve(&github, "demo-agent"))
        .await
        .at_client();
    assert_eq!(params["state"], STATE);
    let (status, body) = redeem(router, &params["code"], &[("client_id", client)]).await;
    assert_eq!(status, 200, "{body}");
    (page, body)
}

#[tokio::test]
async fn a_document_client_gets_a_consent_page_with_its_name_and_host_a_code_and_both_tokens() {
    let h = serving(Fetched::Body(document(&json!({}))));
    let (page, body) = approved(&h, &h.router, DOC).await;
    assert!(
        page.body.contains("Doc &lt;app&gt; &amp; co"),
        "{}",
        page.body
    );
    // the host of the document's URL, not only the redirect URI's
    assert!(page.body.contains("docs.example"), "{}", page.body);
    assert_eq!(*h.documents.fetched.lock().unwrap(), [DOC]);
    let access = body["access_token"].as_str().unwrap();
    assert!(
        body["refresh_token"]
            .as_str()
            .is_some_and(|t| !t.is_empty()),
        "{body}"
    );
    assert_eq!(mcp_status(&h.router, access).await, 200);
}

#[tokio::test]
async fn a_document_without_a_client_name_shows_its_url() {
    let h = serving(Fetched::Body(document(&json!({"client_name": null}))));
    let page = Browser::new(&h.router)
        .get(&authorize(DOC, REDIRECT, &[], &[]))
        .await;
    assert_eq!(page.status, 200, "{page:?}");
    assert!(
        page.body.contains(&format!("<strong>{DOC}</strong>")),
        "{}",
        page.body
    );
}

#[tokio::test]
async fn a_document_clients_code_is_refused_to_a_pre_registered_client() {
    let h = serving(Fetched::Body(document(&json!({}))));
    let mut b = Browser::new(&h.router);
    let page = b.get(&authorize(DOC, REDIRECT, &[], &[])).await;
    let github = b.decide(&page, "approve").await.location.unwrap();
    let code = b
        .get(&h.github.approve(&github, "demo-agent"))
        .await
        .at_client()["code"]
        .clone();
    let (status, body) = redeem(&h.router, &code, &[("client_id", CLIENT)]).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (400, Some("invalid_grant")),
        "{body}"
    );
}

#[tokio::test]
async fn an_https_id_the_config_lists_takes_the_document_path() {
    let h = serving(Fetched::Body(document(&json!({}))));
    let listed = SETTINGS.replace(
        "clients:\n",
        &format!(
            "clients:\n  - {{id: \"{DOC}\", name: Listed name, redirect_uris: [\"{REDIRECT}\"]}}\n"
        ),
    );
    let router = h.settings_with(&listed, KEY);
    let (page, _) = approved(&h, &router, DOC).await;
    assert!(page.body.contains("Doc &lt;app&gt;"), "{}", page.body);
    assert!(!page.body.contains("Listed name"), "{}", page.body);
    // and without its document it is refused, listed or not
    h.documents
        .serve(DOC, Fetched::Fails("404 Not Found".into()));
    Browser::new(&router)
        .get(&authorize(DOC, REDIRECT, &[], &[]))
        .await
        .error_page();
}

#[tokio::test]
async fn a_pre_registered_id_with_a_colon_is_looked_up_in_the_config() {
    let h = Harness::new();
    let urn = "urn:example:app";
    let listed = SETTINGS.replace(
        "clients:\n",
        &format!(
            "clients:\n  - {{id: \"{urn}\", name: The URN app, redirect_uris: [\"{REDIRECT}\"]}}\n"
        ),
    );
    let router = h.settings_with(&listed, KEY);
    let (page, body) = approved(&h, &router, urn).await;
    assert!(page.body.contains("The URN app"), "{}", page.body);
    assert!(body["refresh_token"].is_string(), "{body}");
    assert!(h.documents.fetched.lock().unwrap().is_empty());
}

/// `/authorize` of `DOC` on `h`: Sandcastle's error page saying `why`, no
/// redirect.
async fn refused(h: &Harness, why: &str) {
    let page = Browser::new(&h.router)
        .get(&authorize(DOC, REDIRECT, &[], &[]))
        .await;
    page.error_page();
    assert!(page.body.contains(why), "{why}: {}", page.body);
}

#[tokio::test]
async fn a_failed_fetch_gets_the_error_page() {
    refused(
        &serving(Fetched::Fails("connection refused".into())),
        "could not be fetched",
    )
    .await;
}

#[tokio::test]
async fn a_document_that_does_not_arrive_within_five_seconds_gets_the_error_page() {
    let h = serving(Fetched::Pending);
    let mut b = Browser::new(&h.router);
    let url = authorize(DOC, REDIRECT, &[], &[]);
    let (answer, ()) = tokio::join!(b.get(&url), async {
        h.clock.until_sleeping(1).await;
        h.advance(5);
    });
    answer.error_page();
    assert!(answer.body.contains("within 5s"), "{}", answer.body);
}

#[tokio::test]
async fn a_document_that_is_not_json_gets_the_error_page() {
    refused(
        &serving(Fetched::Body(b"client_id: not JSON".to_vec())),
        "not a JSON object",
    )
    .await;
}

#[tokio::test]
async fn a_document_of_another_client_id_gets_the_error_page() {
    let other = json!({"client_id": "https://docs.example/oauth/other.json"});
    refused(
        &serving(Fetched::Body(document(&other))),
        "another client_id",
    )
    .await;
}

#[tokio::test]
async fn a_document_that_does_not_list_the_redirect_uri_gets_the_error_page() {
    let unlisted = json!({"redirect_uris": ["http://client.test/elsewhere"]});
    refused(
        &serving(Fetched::Body(document(&unlisted))),
        "document lists",
    )
    .await;
}

#[tokio::test]
async fn a_document_with_a_client_secret_gets_the_error_page() {
    let secret = json!({"client_secret": "s3cret"});
    refused(
        &serving(Fetched::Body(document(&secret))),
        "has a client_secret",
    )
    .await;
}

#[tokio::test]
async fn a_document_with_an_auth_method_other_than_none_gets_the_error_page() {
    for method in [json!("client_secret_basic"), Value::Null] {
        let confidential = json!({"token_endpoint_auth_method": method});
        refused(
            &serving(Fetched::Body(document(&confidential))),
            "token_endpoint_auth_method is not none",
        )
        .await;
    }
}

#[tokio::test]
async fn a_plain_http_id_is_refused_unless_the_config_allows_it() {
    let http = "http://docs.example/oauth/app.json";
    let h = Harness::new();
    let doc = String::from_utf8(document(&json!({})))
        .unwrap()
        .replace(DOC, http);
    h.documents.serve(http, Fetched::Body(doc.into_bytes()));
    let page = Browser::new(&h.router)
        .get(&authorize(http, REDIRECT, &[], &[]))
        .await;
    page.error_page();
    assert!(page.body.contains("only https://"), "{}", page.body);
    assert!(h.documents.fetched.lock().unwrap().is_empty());
    let allowed = h.settings_with(
        &SETTINGS.replace("clients:\n", "allow_http_client_ids: true\nclients:\n"),
        KEY,
    );
    approved(&h, &allowed, http).await;
}
