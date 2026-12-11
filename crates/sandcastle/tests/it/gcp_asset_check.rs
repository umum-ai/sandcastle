//! The check that Artifact Registry holds a published asset bundle, on the
//! stand: its repeats keep the execution's lease, and no answer of the
//! token service that gave a token is shown.

use std::time::Duration;

use sandcastle_core::{faults::Faults, staging::Status, sweep::REGISTRY_ANSWER};
use sandcastle_gcp::double::{
    faults::{Asked, Fault},
    run::End,
};
use serde_json::{Value, json};

use crate::{
    gcp_migrations::opened,
    gcp_world::{
        APPROVER, Stand,
        assets::SITE,
        exchange, rest,
        walk::{create, last_execution, pass, ready},
    },
};

const NAME: &str = "first";

/// The executions of `converge` Cloud Run has.
fn converges(stand: &Stand) -> usize {
    let all = stand.google.run.executions().into_iter();
    all.filter(|e| e.args[0] == "converge").count()
}

/// The registry is silent at every attempt for more than 90 s, over four
/// attempts and their pauses, while Cloud Run reports the execution
/// cancelled and its container goes on: its lease is renewed meanwhile, so
/// a pass starts no second execution, and once the registry answers the
/// staging is ready, its bundle built and published once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_execution_repeating_the_check_keeps_its_lease_and_ends_ready() {
    let stand = Stand::new(SITE).await;
    stand.export_site();
    let serve = stand.serve(Faults::default());
    let waiting = create(&stand, &serve, NAME, json!({})).await;
    stand.google.faults.meet(Asked::Digest, Fault::Silent, 4);
    let approver = exchange(&serve.router, APPROVER).await;
    let path = format!("/v1/approvals/{}", waiting.approval.unwrap().id);
    let (status, body) = rest(&serve.router, "POST", &path, &approver, Value::Null).await;
    assert_eq!(status, 200, "{body}");

    for (attempt, pause) in [5, 10, 20, 40].into_iter().enumerate() {
        stand.google.faults.until(Asked::Digest, attempt + 1).await;
        // the attempt's 20 s: the request may come before the execution sleeps
        stand.clock.until_limited().await;
        let (first, launched) = (last_execution(&stand), converges(&stand));
        if attempt == 0 {
            stand.google.run.end(&first, End::Cancelled);
        }
        if attempt == 3 {
            // 95 s since
            let lines = pass(&stand).await;
            assert!(!lines.iter().any(|l| l.contains("is dead")), "{lines:#?}");
            assert_eq!(converges(&stand), launched, "{lines:#?}");
            assert_eq!(stand.journal(NAME)["lease"]["holder"], json!(first));
        }
        stand.clock.advance(REGISTRY_ANSWER);
        let pause = Duration::from_secs(pause);
        stand.clock.until_sleeping_for(pause).await;
        stand.clock.advance(pause);
    }
    let ended = stand.finished().await;
    assert_eq!(ended.execution, last_execution(&stand));
    let result = ended.result.unwrap();
    assert_eq!(result.status, Status::Ready, "{result:?}");
    let asked = stand.google.faults.asked();
    let digests = asked.iter().filter(|a| **a == Asked::Digest).count();
    assert_eq!(digests, 5, "{asked:?}");
    assert_eq!(stand.google.build.builds().len(), 1);
    assert_eq!(converges(&stand), 2, "the create's and the approval's");
}

/// A success of the token service that cannot be read fails the reuse's
/// check at once, naming the bundle and the exchange; what it answered, a
/// credential, is in no answer, excerpt or full output.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_answer_of_the_token_service_that_cannot_be_read_is_never_shown() {
    const LEAK: &str = "recognisable-registry-token";
    let stand = Stand::new(SITE).await;
    stand.export_site();
    let serve = stand.serve(Faults::default());
    let first = ready(&stand, &serve, NAME, json!({})).await;
    let site = first.builds["site"].reference.clone().unwrap();
    for body in [
        r#""recognisable-registry-token""#,
        r#"{"token": {"value": "recognisable-registry-token"}}"#,
        r#"{"token": "recognisable-registry-token""#,
    ] {
        let before = stand.google.faults.asked().len();
        (stand.google.faults).meet(Asked::RegistryToken, Fault::Says(body), 1);
        let result = create(&stand, &serve, NAME, json!({})).await;
        assert_eq!(result.status, Status::Failed, "{result:?}");
        let error = result.error.clone().unwrap();
        assert_eq!(error.step, "build");
        assert!(error.message.contains(&site), "{}", error.message);
        let exchange = error.message.contains("the token service");
        assert!(exchange, "{}", error.message);
        let asked = stand.google.faults.asked().split_off(before);
        assert!(
            asked.ends_with(&[Asked::Challenge, Asked::RegistryToken]),
            "{asked:?}"
        );
        let exchanges = asked.iter().filter(|a| **a == Asked::RegistryToken);
        assert_eq!(exchanges.count(), 1, "{asked:?}");
        let full = opened(&serve, &error.links[0]).await;
        assert!(full.contains("the token service"), "{full}");
        let shown = serde_json::to_string(&result).unwrap() + &full;
        assert!(!shown.contains(LEAK), "{shown}");
        assert!(!shown.contains("recognisable"), "{shown}");
    }
    assert_eq!(stand.google.build.builds().len(), 1);
}
