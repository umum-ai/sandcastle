//! Ambiguous outcomes (PRD §6.6 `attention`, §10): a lock on a staging's IaC
//! state that no dead execution of this staging left ends a create, update
//! or destroy in `needs_attention`, naming the lock, with nothing applied;
//! a dead execution's record is released by the next start, which goes on;
//! an approver clears the staging by `unlock` (REST only) or by a new
//! update or destroy; the reconciler and expiry leave it alone.

mod common;

use axum::body::Body;
use axum::http::Request;
use common::{APPROVER, BASE, Harness, KEY, TOKEN, TTL, block, mcp, rpc_result, token_for};
use sandcastle_core::{
    providers::StateLock,
    staging::{ResultBlock, Status},
};
use serde_json::{Value, json};

/// Who leaves the foreign lock in these tests.
const OPERATOR: &str = "operator@laptop";

async fn pass(h: &Harness) {
    sandcastle_server::reconcile(&h.ops).await;
}

/// A REST call as `login`: the status and the JSON answer.
async fn rest(
    h: &Harness,
    login: &str,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> (u16, Value) {
    let token = token_for(KEY, login, BASE, 4_000_000_000);
    let request = Request::builder()
        .method(method)
        .uri(format!("/v1{path}"))
        .header("authorization", format!("Bearer {token}"));
    let body = body.map_or_else(Body::empty, |b| Body::from(b.to_string()));
    let (status, text) = h.send(request.body(body).unwrap()).await;
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

/// `unlock <name> <lock>` over REST as `login`.
async fn unlock(h: &Harness, login: &str, name: &str, lock: &str) -> (u16, Value) {
    let path = format!("/stagings/{name}/unlock/{lock}");
    rest(h, login, "POST", &path, None).await
}

/// The staging's journal record and its generation.
fn journal(h: &Harness, name: &str) -> (u64, Value) {
    let record = &h.store.dump()[&format!("journal/{name}")];
    (
        record.generation,
        serde_json::from_slice(&record.value).unwrap(),
    )
}

fn lock(h: &Harness, name: &str) -> Option<StateLock> {
    h.iac.locks.lock().unwrap().get(name).cloned()
}

/// The block's `attention` for a lock: `{cause: lock, lock: {id, holder}}`.
fn attention(lock: &StateLock) -> Value {
    json!({"cause": "lock", "lock": {"id": lock.id, "holder": lock.holder}})
}

/// The names of the events of a seq's log, over MCP.
async fn events(h: &Harness, name: &str, seq: u64) -> Vec<String> {
    let logs = h.logs(name, seq).await.unwrap();
    let events = logs["events"].as_array().unwrap().iter();
    events
        .map(|e| e["event"].as_str().unwrap().to_owned())
        .collect()
}

/// A ready `demo` whose state another writer then locked, and an update
/// (web at `feature`) run to its end: the seq 2 block.
async fn locked_update(h: &Harness) -> (StateLock, ResultBlock) {
    h.ready("demo", json!({})).await;
    let other = h.iac.take("demo", OPERATOR);
    let handle = h.create("demo", json!({"web": "feature"})).await.unwrap();
    assert_eq!(handle["seq"], 2);
    let result = h.run("demo", 2).await;
    assert_eq!(result.status, Status::NeedsAttention, "{:?}", result.error);
    (other, result)
}

/// A ready `demo` whose state another writer then locked, and a destroy run
/// to its end: the seq 2 block.
async fn locked_destroy(h: &Harness) -> (StateLock, ResultBlock) {
    h.ready("demo", json!({})).await;
    let other = h.iac.take("demo", OPERATOR);
    assert_eq!(h.destroy("demo").await.unwrap()["seq"], 2);
    let result = h.run("demo", 2).await;
    assert_eq!(result.status, Status::NeedsAttention, "{:?}", result.error);
    (other, result)
}

/// Asserts that `get`, `wait` and `list` over MCP and REST show seq `seq`
/// of `name` in `needs_attention` naming `lock`, the same on both.
async fn shown(h: &Harness, name: &str, seq: u64, lock: &StateLock) {
    let get = h.get(name).await.unwrap();
    assert_eq!(get["status"], "needs_attention");
    assert_eq!(get["attention"], attention(lock));
    assert_eq!(get["error"], Value::Null);
    assert_eq!(h.wait(name, seq, 0).await.unwrap(), get);
    let (status, rest_get) = rest(h, "demo-agent", "GET", &format!("/stagings/{name}"), None).await;
    assert_eq!((status, &rest_get), (200, &get));
    let path = format!("/stagings/{name}/wait?seq={seq}&timeout_seconds=0");
    assert_eq!(
        rest(h, "demo-agent", "GET", &path, None).await,
        (200, get.clone())
    );
    let list = h.list().await.unwrap();
    let entry = list["stagings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == name)
        .unwrap()
        .clone();
    assert_eq!(entry["status"], "needs_attention");
    assert_eq!(entry["attention"], attention(lock));
    assert_eq!(
        rest(h, "demo-agent", "GET", "/stagings", None).await,
        (200, list)
    );
}

#[tokio::test]
async fn a_foreign_lock_ends_an_update_in_needs_attention_on_every_surface_and_nothing_is_applied()
{
    let h = Harness::new();
    let (other, result) = locked_update(&h).await;
    let lock_ = result.attention.clone().unwrap().lock.unwrap();
    assert_eq!(
        (lock_.id, lock_.holder),
        (other.id.clone(), OPERATOR.into())
    );
    // nothing applied: the first apply only, the record untouched
    assert_eq!(h.iac.applies.lock().unwrap().len(), 1);
    assert_eq!(lock(&h, "demo"), Some(other.clone()));
    shown(&h, "demo", 2, &other).await;
    // the journal keeps the lock's id and generation
    let (_, j) = journal(&h, "demo");
    assert_eq!(
        j["foreign"],
        json!({"id": other.id, "generation": other.generation, "holder": OPERATOR})
    );
    assert_eq!(j["lease"], Value::Null);
    let log = events(&h, "demo", 2).await;
    assert_eq!(log[log.len() - 2..], ["needs_attention", "finished"]);
}

#[tokio::test]
async fn a_foreign_lock_ends_a_destroy_in_needs_attention_and_nothing_is_destroyed() {
    let h = Harness::new();
    let (other, _) = locked_destroy(&h).await;
    assert!(h.iac.destroys.lock().unwrap().is_empty());
    assert!(!h.docker.labelled("demo", "test").is_empty());
    assert_eq!(lock(&h, "demo"), Some(other.clone()));
    shown(&h, "demo", 2, &other).await;
}

#[tokio::test]
async fn a_pending_wait_with_a_timeout_returns_the_lock_as_soon_as_the_seq_needs_attention() {
    let h = Harness::new();
    h.ready("demo", json!({})).await;
    let other = h.iac.take("demo", OPERATOR);
    assert_eq!(h.destroy("demo").await.unwrap()["seq"], 2);
    let now = h.now();
    let mcp_wait = async { block(h.wait("demo", 2, 900).await.unwrap()) };
    let path = "/stagings/demo/wait?seq=2&timeout_seconds=900";
    let rest_wait = rest(&h, "demo-agent", "GET", path, None);
    // both waits read `converging` and sleep; then the destroy meets the lock
    let run = async {
        h.clock.until_sleeping(2).await;
        h.run("demo", 2).await
    };
    let (waited, (status, rested), result) = tokio::join!(mcp_wait, rest_wait, run);
    assert_eq!(result.status, Status::NeedsAttention);
    assert_eq!(waited.status, Status::NeedsAttention);
    assert_eq!(waited.attention.unwrap().lock.unwrap().id, other.id);
    assert_eq!((status, &rested["attention"]), (200, &attention(&other)));
    assert_eq!(h.now(), now);
}

#[tokio::test]
async fn a_dead_execution_s_record_in_a_destroy_is_released_by_the_next_start_and_the_staging_destroyed()
 {
    for point in ["after-lock", "mid-destroy"] {
        let h = Harness::new();
        h.ready("demo", json!({})).await;
        h.destroy("demo").await.unwrap();
        let dead = h.crash_at(point, "demo", 2).await;
        let held = lock(&h, "demo").unwrap();
        assert_eq!(held.holder, dead, "{point}");
        assert_eq!(journal(&h, "demo").1["locker"], json!(dead));
        pass(&h).await;
        let result = h.run("demo", 2).await;
        assert_eq!(
            result.status,
            Status::Destroyed,
            "{point}: {:?}",
            result.error
        );
        assert_eq!(lock(&h, "demo"), None, "{point}");
        assert_eq!(journal(&h, "demo").1["locker"], Value::Null);
        assert!(
            events(&h, "demo", 2)
                .await
                .contains(&"lock_released".into())
        );
        assert!(h.docker.labelled("demo", "test").is_empty());
    }
}

#[tokio::test]
async fn a_dead_execution_stopped_right_after_taking_the_record_is_released_and_the_seq_ends_ready()
{
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    let dead = h.crash_at("after-lock", "demo", 1).await;
    assert_eq!(lock(&h, "demo").unwrap().holder, dead);
    assert!(h.iac.applies.lock().unwrap().is_empty());
    pass(&h).await;
    let result = h.run("demo", 1).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    assert_eq!(lock(&h, "demo"), None);
    assert!(
        events(&h, "demo", 1)
            .await
            .contains(&"lock_released".into())
    );
}

#[tokio::test]
async fn a_dead_execution_stopped_mid_apply_is_released_and_its_pending_bundle_replayed() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    h.crash_at("mid-apply", "demo", 1).await;
    let pending = journal(&h, "demo").1["pending"]["bundle"].clone();
    pass(&h).await;
    let result = h.run("demo", 1).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    let logs = h.logs("demo", 1).await.unwrap();
    let replay = logs["events"]
        .as_array()
        .unwrap()
        .iter()
        .rfind(|e| e["event"] == "apply_bundle")
        .unwrap()
        .clone();
    assert_eq!(
        (&replay["bundle"], &replay["replay"]),
        (&pending, &json!(true))
    );
    assert_eq!(lock(&h, "demo"), None);
}

#[tokio::test]
async fn unlock_with_the_lock_s_id_restarts_a_waiting_update_which_converges_to_ready() {
    let h = Harness::new();
    let (other, _) = locked_update(&h).await;
    let starts = h.executor.starts().len();
    let (status, answer) = unlock(&h, APPROVER, "demo", &other.id).await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(
        answer,
        json!({"name": "demo", "seq": 2, "lock": {"id": other.id, "holder": OPERATOR}})
    );
    assert_eq!(h.executor.starts().len(), starts + 1);
    let (_, j) = journal(&h, "demo");
    assert_eq!(j["result"]["status"], "converging");
    assert_eq!(
        j["unlocked"],
        json!({"id": other.id, "generation": other.generation, "by": APPROVER})
    );
    let result = h.run("demo", 2).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    assert_eq!(result.attention, None);
    assert_eq!(result.composition["web"].requested, "feature");
    assert_eq!(lock(&h, "demo"), None);
    assert_eq!(h.iac.applies.lock().unwrap().len(), 2);
    let log = events(&h, "demo", 2).await;
    let unlocked = log.iter().position(|e| e == "unlocked").unwrap();
    let released = log.iter().position(|e| e == "lock_released").unwrap();
    assert!(unlocked < released, "{log:?}");
}

#[tokio::test]
async fn unlock_of_a_waiting_destroy_resumes_it_as_a_destroy_which_ends_destroyed() {
    let h = Harness::new();
    let (other, _) = locked_destroy(&h).await;
    assert_eq!(unlock(&h, APPROVER, "demo", &other.id).await.0, 200);
    let result = h.run("demo", 2).await;
    assert_eq!(result.status, Status::Destroyed, "{:?}", result.error);
    assert!(h.docker.labelled("demo", "test").is_empty());
    assert_eq!(lock(&h, "demo"), None);
}

/// Asserts the refusal `code` under `status`, with a message.
fn refused(call: (u16, Value), status: u16, code: &str) {
    assert_eq!(call.0, status, "{}", call.1);
    assert_eq!(call.1["code"], code, "{}", call.1);
    assert!(!call.1["message"].as_str().unwrap().is_empty());
}

#[tokio::test]
async fn unlock_is_refused_changing_nothing_for_a_wrong_or_stale_lock_a_ready_staging_or_a_non_approver()
 {
    let h = Harness::new();
    let (other, _) = locked_update(&h).await;
    let before = (journal(&h, "demo"), h.executor.starts().len());
    let unchanged = |h: &Harness| {
        assert_eq!((journal(h, "demo"), h.executor.starts().len()), before);
    };
    // not an approver
    let call = unlock(&h, "demo-agent", "demo", &other.id).await;
    refused(call, 403, "not_approver");
    unchanged(&h);
    // a wrong id
    let call = unlock(&h, APPROVER, "demo", "0123456789abcdef").await;
    refused(call, 409, "wrong_lock");
    unchanged(&h);
    // the record replaced by one with the same id: another generation
    h.iac.write_lock("demo", &other.id, OPERATOR);
    let call = unlock(&h, APPROVER, "demo", &other.id).await;
    refused(call, 409, "stale_lock");
    unchanged(&h);
    // replaced by another id
    h.iac.take("demo", "someone-else");
    let call = unlock(&h, APPROVER, "demo", &other.id).await;
    refused(call, 409, "stale_lock");
    unchanged(&h);
    // removed
    h.iac.locks.lock().unwrap().clear();
    let call = unlock(&h, APPROVER, "demo", &other.id).await;
    refused(call, 409, "stale_lock");
    unchanged(&h);
    // a staging waiting on no lock
    h.ready("ready", json!({})).await;
    let starts = h.executor.starts().len();
    let ready = journal(&h, "ready");
    let (status, body) = unlock(&h, APPROVER, "ready", &other.id).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (409, Some("not_waiting_on_lock"))
    );
    assert_eq!(journal(&h, "ready"), ready);
    assert_eq!(h.executor.starts().len(), starts);
    // no such staging
    let (status, body) = unlock(&h, APPROVER, "nope", &other.id).await;
    assert_eq!((status, body["code"].as_str()), (404, Some("not_found")));
}

#[tokio::test]
async fn mcp_lists_no_unlock_tool() {
    let h = Harness::new();
    let approver = token_for(KEY, APPROVER, BASE, 4_000_000_000);
    for token in [&*TOKEN, &approver] {
        let (status, body) = h.send(mcp(Some(token), "tools/list", json!({}))).await;
        assert_eq!(status, 200, "{body}");
        let listed = rpc_result(&body);
        let tools = listed["result"]["tools"].as_array().unwrap();
        assert!(!tools.is_empty());
        assert!(
            !tools
                .iter()
                .any(|t| t["name"].as_str().unwrap().contains("unlock")),
            "{tools:?}"
        );
    }
}

#[tokio::test]
async fn an_unlock_stopped_after_its_journal_write_is_restarted_by_the_reconciler_and_converges() {
    let h = Harness::new();
    let (other, _) = locked_update(&h).await;
    let starts = h.executor.starts().len();
    let reached = h.faults.arm("after-unlock");
    tokio::select! {
        biased;
        _ = reached => {}
        r = unlock(&h, APPROVER, "demo", &other.id) => panic!("{r:?}"),
    }
    assert_eq!(h.executor.starts().len(), starts);
    assert_eq!(journal(&h, "demo").1["result"]["status"], "converging");
    pass(&h).await;
    assert_eq!(h.executor.starts().len(), starts + 1);
    let result = h.run("demo", 2).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
}

#[tokio::test]
async fn a_run_stopped_after_an_accepted_unlock_is_restarted_by_the_reconciler_and_converges() {
    let h = Harness::new();
    let (other, _) = locked_update(&h).await;
    assert_eq!(unlock(&h, APPROVER, "demo", &other.id).await.0, 200);
    h.crash_at("after-lease", "demo", 2).await;
    pass(&h).await;
    let result = h.run("demo", 2).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    assert_eq!(lock(&h, "demo"), None);
}

#[tokio::test]
async fn a_record_replaced_after_an_accepted_unlock_survives_and_the_seq_needs_attention_again() {
    for same_id in [true, false] {
        let h = Harness::new();
        let (other, _) = locked_update(&h).await;
        assert_eq!(unlock(&h, APPROVER, "demo", &other.id).await.0, 200);
        let replacement = match same_id {
            true => h.iac.write_lock("demo", &other.id, OPERATOR),
            false => h.iac.take("demo", "another@host"),
        };
        let result = h.run("demo", 2).await;
        assert_eq!(result.status, Status::NeedsAttention, "{same_id}");
        assert_eq!(
            serde_json::to_value(result.attention).unwrap(),
            attention(&replacement)
        );
        assert_eq!(lock(&h, "demo"), Some(replacement.clone()));
        assert_eq!(
            journal(&h, "demo").1["foreign"]["generation"],
            replacement.generation
        );
        assert_eq!(h.iac.applies.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn a_reconciler_pass_starts_nothing_for_a_staging_that_needs_attention_even_with_its_lock_gone()
 {
    let h = Harness::new();
    locked_update(&h).await;
    h.iac.locks.lock().unwrap().clear();
    let starts = h.executor.starts().len();
    let before = journal(&h, "demo");
    for _ in 0..3 {
        pass(&h).await;
        h.advance(30);
    }
    assert_eq!(h.executor.starts().len(), starts);
    assert_eq!(journal(&h, "demo"), before);
    assert_eq!(
        block(h.get("demo").await.unwrap()).status,
        Status::NeedsAttention
    );
}

#[tokio::test]
async fn only_an_approver_s_update_or_destroy_clears_a_staging_that_needs_attention() {
    let h = Harness::new();
    let (other, _) = locked_update(&h).await;
    let before = (journal(&h, "demo"), h.executor.starts().len());
    let unchanged = |h: &Harness| {
        assert_eq!((journal(h, "demo"), h.executor.starts().len()), before);
    };
    // a non-approver's update and destroy, over MCP and REST, hear that an
    // approver must act even while GitHub, which an update resolves its
    // refs on, does not answer
    *h.github.down.lock().unwrap() = Some("connection refused".into());
    let no = h.create("demo", json!({})).await.unwrap_err();
    assert!(no.starts_with("approver_required: "), "{no}");
    assert!(no.contains("an approver must act"), "{no}");
    assert!(no.contains(&other.id), "{no}");
    unchanged(&h);
    let no = h.destroy("demo").await.unwrap_err();
    assert!(no.starts_with("approver_required: "), "{no}");
    unchanged(&h);
    let body = json!({"name": "demo", "overrides": {}});
    let (status, answer) = rest(&h, "demo-agent", "POST", "/stagings", Some(body)).await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (409, Some("approver_required"))
    );
    let (status, answer) = rest(&h, "demo-agent", "DELETE", "/stagings/demo", None).await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (409, Some("approver_required"))
    );
    unchanged(&h);
    *h.github.down.lock().unwrap() = None;

    // the lock removed by hand, the approver's update converges
    h.iac.locks.lock().unwrap().clear();
    let body = json!({"name": "demo", "overrides": {"web": "feature"}});
    let (status, handle) = rest(&h, APPROVER, "POST", "/stagings", Some(body)).await;
    assert_eq!((status, &handle["seq"]), (200, &json!(3)), "{handle}");
    let result = h.run("demo", 3).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    // the seq that needed attention ended superseded by it
    assert_eq!(
        block(h.wait("demo", 2, 0).await.unwrap()).status,
        Status::Superseded
    );
}

#[tokio::test]
async fn an_approver_s_destroy_of_a_staging_that_needs_attention_with_its_lock_gone_destroys_it() {
    let h = Harness::new();
    locked_update(&h).await;
    h.iac.locks.lock().unwrap().clear();
    let (status, handle) = rest(&h, APPROVER, "DELETE", "/stagings/demo", None).await;
    assert_eq!((status, &handle["seq"]), (200, &json!(3)), "{handle}");
    let result = h.run("demo", 3).await;
    assert_eq!(result.status, Status::Destroyed, "{:?}", result.error);
    assert!(h.docker.labelled("demo", "test").is_empty());
}

#[tokio::test]
async fn expiry_leaves_a_staging_that_needs_attention_which_keeps_its_slot_of_the_limit() {
    let h = Harness::new();
    locked_update(&h).await;
    h.ready("bb", json!({})).await;
    h.ready("cc", json!({})).await;
    let starts = h.executor.starts().len();
    h.advance(TTL * 3);
    pass(&h).await;
    pass(&h).await;
    let result = block(h.get("demo").await.unwrap());
    assert_eq!(result.status, Status::NeedsAttention);
    assert!(!journal(&h, "demo").1["expired"].as_bool().unwrap());
    // the other two expired and their destroys were launched; demo's was not
    let launched: Vec<_> = h.executor.starts()[starts..]
        .iter()
        .map(|(n, _)| n.clone())
        .collect();
    assert!(!launched.contains(&"demo".to_owned()), "{launched:?}");
    let no = h.create("dd", json!({})).await.unwrap_err();
    assert!(no.starts_with("staging_limit: "), "{no}");
}
