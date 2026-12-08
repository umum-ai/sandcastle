//! Recovery on `gcp` settings with no manual action: an execution of the
//! converge job cancelled (its run stopped where it is) or lost (deleted,
//! unknown to Cloud Run) is restarted by the next pass, which takes its seq
//! to its end: a build it left running on Cloud Build is found by its
//! attempt tag and taken, never submitted again; a pending bundle it left is
//! replayed alone, the replay launched with no GitHub token. Three dead
//! starts end the seq `failed` at `start`, as on the local adapter.

use sandcastle_core::{
    faults::Faults,
    ops::{LEASE_LIVENESS, POLL},
    staging::Status,
};
use serde_json::{Value, json};

use crate::gcp_world::{
    AGENT, APPROVER, CONFIG, Runs, Serve, Stand, exchange, rest,
    walk::{create, events, get, last_execution, pass, ready, restarted},
};

const NAME: &str = "first";

/// How many tokens the fake minted with a scope: an execution's (the App's
/// own, a pass's, have none).
async fn scoped(stand: &Stand) -> usize {
    let tokens = stand.tokens().await;
    let all = tokens["tokens"].as_array().unwrap().iter();
    all.filter(|t| !t["scope"].is_null()).count()
}

/// The approval `id` over REST, its execution not awaited.
async fn approve(serve: &Serve, id: &str) {
    let approver = exchange(&serve.router, APPROVER).await;
    let path = format!("/v1/approvals/{id}");
    let (status, body) = rest(&serve.router, "POST", &path, &approver, Value::Null).await;
    assert_eq!(status, 200, "{body}");
}

/// The approved seq's execution, stopped after taking the lease, is
/// cancelled: a pass starts it again; that start, stopped the same way, is
/// lost (deleted): the next pass starts a third, which ends `ready`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancelled_then_a_lost_execution_are_restarted_by_passes_and_the_seq_is_ready() {
    let stand = Stand::new(CONFIG).await;
    let serve = stand.serve(Faults::default());
    let waiting = create(&stand, &serve, NAME, json!({})).await;
    let id = waiting.approval.unwrap().id;

    let reached = stand.faults.arm("after-lease");
    approve(&serve, &id).await;
    reached.await.unwrap();
    let cancelled = last_execution(&stand);
    stand.cancel(&cancelled).await;

    let reached = stand.faults.arm("after-lease");
    let lines = pass(&stand).await;
    assert!(restarted(&lines, NAME, 1, &cancelled, 2), "{lines:#?}");
    reached.await.unwrap();
    let lost = last_execution(&stand);
    stand.lose(&lost).await;

    let lines = pass(&stand).await;
    assert!(restarted(&lines, NAME, 1, &lost, 3), "{lines:#?}");
    let ended = stand.finished().await;
    let result = ended.result.unwrap();
    assert_eq!(
        (result.seq, result.status),
        (1, Status::Ready),
        "{result:?}"
    );
    assert_eq!(ended.execution, last_execution(&stand));
    let dead: Vec<Value> = (events(&serve, NAME, 1).await.into_iter())
        .filter(|e| e["event"] == "dead_holder")
        .collect();
    assert_eq!(dead.len(), 2, "{dead:#?}");
    assert_eq!(
        (&dead[0]["holder"], &dead[1]["holder"]),
        (&json!(cancelled), &json!(lost))
    );
}

/// The approved seq's execution is cancelled while its build is `WORKING`
/// on Cloud Build: the next start finds the build by its attempt tag, waits
/// for it and takes its image; the result links that build's `logUrl`, and
/// nothing is submitted again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_build_left_working_by_a_cancelled_execution_is_found_by_its_tag_and_taken() {
    let stand = Stand::new(CONFIG).await;
    let serve = stand.serve(Faults::default());
    let waiting = create(&stand, &serve, NAME, json!({})).await;
    let id = waiting.approval.unwrap().id;

    stand.google.build.hold_builds();
    approve(&serve, &id).await;
    // its build's poll, and its lease's renewal
    stand.clock.until_sleeping(2).await;
    let builds = stand.google.build.builds();
    let [build] = builds.as_slice() else {
        panic!("{builds:#?}")
    };
    assert_eq!(build["status"], "WORKING", "{build:#}");
    let cancelled = last_execution(&stand);
    stand.cancel(&cancelled).await;
    // it renewed its lease when it took it: dead once that renewal is stale
    stand.clock.advance(LEASE_LIVENESS);

    let lines = pass(&stand).await;
    assert!(restarted(&lines, NAME, 1, &cancelled, 2), "{lines:#?}");
    stand.clock.until_sleeping(2).await;
    let build_id = build["id"].as_str().unwrap();
    stand.google.build.finish(build_id, "SUCCESS");
    stand.clock.advance(POLL);
    let result = stand.finished().await.result.unwrap();
    assert_eq!(result.status, Status::Ready, "{result:?}");

    assert_eq!(stand.google.build.builds().len(), 1, "submitted again");
    let log_url = build["logUrl"].as_str().unwrap();
    assert!(log_url.contains(build_id), "{log_url}");
    let hello = &result.builds["hello"];
    assert_eq!(hello.link, log_url);
    assert_eq!(
        &hello.digest,
        stand.google.build.pushed().values().next().unwrap()
    );
    let taken = (events(&serve, NAME, 1).await.into_iter())
        .find(|e| e["event"] == "claim_taken")
        .expect("the claim was taken over");
    assert_eq!(taken["holder"], json!(cancelled), "{taken:#}");
}

