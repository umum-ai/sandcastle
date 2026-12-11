//! The token's refusals on `gcp`: GitHub answering an execution's token 401
//! (revoked) or 403 (forbidden) on a read ends the execution as a crash, its
//! start counted and the seq not failed; the next pass starts it again with
//! a token minted anew, which takes it to `ready`.

use sandcastle_core::{faults::Faults, staging::Status};
use serde_json::{Value, json};

use sandcastle_core::providers::GitHub;
use sandcastle_github::HttpGitHub;

use crate::common::APP_KEY;
use crate::gcp_world::{AGENT, APPROVER, CONFIG, Stand, exchange, execution, rest};

/// How GitHub refuses the token of the execution an approval launches.
enum Refusal {
    /// Revoked as it is issued (the fake's armed revocation): 401.
    Revoked,
    /// Its tarball reads answered 403 until the pass.
    Forbidden,
}

/// A create waits for approval; `refusal` takes the token of the execution
/// the approval launches, which crashes at the trust check's fetch; the
/// pass starts it again (start 2, a new token), and it is `ready`. The
/// token refused, as the fake recorded it, and the crashed execution's error.
async fn refused_then_ready(refusal: Refusal) -> (Value, String) {
    let stand = Stand::new(CONFIG).await;
    let serve = stand.serve(Faults::default());
    let agent = exchange(&serve.router, AGENT).await;
    let approver = exchange(&serve.router, APPROVER).await;
    let router = &serve.router;
    let create = json!({"name": "first"});
    let (status, handle) = rest(router, "POST", "/v1/stagings", &agent, create).await;
    assert_eq!(status, 200, "{handle}");
    let id = stand.finished().await.result.unwrap().approval.unwrap().id;

    match refusal {
        Refusal::Revoked => {
            let armed = stand.on_fake("/_stand/tokens/revoke-next", "").await;
            assert_eq!(armed, json!({"revoke_next": true}));
            // an ordinary token minted meanwhile neither takes nor spends it
            let clock = std::sync::Arc::new(sandcastle_core::clock::SystemClock);
            let app =
                HttpGitHub::new(&stand.settings.github.url).with_app_key("4242", &APP_KEY.0, clock);
            app.unwrap().default_branch("demo/hello").await.unwrap();
            assert_eq!(stand.tokens().await["revoke_next"], true);
        }
        Refusal::Forbidden => stand.fetch_forbidden.store(true, SEQ_CST),
    }
    let path = format!("/v1/approvals/{id}");
    let (status, body) = rest(router, "POST", &path, &approver, Value::Null).await;
    assert_eq!(status, 200, "{body}");
    let crashed = stand.finished().await;
    let error = crashed.result.unwrap_err();
    assert!(
        error.contains("GitHub refused this execution's token"),
        "{error}"
    );
    let journal = stand.journal("first");
    assert_eq!(journal["result"]["status"], "converging", "{journal:#}");
    assert_eq!(journal["lease"]["holder"], crashed.execution, "{journal:#}");
    let (_, logs) = rest(
        router,
        "GET",
        "/v1/stagings/first/logs?seq=1",
        &agent,
        Value::Null,
    )
    .await;
    let events = logs["events"].as_array().unwrap();
    assert!(events.iter().all(|e| e["event"] != "failed"), "{logs:#}");

    stand.fetch_forbidden.store(false, SEQ_CST);
    let lines = sandcastle_server::reconcile(&serve.ops).await;
    let restarted = lines.iter().any(|l| {
        l.starts_with(&format!("first seq 1: holder {}", crashed.execution))
            && l.ends_with("is dead; launched start 2")
    });
    assert!(restarted, "{lines:#?}");
    let ready = stand.finished().await.result.unwrap();
    assert_eq!(ready.status, Status::Ready, "{ready:?}");

    // three executions' tokens: the waiting run's, the refused one, the restart's
    let tokens = stand.tokens().await;
    let scoped: Vec<&Value> = (tokens["tokens"].as_array().unwrap().iter())
        .filter(|t| execution(t))
        .collect();
    assert_eq!(scoped.len(), 3, "{tokens:#}");
    assert_eq!(scoped[2]["refused"], json!([]), "{tokens:#}");
    (scoped[1].clone(), error)
}

const SEQ_CST: std::sync::atomic::Ordering = std::sync::atomic::Ordering::SeqCst;

/// Armed on the fake, the revocation takes the token minted for the
/// execution the approval launches: refused 401, it crashes; the restart's
/// fresh token takes the seq to `ready`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_revoked_token_crashes_its_execution_and_the_pass_restarts_it_with_a_new_one() {
    let (refused, error) = refused_then_ready(Refusal::Revoked).await;
    assert_eq!(refused["revoked"], true, "{refused:#}");
    assert_eq!(refused["refused"][0]["status"], 401, "{refused:#}");
    assert!(error.contains("401 Unauthorized"), "{error}");
}

/// A token GitHub forbids (403) on a read crashes its execution the same.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_forbidden_token_crashes_its_execution_and_the_pass_restarts_it_with_a_new_one() {
    let (refused, error) = refused_then_ready(Refusal::Forbidden).await;
    assert_eq!(refused["revoked"], false, "{refused:#}");
    assert!(error.contains("403 Forbidden"), "{error}");
}
