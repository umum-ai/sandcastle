//! Ambiguous outcomes (PRD §6.6 `attention`, §10): a lock on a staging's `IaC`
//! state that no dead execution of this staging left ends a create, update
//! or destroy in `needs_attention`, naming the lock, with nothing applied;
//! a dead execution's record is released by the next start, which goes on;
//! an approver clears the staging by `unlock` (REST only) or by a new
//! update or destroy; the reconciler and expiry leave it alone.

use crate::common;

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
    assert_ne!(h.docker.labelled("demo", "test"), [] as [String; 0]);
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
        assert_eq!(h.docker.labelled("demo", "test"), [] as [String; 0]);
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
    assert_eq!(h.docker.labelled("demo", "test"), [] as [String; 0]);
    assert_eq!(lock(&h, "demo"), None);
}

/// Asserts the refusal `code` under `status`, with a message.
fn refused(call: &(u16, Value), status: u16, code: &str) {
    assert_eq!(call.0, status, "{}", call.1);
    assert_eq!(call.1["code"], code, "{}", call.1);
    assert_ne!(call.1["message"].as_str().unwrap(), "");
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
    refused(&call, 403, "not_approver");
    unchanged(&h);
    // a wrong id
    let call = unlock(&h, APPROVER, "demo", "0123456789abcdef").await;
    refused(&call, 409, "wrong_lock");
    unchanged(&h);
    // the record replaced by one with the same id: another generation
    h.iac.write_lock("demo", &other.id, OPERATOR);
    let call = unlock(&h, APPROVER, "demo", &other.id).await;
    refused(&call, 409, "stale_lock");
    unchanged(&h);
    // replaced by another id
    h.iac.take("demo", "someone-else");
    let call = unlock(&h, APPROVER, "demo", &other.id).await;
    refused(&call, 409, "stale_lock");
    unchanged(&h);
    // removed
    h.iac.locks.lock().unwrap().clear();
    let call = unlock(&h, APPROVER, "demo", &other.id).await;
    refused(&call, 409, "stale_lock");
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
async fn mcp_lists_no_unlock_tool_and_names_both_causes() {
    let h = Harness::new();
    let approver = token_for(KEY, APPROVER, BASE, 4_000_000_000);
    for token in [&*TOKEN, &approver] {
        let (status, body) = h.send(mcp(Some(token), "tools/list", json!({}))).await;
        assert_eq!(status, 200, "{body}");
        let listed = rpc_result(&body);
        let tools = listed["result"]["tools"].as_array().unwrap();
        assert_ne!(tools.as_slice(), [] as [Value; 0]);
        assert!(
            !tools
                .iter()
                .any(|t| t["name"].as_str().unwrap().contains("unlock")),
            "{tools:?}"
        );
        // the descriptions name the cause of containers outside the state
        for name in ["create_staging", "get_staging", "wait_staging"] {
            let tool = tools.iter().find(|t| t["name"] == name).unwrap();
            let description = tool["description"].as_str().unwrap();
            assert!(
                description.contains("outside_state"),
                "{name}: {description}"
            );
        }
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
        let replacement = if same_id {
            h.iac.write_lock("demo", &other.id, OPERATOR)
        } else {
            h.iac.take("demo", "another@host")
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

    // the lock removed by hand: the refusal names the lock as recorded and
    // says an approver's command reads it again, never that it is present
    h.iac.locks.lock().unwrap().clear();
    let no = h.create("demo", json!({})).await.unwrap_err();
    assert!(no.starts_with("approver_required: "), "{no}");
    assert!(no.contains(&other.id) && no.contains(OPERATOR), "{no}");
    assert!(
        no.contains("as recorded") && no.contains("reads the lock again"),
        "{no}"
    );
    assert!(!no.contains("is locked"), "{no}");
    unchanged(&h);
    // the approver's update converges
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
    assert_eq!(h.docker.labelled("demo", "test"), [] as [String; 0]);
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

// Containers outside the state (`attention.cause` `outside_state`): before
// an apply, a container labelled with the staging and the instance that no
// managed container resource of its state is (by id) ends the seq in
// `needs_attention`, nothing applied.

/// web's container in the harness's stack.
const WEB: &str = "sandcastle_test_demo_web";

/// The names and ids of a block's `attention.resources`.
fn outside(result: &ResultBlock) -> Vec<(String, String)> {
    let attention = result.attention.as_ref().expect("attention");
    assert_eq!(
        attention.cause,
        sandcastle_core::staging::Cause::OutsideState
    );
    let resources = attention.resources.iter();
    resources.map(|r| (r.name.clone(), r.id.clone())).collect()
}

/// A ready `demo` whose web container was then taken out of its state by
/// hand (`state rm`), and an update (web at `feature`) run to its end: the
/// seq 2 block.
async fn outside_update(h: &Harness) -> ResultBlock {
    h.ready("demo", json!({})).await;
    h.iac.state_rm("demo", "docker_container.web");
    let handle = h.create("demo", json!({"web": "feature"})).await.unwrap();
    assert_eq!(handle["seq"], 2);
    let result = h.run("demo", 2).await;
    assert_eq!(result.status, Status::NeedsAttention, "{:?}", result.error);
    result
}

/// What the directory `-chdir=` of an import command names.
fn chdir(import: &str) -> std::path::PathBuf {
    let word = import
        .split(' ')
        .find_map(|w| w.trim_matches('\'').strip_prefix("-chdir="));
    word.expect("a -chdir").into()
}

#[tokio::test]
async fn an_update_meeting_a_container_outside_the_state_needs_attention_on_every_surface_and_applies_nothing()
 {
    let h = Harness::new();
    let result = outside_update(&h).await;
    let id = h.docker.id_of(WEB);
    assert_eq!(outside(&result), [(WEB.to_owned(), id.clone())]);
    let attention = result.attention.clone().unwrap();
    assert!(attention.message.unwrap().contains("<address>"));
    let import = &attention.resources[0].import;
    assert!(import.contains(&format!(" '<address>' {id}")), "{import}");
    assert!(
        import.contains(&h.shipped().display().to_string()),
        "{import}"
    );
    assert!(
        import.contains("-state=")
            && import.contains("init")
            && import.contains("TF_VAR_instance=test"),
        "{import}"
    );
    // the directory it names is there while the seq is the latest
    assert!(chdir(import).join("main.tf").is_file(), "{import}");
    // nothing applied: the first apply only; the lock taken is released
    assert_eq!(h.iac.applies.lock().unwrap().len(), 1);
    assert_eq!(lock(&h, "demo"), None);
    assert_eq!(journal(&h, "demo").1["locker"], Value::Null);
    let get = h.get("demo").await.unwrap();
    assert_eq!(get["status"], "needs_attention");
    assert_eq!(get["attention"]["cause"], "outside_state");
    assert_eq!(h.wait("demo", 2, 0).await.unwrap(), get);
    let (status, rest_get) = rest(&h, "demo-agent", "GET", "/stagings/demo", None).await;
    assert_eq!((status, &rest_get), (200, &get));
    let path = "/stagings/demo/wait?seq=2&timeout_seconds=0";
    assert_eq!(
        rest(&h, "demo-agent", "GET", path, None).await,
        (200, get.clone())
    );
    let list = h.list().await.unwrap();
    assert_eq!(list["stagings"][0]["attention"], get["attention"]);
    assert_eq!(
        rest(&h, "demo-agent", "GET", "/stagings", None).await,
        (200, list)
    );
    // the event carries the same resources
    let logs = h.logs("demo", 2).await.unwrap();
    let events = logs["events"].as_array().unwrap();
    let event = events
        .iter()
        .find(|e| e["event"] == "needs_attention")
        .unwrap();
    assert_eq!(event["resources"], get["attention"]["resources"]);
    assert_eq!(events.last().unwrap()["event"], "finished");
    assert!(!events.iter().any(|e| e["event"] == "apply_bundle"));
}

#[tokio::test]
async fn a_create_meeting_two_labelled_containers_names_both_and_applies_nothing() {
    let h = Harness::new();
    h.docker.create("left-by-hand", "demo", "test");
    h.docker.create("another", "demo", "test");
    h.create("demo", json!({})).await.unwrap();
    let result = h.run("demo", 1).await;
    assert_eq!(result.status, Status::NeedsAttention, "{:?}", result.error);
    let ids = [h.docker.id_of("left-by-hand"), h.docker.id_of("another")];
    assert_eq!(
        outside(&result),
        [
            ("left-by-hand".to_owned(), ids[0].clone()),
            ("another".into(), ids[1].clone())
        ]
    );
    assert!(h.iac.applies.lock().unwrap().is_empty());
    assert_eq!(lock(&h, "demo"), None);
}

#[tokio::test]
async fn a_held_container_is_matched_by_id_not_by_name() {
    // renamed, it is still the container the state holds: the update goes on
    let h = Harness::new();
    h.ready("demo", json!({})).await;
    h.docker.rename(WEB, "renamed-by-hand");
    h.create("demo", json!({"web": "feature"})).await.unwrap();
    let result = h.run("demo", 2).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    assert!(!h.docker.has("renamed-by-hand", "demo", "test"));
    // another container under its name: outside
    let h = Harness::new();
    h.ready("demo", json!({})).await;
    h.docker.remove(WEB);
    h.docker.create(WEB, "demo", "test");
    h.create("demo", json!({"web": "feature"})).await.unwrap();
    let result = h.run("demo", 2).await;
    assert_eq!(outside(&result), [(WEB.to_owned(), h.docker.id_of(WEB))]);
}

#[tokio::test]
async fn containers_of_another_staging_or_instance_are_ignored_and_a_staging_with_none_converges() {
    let h = Harness::new();
    h.docker.create("of-bb", "bb", "test");
    h.docker.create("of-other-instance", "demo", "epic-b");
    h.ready("demo", json!({})).await;
    h.create("demo", json!({"web": "feature"})).await.unwrap();
    let result = h.run("demo", 2).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    assert_eq!(result.attention, None);
    assert_eq!(h.iac.applies.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn expiry_leaves_a_staging_with_a_container_outside_its_state_which_keeps_its_slot() {
    let h = Harness::new();
    outside_update(&h).await;
    h.ready("bb", json!({})).await;
    h.ready("cc", json!({})).await;
    let starts = h.executor.starts().len();
    for _ in 0..3 {
        h.advance(TTL);
        pass(&h).await;
    }
    let result = block(h.get("demo").await.unwrap());
    assert_eq!(result.status, Status::NeedsAttention);
    assert!(!journal(&h, "demo").1["expired"].as_bool().unwrap());
    let launched: Vec<_> = h.executor.starts()[starts..]
        .iter()
        .map(|(n, _)| n.clone())
        .collect();
    assert!(!launched.contains(&"demo".to_owned()), "{launched:?}");
    let no = h.create("dd", json!({})).await.unwrap_err();
    assert!(no.starts_with("staging_limit: "), "{no}");
}

#[tokio::test]
async fn a_non_approver_is_refused_naming_the_containers_and_unlock_finds_no_lock() {
    let h = Harness::new();
    outside_update(&h).await;
    let id = h.docker.id_of(WEB);
    let before = (journal(&h, "demo"), h.executor.starts().len());
    let unchanged = |h: &Harness| {
        assert_eq!((journal(h, "demo"), h.executor.starts().len()), before);
    };
    *h.github.down.lock().unwrap() = Some("connection refused".into());
    for no in [
        h.create("demo", json!({})).await.unwrap_err(),
        h.destroy("demo").await.unwrap_err(),
    ] {
        assert!(no.starts_with("approver_required: "), "{no}");
        assert!(
            no.contains("outside its IaC state") && no.contains(WEB) && no.contains(&id),
            "{no}"
        );
        unchanged(&h);
    }
    let body = json!({"name": "demo", "overrides": {}});
    let call = rest(&h, "demo-agent", "POST", "/stagings", Some(body)).await;
    refused(&call, 409, "approver_required");
    refused(
        &rest(&h, "demo-agent", "DELETE", "/stagings/demo", None).await,
        409,
        "approver_required",
    );
    unchanged(&h);
    *h.github.down.lock().unwrap() = None;
    refused(
        &unlock(&h, APPROVER, "demo", "0123456789abcdef").await,
        409,
        "not_waiting_on_lock",
    );
    unchanged(&h);
}

#[tokio::test]
async fn an_approver_s_update_checks_again_and_converges_once_each_container_is_imported_or_removed()
 {
    let h = Harness::new();
    outside_update(&h).await;
    let web = h.docker.id_of(WEB);
    // one imported, as its command would: the state holds it again
    let mut resources = h.iac.resources("demo").unwrap();
    resources.push(("docker_container.web".into(), web.clone()));
    h.iac.write_state("demo", &resources).unwrap();
    // a container started by hand with the staging's labels
    h.docker.create("by-hand", "demo", "test");
    let body = json!({"name": "demo", "overrides": {"web": "feature"}});
    let (status, handle) = rest(&h, APPROVER, "POST", "/stagings", Some(body.clone())).await;
    assert_eq!((status, &handle["seq"]), (200, &json!(3)), "{handle}");
    let result = h.run("demo", 3).await;
    assert_eq!(
        outside(&result),
        [("by-hand".to_owned(), h.docker.id_of("by-hand"))]
    );
    // again while it remains: the seq before ends superseded
    let (_, handle) = rest(&h, APPROVER, "POST", "/stagings", Some(body.clone())).await;
    assert_eq!(handle["seq"], 4);
    assert_eq!(
        block(h.wait("demo", 3, 0).await.unwrap()).status,
        Status::Superseded
    );
    let result = h.run("demo", 4).await;
    assert_eq!(
        outside(&result),
        [("by-hand".to_owned(), h.docker.id_of("by-hand"))]
    );
    // removed by hand: the next approver's update converges
    h.docker.remove("by-hand");
    let (_, handle) = rest(&h, APPROVER, "POST", "/stagings", Some(body)).await;
    let result = h.run("demo", handle["seq"].as_u64().unwrap()).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    assert_eq!(h.iac.applies.lock().unwrap().len(), 2);
    // every labelled container is held by the state; the imported one replaced
    assert!(!h.docker.listed("demo", "test").iter().any(|c| c.id == web));
    assert_eq!(
        h.docker.listed("demo", "test").len(),
        h.iac.addresses("demo").unwrap().len()
    );
}

#[tokio::test]
async fn an_approver_s_destroy_removes_what_the_state_holds_and_fails_naming_the_stray() {
    let h = Harness::new();
    outside_update(&h).await;
    let (status, handle) = rest(&h, APPROVER, "DELETE", "/stagings/demo", None).await;
    assert_eq!((status, &handle["seq"]), (200, &json!(3)), "{handle}");
    let result = h.run("demo", 3).await;
    assert_eq!(result.status, Status::Failed);
    let error = result.error.unwrap();
    assert!(error.message.contains(WEB), "{}", error.message);
    assert_eq!(h.docker.labelled("demo", "test"), [WEB]);
}

#[tokio::test]
async fn an_approver_s_destroy_after_a_blocked_create_removes_the_imported_container_and_names_the_stray()
 {
    let h = Harness::new();
    h.docker.create("imported", "demo", "test");
    h.docker.create("stray", "demo", "test");
    h.create("demo", json!({})).await.unwrap();
    assert_eq!(h.run("demo", 1).await.status, Status::NeedsAttention);
    // one imported with its command: the state holds it
    let id = h.docker.id_of("imported");
    h.iac
        .write_state("demo", &[("docker_container.imported".into(), id)])
        .unwrap();
    let (status, handle) = rest(&h, APPROVER, "DELETE", "/stagings/demo", None).await;
    assert_eq!((status, &handle["seq"]), (200, &json!(2)), "{handle}");
    let result = h.run("demo", 2).await;
    assert_eq!(result.status, Status::Failed);
    let error = result.error.unwrap();
    assert!(error.message.contains("stray"), "{}", error.message);
    assert!(!error.message.contains("imported"), "{}", error.message);
    assert_eq!(h.docker.labelled("demo", "test"), ["stray"]);
}