/// Every start dies: the pass after the third ends the seq `failed` at
/// `start`, naming its starts, and no fourth is ever started.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn three_dead_starts_fail_the_seq_at_start_and_no_fourth_is_started() {
    let stand = Stand::new(CONFIG).await;
    stand.runs(Runs::Die);
    let serve = stand.serve(Faults::default());
    let agent = exchange(&serve.router, AGENT).await;
    let body = json!({"name": NAME});
    let (status, handle) = rest(&serve.router, "POST", "/v1/stagings", &agent, body).await;
    assert_eq!(status, 200, "{handle}");
    for start in 2..=3 {
        let dead = last_execution(&stand);
        let lines = pass(&stand).await;
        assert!(restarted(&lines, NAME, 1, &dead, start), "{lines:#?}");
    }
    let dead = last_execution(&stand);
    let lines = pass(&stand).await;
    let last = format!(
        "{NAME} seq 1: holder {dead} of start 3 is dead; it was the last start, the seq ends failed"
    );
    assert!(lines.contains(&last), "{lines:#?}");
    let got = get(&serve, NAME).await;
    assert_eq!(got["status"], "failed", "{got:#}");
    assert_eq!(got["error"]["step"], "start", "{got:#}");
    let message = got["error"]["message"].as_str().unwrap();
    assert!(message.contains("starts 1 to 3"), "{message}");

    pass(&stand).await;
    assert_eq!(stand.google.run.executions().len(), 3);
}

/// Ready on `main`, then updated to `feature`: the update's execution is
/// cancelled during the apply of its pending bundle, whose digest differs
/// from the last good one. The pass's start is launched with no token minted
/// or given and replays that bundle alone, building nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pending_bundle_left_mid_apply_is_replayed_alone_with_no_token() {
    let stand = Stand::new(CONFIG).await;
    let serve = stand.serve(Faults::default());
    ready(&stand, &serve, NAME, json!({})).await;
    let good = stand.journal(NAME)["good"].clone();

    let reached = stand.faults.arm("mid-apply");
    let agent = exchange(&serve.router, AGENT).await;
    let body = json!({"name": NAME, "overrides": {"hello": "feature"}});
    let (status, handle) = rest(&serve.router, "POST", "/v1/stagings", &agent, body).await;
    assert_eq!(status, 200, "{handle}");
    let seq = handle["seq"].as_u64().unwrap();
    reached.await.unwrap();
    let journal = stand.journal(NAME);
    let pending = journal["pending"]["bundle"].clone();
    assert!(pending.is_string() && pending != good, "{journal:#}");
    let (applies, builds) = (
        stand.tofu.applies.lock().unwrap().len(),
        stand.google.build.builds().len(),
    );
    let cancelled = last_execution(&stand);
    stand.cancel(&cancelled).await;

    let minted = scoped(&stand).await;
    let lines = pass(&stand).await;
    assert!(restarted(&lines, NAME, seq, &cancelled, 2), "{lines:#?}");
    let result = stand.finished().await.result.unwrap();
    assert_eq!(
        (result.seq, result.status),
        (seq, Status::Ready),
        "{result:?}"
    );

    let runs = stand.google.run.executions();
    assert!(runs.last().unwrap().env.is_empty(), "{runs:?}");
    assert_eq!(
        scoped(&stand).await,
        minted,
        "a token was minted for the replay"
    );
    assert_eq!(stand.google.build.builds().len(), builds, "built again");
    assert_eq!(stand.tofu.applies.lock().unwrap().len(), applies + 1);
    // the cancelled apply's event, then the replay's, both of the pending bundle
    let bundles: Vec<(Value, Value)> = (events(&serve, NAME, seq).await.into_iter())
        .filter(|e| e["event"] == "apply_bundle")
        .map(|e| (e["bundle"].clone(), e["replay"].clone()))
        .collect();
    assert_eq!(
        bundles,
        [
            (pending.clone(), json!(false)),
            (pending.clone(), json!(true))
        ]
    );
    assert_eq!(stand.journal(NAME)["good"], pending);
}
