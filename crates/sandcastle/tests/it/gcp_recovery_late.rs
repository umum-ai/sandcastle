//! A late container on Google Cloud (`docs/gcp-recovery.md`): Cloud Run
//! may report an execution cancelled and still start its container. A
//! start the pass counted dead is fenced by its launch key, the lease
//! naming its successor's.

use std::{collections::BTreeMap, sync::Arc};

use sandcastle_core::{faults::Faults, staging::Status};
use sandcastle_gcp::double::run::{End, Ran};
use serde_json::{Value, json};

use crate::gcp_world::{
    APPROVER, CONFIG, Runs, STATE, Serve, Stand, exchange, rest,
    walk::{create, last_execution, restarted},
};

const NAME: &str = "first";

/// The approval `id` over REST, its execution not awaited.
async fn approve(serve: &Serve, id: &str) {
    let approver = exchange(&serve.router, APPROVER).await;
    let path = format!("/v1/approvals/{id}");
    let (status, body) = rest(&serve.router, "POST", &path, &approver, Value::Null).await;
    assert_eq!(status, 200, "{body}");
}

/// What a late container could touch: every object of the Store and of
/// the state bucket (the journal, lock records, the state) with its
/// generation, and every Cloud Run service with its `uid`.
type Touched = (Vec<(String, String, u64)>, BTreeMap<String, String>);

fn touched(stand: &Stand) -> Touched {
    let mut objects = Vec::new();
    for bucket in ["store", STATE] {
        for name in stand.google.names(bucket) {
            let (generation, _) = stand.google.object(bucket, &name).unwrap();
            objects.push((bucket.to_owned(), name, generation));
        }
    }
    (objects, stand.google.services.services())
}

/// The services labelled for the staging (named after it).
fn services_of(stand: &Stand) -> Vec<String> {
    let all = stand.google.services.services().into_keys();
    all.filter(|s| s.contains(NAME)).collect()
}

/// Runs the late container `ran`: it is refused, and touches nothing.
async fn fenced(stand: &Stand, ran: &Ran, why: &str) {
    let before = touched(stand);
    let refused = stand.container(ran).await.unwrap_err();
    assert!(refused.contains(why), "{refused}");
    assert_eq!(touched(stand), before, "the late container wrote");
}

/// `NAME`'s seq 1 approved, its start 1 launched as an execution whose
/// container does not run, then reported cancelled: that execution.
async fn cancelled_start(stand: &Stand, serve: &Serve) -> Ran {
    let waiting = create(stand, serve, NAME, json!({})).await;
    stand.runs(Runs::Idle);
    approve(serve, &waiting.approval.unwrap().id).await;
    let first = stand.google.run.executions().last().unwrap().clone();
    stand.google.run.end(&first.name, End::Cancelled);
    first
}

/// A start counted dead, its container run late: right after the pass
/// persisted its successor's launch key (no holder recorded yet), during
/// the successor's apply, and after the seq ended `ready`. Each time it
/// writes nothing, takes no lock, writes no state and changes no service;
/// the seq is `ready` by its next start with one service.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_start_counted_dead_does_nothing_when_its_container_runs_late() {
    let stand = Stand::new(CONFIG).await;
    let serve = stand.serve(Faults::default());
    let first = cancelled_start(&stand, &serve).await;

    let faults = Faults::new();
    let (claimed, go_on) = faults.hold("after-claim");
    let passing = Arc::clone(&stand);
    let pass = tokio::spawn(async move {
        let ops = passing.start().reconciler().unwrap().with_faults(faults);
        sandcastle_server::reconcile(&ops).await
    });
    claimed.await.unwrap();
    let lease = &stand.journal(NAME)["lease"];
    assert_eq!(lease["start"], 2, "{lease:#}");
    assert_eq!(lease["holder"], Value::Null, "{lease:#}");
    assert_ne!(lease["key"], json!(first.args[8]), "{lease:#}");
    fenced(&stand, &first, "this start was replaced").await;

    stand.runs(Runs::Converge);
    let (applying, apply) = stand.faults.hold("mid-apply");
    go_on.send(()).unwrap();
    let lines = pass.await.unwrap();
    assert!(restarted(&lines, NAME, 1, &first.name, 2), "{lines:#?}");
    applying.await.unwrap();
    fenced(&stand, &first, "this start was replaced").await;
    apply.send(()).unwrap();

    let ended = stand.finished().await;
    assert_eq!(ended.execution, last_execution(&stand));
    let result = ended.result.unwrap();
    assert_eq!(
        (result.seq, result.status),
        (1, Status::Ready),
        "{result:?}"
    );
    fenced(&stand, &first, "no execution of seq 1 was launched").await;
    assert_eq!(services_of(&stand).len(), 1, "{:?}", services_of(&stand));
}
