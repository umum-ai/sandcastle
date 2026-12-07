//! `serve` and `sandcastle reconcile` on `gcp` settings: a pass with
//! nothing to do, no reconciler inside `serve` (the scheduled pass is
//! it), a create's first reply and launch made in its request, `serve`'s
//! record renewed by each request after its CPU was frozen, and the expiry
//! event naming the pass's process.

use std::{sync::Arc, time::Duration};

use sandcastle_core::{config::config_id, events, faults::Faults, staging::Status};
use sandcastle_gcp::process::TTL;
use serde_json::{Value, json};

use crate::gcp_world::{
    AGENT, APPROVER, CONFIG, Runs, Stand, exchange, rest,
    walk::{comments, pass, ready},
};

/// The basis of the creates here, a pull request of `demo/hello`.
const BASIS: &str = "demo/hello#3";
/// The staging a create from [`BASIS`] names.
const FROM_BASIS: &str = "hello-3";

/// The line of a pass that did nothing.
const NOTHING: &str = "nothing to do: no delivery to redeliver, no receipt to settle, no staging to recover or expire, nothing to sweep or reclaim, no reply to write";

/// The process a pass's first line names: `sandcastle reconcile <id>`.
fn by(lines: &[String]) -> &str {
    let first = lines.first().map(String::as_str).unwrap_or_default();
    let by = first.strip_prefix("pass of ");
    by.unwrap_or_else(|| panic!("no header: {lines:#?}"))
}

/// The create from [`BASIS`] over REST as the agent: its status and answer.
async fn create_from_basis(router: &axum::Router) -> (u16, Value) {
    let agent = exchange(router, AGENT).await;
    let body = json!({"basis": BASIS});
    rest(router, "POST", "/v1/stagings", &agent, body).await
}

/// A pass with nothing to do says so after its header, and the
/// `Registry`, not built on gcp, is never called: no line names it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pass_with_nothing_to_do_names_its_process_and_says_so() {
    let stand = Stand::new(CONFIG).await;
    let lines = pass(&stand).await;
    assert!(
        by(&lines).starts_with("sandcastle reconcile process."),
        "{lines:#?}"
    );
    assert_eq!(lines[1..], [NOTHING], "{lines:#?}");
}

/// `serve` on gcp runs no pass of its own: a control repository whose
/// config differs from the approved one has nothing pending until a pass
/// reads it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn serve_runs_no_reconciler_and_the_scheduled_pass_reads_the_control_repository() {
    let older = CONFIG.replace("ttl: 1h", "ttl: 2h");
    let stand = Stand::new(&older).await;
    let started = stand.start();
    // nothing else spawns meanwhile: a loop spawned would be one more task
    let tasks = || {
        tokio::runtime::Handle::current()
            .metrics()
            .num_alive_tasks()
    };
    let before = tasks();
    let router = sandcastle::serve::serving(started, vec!["demo-approver".into()]).unwrap();
    assert!(tasks() <= before, "serving spawned a task");
    let approver = exchange(&router, APPROVER).await;
    let configs = || rest(&router, "GET", "/v1/config", &approver, Value::Null);
    let (status, body) = configs().await;
    assert_eq!((status, &body["pending"]), (200, &Value::Null), "{body}");

    pass(&stand).await;
    let (_, body) = configs().await;
    assert_eq!(
        body["pending"]["id"],
        json!(config_id(CONFIG.as_bytes())),
        "{body}"
    );
}

/// A create from a basis, no pass run: its execution launched and its
/// first reply on the pull request posted in the request.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_creates_launch_and_first_reply_are_made_in_its_request() {
    let stand = Stand::new(CONFIG).await;
    stand.runs(Runs::Idle);
    let serve = stand.serve(Faults::default());
    let (status, handle) = create_from_basis(&serve.router).await;
    assert_eq!(status, 200, "{handle}");
    assert_eq!(handle["name"], FROM_BASIS, "{handle}");
    assert_eq!(stand.google.run.executions().len(), 1);
    let replies = comments(&stand, "demo/hello", 3).await;
    assert_eq!(replies.len(), 1, "{replies:#?}");
    assert_eq!(replies[0]["user"]["login"], "sandcastle-stand[bot]");
}

/// `serve`'s record expired while its CPU was frozen (no renewal): a
/// request renews it before it claims, so a pass meanwhile takes over
/// none of its claims, and the command ends with one launch and one reply.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_request_renews_serves_record_before_it_claims_and_a_pass_takes_nothing_over() {
    let stand = Stand::new(CONFIG).await;
    stand.runs(Runs::Idle);
    let faults = Faults::new();
    let (reached, release) = faults.hold("after-claim");
    let serve = Arc::new(stand.serve(faults));
    let agent = exchange(&serve.router, AGENT).await;
    stand.clock.advance(TTL + Duration::from_secs(1));

    let router = serve.router.clone();
    let create = tokio::spawn(async move {
        rest(
            &router,
            "POST",
            "/v1/stagings",
            &agent,
            json!({"basis": BASIS}),
        )
        .await
    });
    reached.await.unwrap();
    let lines = pass(&stand).await;
    assert_eq!(lines[1..], [NOTHING], "{lines:#?}");
    release.send(()).unwrap();

    let (status, handle) = create.await.unwrap();
    assert_eq!(status, 200, "{handle}");
    assert_eq!(stand.google.run.executions().len(), 1);
    assert_eq!(comments(&stand, "demo/hello", 3).await.len(), 1);
    // the next pass, the command settled, finds it all done
    let lines = pass(&stand).await;
    assert!(!lines.iter().any(|l| l.contains(FROM_BASIS)), "{lines:#?}");
    assert_eq!(stand.google.run.executions().len(), 1);
}

/// A pass expires a staging past its TTL; the destroy's log opens with
/// `expired`, its `by` the process the pass's first line names.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_expiry_event_names_the_process_of_the_pass() {
    let stand = Stand::new(CONFIG).await;
    let serve = stand.serve(Faults::default());
    ready(&stand, &serve, "first", json!({})).await;
    stand.clock.advance(Duration::from_hours(1));

    let lines = pass(&stand).await;
    let expired = lines.iter().find_map(|l| {
        let seq = l.strip_prefix("first: expired; queued its destroy as seq ")?;
        seq.parse::<u64>().ok()
    });
    let seq = expired.unwrap_or_else(|| panic!("{lines:#?}"));
    let log = events::read(&*stand.bucket("store"), "first", seq)
        .unwrap()
        .unwrap();
    let first = serde_json::to_value(&log.events[0]).unwrap();
    assert_eq!(first["event"], "expired", "{first}");
    assert_eq!(first["by"], by(&lines), "{first}");
    let destroyed = stand.finished().await.result.unwrap();
    assert_eq!(destroyed.status, Status::Destroyed, "{destroyed:?}");
}
