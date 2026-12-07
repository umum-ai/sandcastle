//! A basis refused over REST: `bound_elsewhere`, `fork_pr`, `invalid_basis`,
//! `unknown_basis`. After each, no
//! staging changes and no comment is written.

use super::*;

/// Asserts that `rest_call` is the REST refusal `code` under its status; the
/// message.
fn refused(rest_call: (u16, Value), code: &str) -> String {
    let (status, body) = rest_call;
    let want = match code {
        "invalid_basis" => 400,
        "bound_elsewhere" => 409,
        _ => 422,
    };
    assert_eq!(
        (status, body["code"].as_str()),
        (want, Some(code)),
        "{body}"
    );
    body["message"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn another_basis_a_forks_pr_a_malformed_basis_and_one_naming_nothing_are_refused() {
    let h = harness();
    let create = json!({"basis": "demo/hello#3"});
    assert_eq!(
        rest(&h, "POST", "/stagings", None, Some(create)).await.0,
        200
    );
    let before = h.store.dump();
    let posted = posts(&h);

    // another basis on the bound staging: on create and on destroy
    let other = json!({"name": "hello-3", "basis": "demo/hello#1"});
    let call = rest(&h, "POST", "/stagings", None, Some(other)).await;
    let message = refused(call, "bound_elsewhere");
    assert_eq!(
        message,
        "staging hello-3 is bound to demo/hello#3 until it is destroyed"
    );

    // a fork's PR, a malformed basis, a basis naming nothing
    let fork = json!({"basis": "demo/hello#5"});
    let call = rest(&h, "POST", "/stagings", None, Some(fork)).await;
    refused(call, "fork_pr");
    for bad in ["demo/hello", "hello#3", "demo/hello#x"] {
        let body = json!({"basis": bad});
        let call = rest(&h, "POST", "/stagings", None, Some(body)).await;
        refused(call, "invalid_basis");
    }
    let nothing = json!({"basis": "demo/hello#999"});
    let call = rest(&h, "POST", "/stagings", None, Some(nothing)).await;
    refused(call, "unknown_basis");
    let elsewhere = json!({"basis": "nobody/nothing#1"});
    let call = rest(&h, "POST", "/stagings", None, Some(elsewhere)).await;
    refused(call, "unknown_basis");

    // nothing changed but the refusals' receipts, and no comment was asked
    let after = h.store.dump();
    let journals = |dump: &std::collections::BTreeMap<String, _>| {
        dump.iter()
            .filter(|(k, _)| k.starts_with("journal/"))
            .map(|(k, v)| (k.clone(), format!("{v:?}")))
            .collect::<Vec<_>>()
    };
    assert_eq!(journals(&after), journals(&before));
    h.ops.publish().await;
    assert_eq!(posts(&h), posted);
}

#[tokio::test]
async fn github_unanswering_refuses_a_basis_github() {
    let h = harness();
    *h.github.down.lock().unwrap() = Some("503 Service Unavailable".into());
    let call = rest(
        &h,
        "POST",
        "/stagings",
        None,
        Some(json!({"basis": "demo/hello#3"})),
    )
    .await;
    assert_eq!(
        (call.0, call.1["code"].as_str()),
        (502, Some("github")),
        "{}",
        call.1
    );
    *h.github.down.lock().unwrap() = None;
    h.ops.publish().await;
    assert_eq!(posts(&h), 0);
}
