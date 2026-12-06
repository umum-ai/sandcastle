//! `create` and `destroy` by comment (PRD §6.5, §6.6 `basis`) on the real
//! router and core: signed deliveries to the webhook, the in-memory Store,
//! the clock the test moves, the GitHub double of the bot's comments (which
//! edits a comment as GitHub's `PATCH` does). A command is admitted as over
//! the other surfaces, under the comment's id with the surface `comment`,
//! the issue as its basis, which binds the staging it creates until it is
//! destroyed; its one reply is posted at admission and edited in place by
//! `serve`'s pass until it shows its seq's end, which the journal keeps for
//! it when a newer seq comes first.

use crate::common;

use axum::{body::Body, http::Request};
use common::{
    APPROVER, BASE, HELLO_URL, Harness, INTERVAL, KEY, TTL, block, comment_event, deliver_to,
    token_for,
};
use sandcastle_core::{
    providers::IssueComment,
    replies::{self, Reply, marker},
    staging::Status,
};
use serde_json::{Value, json};

const REPO: &str = "demo/hello";
const OPERATOR: &str = "operator@laptop";

/// Delivers comment `id` with `body` on issue `number` of [`REPO`].
async fn comment(h: &Harness, id: u64, number: u64, body: &str) -> u16 {
    deliver_to(h.router.clone(), &comment_event(id, REPO, number, body)).await
}

/// The one comment of issue `number` ending with the marker of comment
/// `id`: its reply.
fn reply(h: &Harness, number: u64, id: u64) -> IssueComment {
    let marker = marker(&id.to_string());
    let all: Vec<_> = h.comments.on(REPO, number);
    let replies: Vec<_> = all.iter().filter(|c| c.body.ends_with(&marker)).collect();
    let [reply] = replies.as_slice() else {
        panic!("{all:#?}")
    };
    (*reply).clone()
}

/// The YAML block of a reply, as JSON.
fn yaml(reply: &IssueComment) -> Value {
    let (_, block) = reply.body.split_once("```yaml\n").expect(&reply.body);
    let (block, _) = block.split_once("```").unwrap();
    serde_yaml::from_str(block).unwrap()
}

/// The record of the reply to comment `id`.
fn record(h: &Harness, id: u64) -> Reply {
    replies::read(&*h.store, &id.to_string())
        .unwrap()
        .unwrap()
        .1
}

/// How many edits of comment `c` were asked.
fn edits(h: &Harness, c: u64) -> usize {
    let edits = h.comments.edits.lock().unwrap();
    edits.iter().filter(|(id, _)| *id == c).count()
}

/// Every comment id an edit was asked for.
fn edited(h: &Harness) -> Vec<u64> {
    let edits = h.comments.edits.lock().unwrap();
    edits.iter().map(|(id, _)| *id).collect()
}

/// The staging's journal record, as JSON.
fn journal(h: &Harness, name: &str) -> Value {
    let record = &h.store.dump()[&format!("journal/{name}")];
    serde_json::from_slice(&record.value).unwrap()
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

async fn publish(h: &Harness) -> Vec<String> {
    h.ops.publish().await
}

#[tokio::test]
async fn a_create_by_comment_is_the_issues_and_its_one_reply_goes_through_approval_to_ready() {
    let h = Harness::new();
    h.change_stack("infra-new");
    assert_eq!(comment(&h, 1001, 1, "sandcastle create").await, 202);
    let receipt = h.receipt("1001");
    assert_eq!(receipt["surface"], "comment");
    assert_eq!(receipt["state"], "admitted");
    assert_eq!(
        receipt["command"],
        json!({"op": "up", "name": "hello-1", "overrides": {}, "basis": "demo/hello#1", "pull": false})
    );
    let posted = reply(&h, 1, 1001);
    assert!(posted.body.starts_with("> sandcastle create\n"));
    let shown = yaml(&posted);
    assert_eq!(
        (&shown["name"], &shown["seq"], &shown["status"]),
        (&json!("hello-1"), &json!(1), &json!("converging"))
    );
    assert_eq!(shown["basis"], "demo/hello#1");

    let waiting = h.run("hello-1", 1).await;
    assert_eq!(waiting.status, Status::AwaitingApproval);
    let approval = waiting.approval.unwrap();
    assert_eq!(
        publish(&h).await,
        [format!(
            "reply to comment 1001: edited comment {}",
            posted.id
        )]
    );
    let shown = yaml(&reply(&h, 1, 1001));
    assert_eq!(shown["status"], "awaiting_approval");
    assert_eq!(shown["approval"]["id"], approval.id.as_str());
    assert_eq!(
        shown["approval"]["components"],
        serde_json::to_value(&approval.components).unwrap()
    );

    let (status, _) = h.approve_as(APPROVER, &approval.id).await;
    assert_eq!(status, 200);
    assert_eq!(h.run("hello-1", 1).await.status, Status::Ready);
    publish(&h).await;
    let ended = reply(&h, 1, 1001);
    assert_eq!(ended.id, posted.id);
    let shown = yaml(&ended);
    assert_eq!(shown["status"], "ready");
    assert_eq!(shown["basis"], "demo/hello#1");
    assert_eq!(shown["urls"]["hello"], HELLO_URL);
    assert_eq!(shown, h.get("hello-1").await.unwrap());
    assert_eq!(h.comments.on(REPO, 1).len(), 1, "never a second comment");
    assert_eq!(*h.comments.posts.lock().unwrap(), 1);
    assert_eq!(edited(&h), [posted.id, posted.id]);
    assert!(record(&h, 1001).ended);

    // a reply showing a result is not edited again
    h.advance(INTERVAL);
    assert_eq!(publish(&h).await, [] as [String; 0]);
    assert_eq!(edits(&h, posted.id), 2);
}

#[tokio::test]
async fn a_reply_shows_needs_attention_and_goes_on_to_ready_after_an_unlock_over_rest() {
    let h = Harness::new();
    assert_eq!(comment(&h, 1101, 1, "sandcastle create").await, 202);
    h.run("hello-1", 1).await;
    let other = h.iac.take("hello-1", OPERATOR);
    let update = "sandcastle create hello-1 web=feature";
    assert_eq!(comment(&h, 1102, 1, update).await, 202);
    assert_eq!(h.run("hello-1", 2).await.status, Status::NeedsAttention);
    publish(&h).await;
    let posted = reply(&h, 1, 1102);
    let shown = yaml(&posted);
    assert_eq!(shown["status"], "needs_attention");
    assert_eq!(
        shown["attention"],
        json!({"cause": "lock", "lock": {"id": other.id, "holder": OPERATOR}})
    );

    let path = format!("/stagings/hello-1/unlock/{}", other.id);
    assert_eq!(rest(&h, APPROVER, "POST", &path, None).await.0, 200);
    assert_eq!(h.run("hello-1", 2).await.status, Status::Ready);
    publish(&h).await;
    let ended = reply(&h, 1, 1102);
    assert_eq!(ended.id, posted.id);
    let shown = yaml(&ended);
    assert_eq!(shown["status"], "ready");
    assert_eq!(shown["composition"]["web"]["requested"], "feature");
    assert_eq!(shown["basis"], "demo/hello#1");
}

#[tokio::test]
async fn the_basis_shows_in_get_wait_and_status_by_comment_and_is_null_without_one() {
    let h = Harness::new();
    assert_eq!(comment(&h, 1201, 1, "sandcastle create").await, 202);
    h.run("hello-1", 1).await;
    let get = h.get("hello-1").await.unwrap();
    assert_eq!(get["basis"], "demo/hello#1");
    assert_eq!(h.wait("hello-1", 1, 0).await.unwrap(), get);
    let rest_get = rest(&h, "demo-agent", "GET", "/stagings/hello-1", None).await;
    assert_eq!(rest_get, (200, get.clone()));
    let path = "/stagings/hello-1/wait?seq=1&timeout_seconds=0";
    assert_eq!(
        rest(&h, "demo-agent", "GET", path, None).await,
        (200, get.clone())
    );
    assert_eq!(comment(&h, 1202, 1, "sandcastle status").await, 202);
    assert_eq!(yaml(&reply(&h, 1, 1202)), get);

    h.ready("plain", json!({})).await;
    let get = h.get("plain").await.unwrap();
    assert_eq!(get["basis"], Value::Null);
    let rest_get = rest(&h, "demo-agent", "GET", "/stagings/plain", None).await;
    assert_eq!(rest_get.1["basis"], Value::Null);
}

#[tokio::test]
async fn an_update_from_its_issue_or_over_rest_keeps_the_basis_and_rest_destroys_a_bound_staging() {
    let h = Harness::new();
    assert_eq!(comment(&h, 1301, 1, "sandcastle create").await, 202);
    h.run("hello-1", 1).await;
    let update = "sandcastle create hello-1 web=feature";
    assert_eq!(comment(&h, 1302, 1, update).await, 202);
    assert_eq!(h.run("hello-1", 2).await.status, Status::Ready);
    publish(&h).await;
    let shown = yaml(&reply(&h, 1, 1302));
    assert_eq!(
        (&shown["seq"], &shown["status"]),
        (&json!(2), &json!("ready"))
    );
    assert_eq!(shown["composition"]["web"]["requested"], "feature");
    assert_eq!(shown["basis"], "demo/hello#1");

    let body = json!({"name": "hello-1", "overrides": {"web": "main"}});
    let (status, handle) = rest(&h, "demo-agent", "POST", "/stagings", Some(body)).await;
    assert_eq!((status, &handle["seq"]), (200, &json!(3)), "{handle}");
    assert_eq!(h.run("hello-1", 3).await.status, Status::Ready);
    assert_eq!(h.get("hello-1").await.unwrap()["basis"], "demo/hello#1");

    let (status, handle) = rest(&h, "demo-agent", "DELETE", "/stagings/hello-1", None).await;
    assert_eq!((status, &handle["seq"]), (200, &json!(4)), "{handle}");
    assert_eq!(h.run("hello-1", 4).await.status, Status::Destroyed);
}

#[tokio::test]
async fn a_comment_updates_and_destroys_a_live_unbound_staging_which_stays_unbound() {
    let h = Harness::new();
    h.ready("plain", json!({})).await;
    let update = "sandcastle create plain web=feature";
    assert_eq!(comment(&h, 1351, 1, update).await, 202);
    assert_eq!(h.run("plain", 2).await.status, Status::Ready);
    publish(&h).await;
    let shown = yaml(&reply(&h, 1, 1351));
    assert_eq!(
        (&shown["status"], &shown["basis"]),
        (&json!("ready"), &Value::Null)
    );
    assert_eq!(h.get("plain").await.unwrap()["basis"], Value::Null);

    // another issue may too: nothing binds it
    assert_eq!(comment(&h, 1352, 2, "sandcastle destroy plain").await, 202);
    assert_eq!(h.run("plain", 3).await.status, Status::Destroyed);
    publish(&h).await;
    let shown = yaml(&reply(&h, 2, 1352));
    assert_eq!(
        (&shown["status"], &shown["basis"]),
        (&json!("destroyed"), &Value::Null)
    );
    assert_eq!(h.get("plain").await.unwrap()["basis"], Value::Null);
}

#[tokio::test]
async fn another_issue_naming_a_bound_staging_is_refused_and_the_name_is_free_once_destroyed_or_expired()
 {
    let h = Harness::new();
    let _serve = h.serve_background();
    h.clock.until_sleeping(1).await;
    assert_eq!(comment(&h, 1401, 1, "sandcastle create").await, 202);
    h.run("hello-1", 1).await;
    let before = h.store.dump()["journal/hello-1"].clone();
    let starts = h.executor.starts();
    for (id, body) in [
        (1402, "sandcastle create hello-1 web=feature"),
        (1403, "sandcastle destroy hello-1"),
    ] {
        assert_eq!(comment(&h, id, 2, body).await, 202);
        let refused = reply(&h, 2, id);
        assert!(
            refused.body.contains("is bound to demo/hello#1")
                && refused.body.contains("bound_elsewhere"),
            "{}",
            refused.body
        );
        assert!(!refused.body.contains("```yaml"), "{}", refused.body);
        assert!(record(&h, id).ended);
        assert_eq!(h.receipt(&id.to_string())["state"], "rejected");
    }
    assert_eq!(
        h.store.dump()["journal/hello-1"],
        before,
        "the journal unchanged"
    );
    assert_eq!(h.executor.starts(), starts);

    // destroyed from its issue: the name is free for another
    assert_eq!(comment(&h, 1404, 1, "sandcastle destroy").await, 202);
    assert_eq!(h.run("hello-1", 2).await.status, Status::Destroyed);
    assert_eq!(comment(&h, 1405, 2, "sandcastle create hello-1").await, 202);
    let created = h.get("hello-1").await.unwrap();
    assert_eq!(
        (&created["seq"], &created["basis"]),
        (&json!(3), &json!("demo/hello#2"))
    );
    let expires = h.now().as_secs() + TTL;
    h.run("hello-1", 3).await;

    // expired: refused from #1 while its down runs, free once it ended
    common::ticks_until(&h, expires, "hello-1", 3).await;
    assert_eq!(h.seq("hello-1").await, 4);
    assert_eq!(comment(&h, 1406, 1, "sandcastle create hello-1").await, 202);
    assert!(reply(&h, 1, 1406).body.contains("is bound to demo/hello#2"));
    assert_eq!(h.run("hello-1", 4).await.status, Status::Destroyed);
    assert_eq!(comment(&h, 1407, 1, "sandcastle create hello-1").await, 202);
    let created = h.get("hello-1").await.unwrap();
    assert_eq!(
        (&created["seq"], &created["basis"]),
        (&json!(5), &json!("demo/hello#1"))
    );
}

#[tokio::test]
async fn replies_end_failed_destroyed_or_refused_and_are_not_edited_again() {
    let h = Harness::new();
    *h.builder.fail.lock().unwrap() = Some("#2 RUN make\nmake: *** [all] Error 2\n".into());
    assert_eq!(comment(&h, 1501, 1, "sandcastle create").await, 202);
    assert_eq!(h.run("hello-1", 1).await.status, Status::Failed);
    publish(&h).await;
    let failed = yaml(&reply(&h, 1, 1501));
    assert_eq!(failed["status"], "failed");
    assert_eq!(failed["error"]["step"], "build");
    assert!(
        failed["error"]["excerpt"]
            .as_str()
            .unwrap()
            .contains("Error 2"),
        "{failed}"
    );
    let links = failed["error"]["links"].as_array().unwrap();
    assert_ne!(links.as_slice(), [] as [Value; 0]);
    assert!(
        links.iter().all(|l| l.as_str().unwrap().starts_with(BASE)),
        "{links:?}"
    );

    *h.builder.fail.lock().unwrap() = None;
    assert_eq!(comment(&h, 1502, 1, "sandcastle destroy").await, 202);
    assert_eq!(h.run("hello-1", 2).await.status, Status::Destroyed);
    publish(&h).await;
    let destroyed = yaml(&reply(&h, 1, 1502));
    assert_eq!(
        (&destroyed["seq"], &destroyed["status"]),
        (&json!(2), &json!("destroyed"))
    );

    // refused at admission: the refusal is the whole answer
    let unresolved = "sandcastle create other hello=no-such-branch";
    assert_eq!(comment(&h, 1503, 1, unresolved).await, 202);
    let refused = reply(&h, 1, 1503);
    assert!(refused.body.contains("unresolved_ref"), "{}", refused.body);
    assert!(record(&h, 1503).ended);

    let edits = h.comments.edits.lock().unwrap().len();
    assert_eq!(comment(&h, 1504, 1, "sandcastle create").await, 202);
    h.run("hello-1", 3).await;
    h.advance(INTERVAL);
    publish(&h).await;
    let last = h.comments.edits.lock().unwrap().last().unwrap().0;
    assert_eq!(last, reply(&h, 1, 1504).id);
    assert_eq!(
        h.comments.edits.lock().unwrap().len(),
        edits + 1,
        "only the new reply's"
    );
}

#[tokio::test]
async fn a_reply_ends_superseded_when_a_newer_seq_comes_while_it_waits_or_converges() {
    let h = Harness::new();
    h.change_stack("infra-new");
    assert_eq!(comment(&h, 1551, 1, "sandcastle create").await, 202);
    assert_eq!(h.run("hello-1", 1).await.status, Status::AwaitingApproval);
    let update = "sandcastle create hello-1 web=feature";
    assert_eq!(comment(&h, 1552, 1, update).await, 202);
    publish(&h).await;
    let shown = yaml(&reply(&h, 1, 1551));
    assert_eq!(
        (&shown["status"], &shown["superseded_by"], &shown["basis"]),
        (&json!("superseded"), &json!(2), &Value::Null)
    );
    let waited = h.wait("hello-1", 1, 0).await.unwrap();
    assert_eq!(shown, waited);
    assert_eq!(h.get("hello-1").await.unwrap()["basis"], "demo/hello#1");

    // seq 2 still converges: an update over REST supersedes it
    let body = json!({"name": "hello-1", "overrides": {"web": "main"}});
    assert_eq!(
        rest(&h, "demo-agent", "POST", "/stagings", Some(body))
            .await
            .0,
        200
    );
    publish(&h).await;
    let shown = yaml(&reply(&h, 1, 1552));
    assert_eq!(
        (&shown["seq"], &shown["status"], &shown["superseded_by"]),
        (&json!(2), &json!("superseded"), &json!(3))
    );
    assert_eq!(shown["basis"], Value::Null);
    let edited = edits(&h, reply(&h, 1, 1551).id);
    publish(&h).await;
    assert_eq!(edits(&h, reply(&h, 1, 1551).id), edited);
}

/// Each case: the reply's seq ends with comment writes refused, a newer seq
/// comes before any pass, then writes come back: the old reply shows its
/// own seq's end, taken from what the journal kept, and is not edited again.
#[tokio::test]
async fn a_seqs_end_is_kept_for_its_reply_when_a_newer_seq_comes_before_the_pass() {
    let h = Harness::new();
    // ready, then an expiry's down
    let expires = h.now().as_secs() + TTL;
    assert_eq!(comment(&h, 1601, 1, "sandcastle create").await, 202);
    *h.comments.refuse.lock().unwrap() = true;
    h.run("hello-1", 1).await;
    h.advance(expires - h.now().as_secs());
    sandcastle_server::reconcile(&h.ops).await;
    assert_eq!(h.seq("hello-1").await, 2);
    assert_eq!(journal(&h, "hello-1")["kept"]["1"]["status"], "ready");
    *h.comments.refuse.lock().unwrap() = false;
    publish(&h).await;
    let shown = yaml(&reply(&h, 1, 1601));
    assert_eq!(
        (&shown["seq"], &shown["status"]),
        (&json!(1), &json!("ready"))
    );
    assert_eq!(journal(&h, "hello-1")["kept"], json!({}));
    assert_eq!(journal(&h, "hello-1")["commented"], json!([]));
    h.run("hello-1", 2).await;

    // failed, then an update over REST
    *h.builder.fail.lock().unwrap() = Some("make: *** [all] Error 2\n".into());
    assert_eq!(comment(&h, 1602, 2, "sandcastle create").await, 202);
    *h.comments.refuse.lock().unwrap() = true;
    assert_eq!(h.run("hello-2", 1).await.status, Status::Failed);
    *h.builder.fail.lock().unwrap() = None;
    let body = json!({"name": "hello-2", "overrides": {}});
    assert_eq!(
        rest(&h, "demo-agent", "POST", "/stagings", Some(body))
            .await
            .0,
        200
    );
    *h.comments.refuse.lock().unwrap() = false;
    publish(&h).await;
    let shown = yaml(&reply(&h, 2, 1602));
    assert_eq!(
        (&shown["seq"], &shown["status"]),
        (&json!(1), &json!("failed"))
    );
    assert_eq!(shown["error"]["step"], "build");

    // destroyed, then a create by comment
    assert_eq!(comment(&h, 1603, 2, "sandcastle destroy").await, 202);
    *h.comments.refuse.lock().unwrap() = true;
    assert_eq!(h.run("hello-2", 3).await.status, Status::Destroyed);
    assert_eq!(comment(&h, 1604, 2, "sandcastle create").await, 202);
    assert_eq!(h.seq("hello-2").await, 4);
    *h.comments.refuse.lock().unwrap() = false;
    publish(&h).await;
    let shown = yaml(&reply(&h, 2, 1603));
    assert_eq!(
        (&shown["seq"], &shown["status"]),
        (&json!(3), &json!("destroyed"))
    );
    assert_eq!(yaml(&reply(&h, 2, 1604))["seq"], 4);

    // each old reply shows its end and is not edited again
    let ended: Vec<u64> = [(1, 1601), (2, 1602), (2, 1603)]
        .iter()
        .map(|(n, id)| reply(&h, *n, *id).id)
        .collect();
    let counts: Vec<usize> = ended.iter().map(|c| edits(&h, *c)).collect();
    h.run("hello-2", 4).await;
    h.advance(INTERVAL);
    publish(&h).await;
    let after: Vec<usize> = ended.iter().map(|c| edits(&h, *c)).collect();
    assert_eq!(after, counts);
}

#[tokio::test]
async fn an_edit_refused_by_github_stays_owed_and_a_later_pass_makes_it() {
    let h = Harness::new();
    let _serve = h.serve_background();
    h.clock.until_sleeping(1).await;
    h.change_stack("infra-new");
    assert_eq!(comment(&h, 1701, 1, "sandcastle create").await, 202);
    let posted = reply(&h, 1, 1701);
    let waiting = h.run("hello-1", 1).await;
    assert_eq!(waiting.status, Status::AwaitingApproval);
    *h.comments.refuse.lock().unwrap() = true;
    h.tick().await;
    let asked = h.comments.edits.lock().unwrap().clone();
    let [(id, body)] = asked.as_slice() else {
        panic!("{asked:?}")
    };
    assert_eq!(*id, posted.id);
    assert!(body.contains("status: awaiting_approval"), "{body}");
    assert_eq!(reply(&h, 1, 1701), posted, "the comment unchanged");
    assert!(!record(&h, 1701).shown);

    let (status, _) = h.approve_as(APPROVER, &waiting.approval.unwrap().id).await;
    assert_eq!(status, 200);
    assert_eq!(h.run("hello-1", 1).await.status, Status::Ready);
    *h.comments.refuse.lock().unwrap() = false;
    h.tick().await;
    let ended = reply(&h, 1, 1701);
    assert_eq!(ended.id, posted.id);
    assert_eq!(yaml(&ended)["status"], "ready");
    assert!(record(&h, 1701).shown);
    h.tick().await;
    assert_eq!(edits(&h, posted.id), 2);
}

#[tokio::test]
async fn an_edit_whose_answer_was_lost_is_settled_after_a_restart_not_made_again() {
    let mut h = Harness::new();
    assert_eq!(comment(&h, 1801, 1, "sandcastle create").await, 202);
    let posted = reply(&h, 1, 1801);
    h.run("hello-1", 1).await;
    *h.comments.withhold.lock().unwrap() = true;
    assert!(publish(&h).await.is_empty(), "no answer: not recorded");
    assert_eq!(yaml(&reply(&h, 1, 1801))["status"], "ready", "applied");
    assert!(!record(&h, 1801).shown);

    h.restart();
    *h.comments.withhold.lock().unwrap() = false;
    assert_eq!(
        publish(&h).await,
        [format!("reply to comment 1801: comment {}", posted.id)]
    );
    assert!(record(&h, 1801).shown);
    assert_eq!(edits(&h, posted.id), 1);
    assert_eq!(publish(&h).await, [] as [String; 0]);
}

#[tokio::test]
async fn a_restarted_serve_brings_the_reply_of_a_converging_seq_to_its_end() {
    let mut h = Harness::new();
    assert_eq!(comment(&h, 1901, 1, "sandcastle create").await, 202);
    let posted = reply(&h, 1, 1901);
    h.restart();
    assert_eq!(h.run("hello-1", 1).await.status, Status::Ready);
    publish(&h).await;
    let ended = reply(&h, 1, 1901);
    assert_eq!(
        (ended.id, yaml(&ended)["status"].clone()),
        (posted.id, json!("ready"))
    );
}

#[tokio::test]
async fn a_crash_between_the_reply_record_and_the_receipt_admits_once_and_a_redelivery_nothing() {
    let mut h = Harness::new();
    let reached = h.faults.arm("after-reply-record");
    tokio::select! {
        biased;
        _ = reached => {}
        status = comment(&h, 2001, 1, "sandcastle create") => panic!("{status}"),
    }
    assert!(replies::read(&*h.store, "2001").unwrap().is_some());
    let dump = h.store.dump();
    assert!(!dump.contains_key("receipts/2001"));
    assert!(!dump.contains_key("journal/hello-1"));

    h.restart();
    assert_eq!(comment(&h, 2001, 1, "sandcastle create").await, 204);
    assert!(!h.store.dump().contains_key("receipts/2001"));
    assert_eq!(
        h.comments.on(REPO, 1),
        [] as [sandcastle_core::providers::IssueComment; 0]
    );

    let done = publish(&h).await;
    assert_eq!(h.receipt("2001")["state"], "admitted");
    let posted = reply(&h, 1, 2001);
    assert_eq!(
        done,
        [format!("reply to comment 2001: comment {}", posted.id)]
    );
    assert_eq!(yaml(&posted)["seq"], 1);
    assert_eq!(h.executor.starts(), [("hello-1".into(), 1)]);

    // the same delivery again: nothing admitted, nothing posted
    let stored = h.store.dump();
    assert_eq!(comment(&h, 2001, 1, "sandcastle create").await, 204);
    assert_eq!(publish(&h).await, [] as [String; 0]);
    assert_eq!(h.store.dump(), stored);
    assert_eq!(h.comments.on(REPO, 1).len(), 1);
    assert_eq!(h.executor.starts().len(), 1);
}

/// Only the bot's own recorded reply is ever edited: not another comment
/// carrying its marker, nor a recorded comment that is not the bot's.
#[tokio::test]
async fn no_edit_touches_a_comment_that_is_not_the_bots_recorded_reply() {
    use sandcastle_core::store::Store;
    let h = Harness::new();
    assert_eq!(comment(&h, 2101, 1, "sandcastle create").await, 202);
    let posted = reply(&h, 1, 2101);
    let forged = IssueComment {
        id: 42,
        login: "demo-agent".into(),
        bot: false,
        body: format!("a quote\n\n{}", marker("2101")),
    };
    let on = |c: IssueComment| (REPO.to_owned(), 1, c);
    h.comments.posted.lock().unwrap().push(on(forged.clone()));
    h.run("hello-1", 1).await;
    publish(&h).await;
    assert_eq!(edited(&h), [posted.id]);

    // a record pointing at another's comment is not edited
    assert_eq!(
        comment(&h, 2102, 1, "sandcastle create hello-1 web=feature").await,
        202
    );
    let (generation, mut owed) = replies::read(&*h.store, "2102").unwrap().unwrap();
    (owed.comment, owed.shown) = (Some(42), false);
    let value = serde_json::to_vec(&owed).unwrap();
    h.store.put("replies/2102", &value, generation).unwrap();
    h.run("hello-1", 2).await;
    publish(&h).await;
    assert_eq!(edited(&h), [posted.id]);
    let still: Vec<_> = h
        .comments
        .on(REPO, 1)
        .into_iter()
        .filter(|c| c.id == 42)
        .collect();
    assert_eq!(still, [forged]);
    assert_eq!(block(h.get("hello-1").await.unwrap()).status, Status::Ready);
}

/// A comment whose id is a request id another surface used for another
/// command takes nothing of that command: it is refused as over REST.
#[tokio::test]
async fn a_comment_with_the_request_id_of_another_command_is_refused_request_id_reused() {
    let h = Harness::new();
    h.create_with("3001", "plain", json!({})).await.unwrap();
    let plain = journal(&h, "plain");
    assert_eq!(comment(&h, 3001, 1, "sandcastle create").await, 202);
    let body = reply(&h, 1, 3001).body;
    assert!(body.contains("(`request_id_reused`)"), "{body}");
    assert!(record(&h, 3001).ended);
    assert_eq!(journal(&h, "plain"), plain);
    assert!(!h.store.dump().contains_key("journal/hello-1"));
}

/// A destroy by comment of a destroyed staging is answered with that end,
/// kept under the comment's id until its reply has it: a reply whose first
/// write is lost, or whose receipt's answer is lost, shows it once a create
/// came before the next pass, beside another such reply, and the comment
/// admitted again destroys nothing.
#[tokio::test]
async fn a_destroy_by_comment_of_a_destroyed_staging_keeps_its_end_for_its_reply() {
    let mut h = Harness::new();
    h.create("hello-1", json!({})).await.unwrap();
    h.run("hello-1", 1).await;
    h.call("destroy_staging", json!({"name": "hello-1"}))
        .await
        .unwrap();
    assert_eq!(h.run("hello-1", 2).await.status, Status::Destroyed);
    let destroyed = h.get("hello-1").await.unwrap();
    drop(h.store.hold(|key, value| {
        key == "receipts/3101" && String::from_utf8_lossy(value).contains("admitted")
    }));
    assert_eq!(comment(&h, 3101, 1, "sandcastle destroy").await, 202);
    assert_eq!(h.receipt("3101")["state"], "received");
    drop(h.store.hold(|key, value| {
        key == "replies/3102" && String::from_utf8_lossy(value).contains("status: destroyed")
    }));
    assert_eq!(comment(&h, 3102, 1, "sandcastle destroy").await, 202);
    assert_eq!(comment(&h, 3103, 1, "sandcastle destroy").await, 202);
    assert_eq!(yaml(&reply(&h, 1, 3103)), destroyed);
    assert_eq!(h.comments.on(REPO, 1).len(), 1, "the others not recorded");
    assert_eq!(h.seq("hello-1").await, 2, "no new seq");
    h.create("hello-1", json!({})).await.unwrap();
    assert_eq!(h.seq("hello-1").await, 3);

    h.restart();
    publish(&h).await;
    for id in [3101, 3102, 3103] {
        assert_eq!(yaml(&reply(&h, 1, id)), destroyed, "{id}");
        assert!(record(&h, id).ended);
    }
    assert_eq!(h.receipt("3101")["state"], "admitted");
    assert_eq!(h.seq("hello-1").await, 3, "no destroy admitted");
    assert_eq!(h.executor.starts().len(), 3);
    assert_eq!(journal(&h, "hello-1")["answered"], json!({}));
}

/// The first reply shows the block its admission wrote, even when another
/// pass launched the execution before the delivery took it and the seq
/// already waits for approval: the pass then edits it to the wait.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_first_reply_is_its_admissions_though_another_pass_ran_the_seq_meanwhile() {
    let h = Harness::new();
    h.change_stack("infra-new");
    let release = h.store.hold(|key, value| {
        key == "receipts/3202" && String::from_utf8_lossy(value).contains("admitted")
    });
    let delivery = tokio::spawn({
        let router = h.router.clone();
        async move { deliver_to(router, &comment_event(3202, REPO, 1, "sandcastle create")).await }
    });
    h.store.entered.notified().await;
    h.ops.reconcile("serve").await;
    assert_eq!(h.executor.starts(), [("hello-1".into(), 1)]);
    assert_eq!(h.run("hello-1", 1).await.status, Status::AwaitingApproval);
    release.send(()).unwrap();
    assert_eq!(delivery.await.unwrap(), 202);
    let posted = reply(&h, 1, 3202);
    assert_eq!(yaml(&posted)["status"], "converging");
    publish(&h).await;
    let waiting = reply(&h, 1, 3202);
    assert_eq!(waiting.id, posted.id);
    assert_eq!(yaml(&waiting)["status"], "awaiting_approval");
}

/// The first reply shows its seq under way, however fast the execution
/// launched at its admission runs: the launch waits for the body.
#[tokio::test]
async fn the_first_reply_shows_its_seq_converging_and_the_pass_shows_the_wait() {
    let h = Harness::new();
    h.change_stack("infra-new");
    let (reached, release) = h.faults.hold("after-launch");
    let delivery = tokio::spawn({
        let router = h.router.clone();
        async move { deliver_to(router, &comment_event(3201, REPO, 1, "sandcastle create")).await }
    });
    reached.await.unwrap();
    assert_eq!(h.run("hello-1", 1).await.status, Status::AwaitingApproval);
    release.send(()).unwrap();
    assert_eq!(delivery.await.unwrap(), 202);
    let posted = reply(&h, 1, 3201);
    assert_eq!(yaml(&posted)["status"], "converging");
    publish(&h).await;
    let waiting = reply(&h, 1, 3201);
    assert_eq!(waiting.id, posted.id);
    assert_eq!(yaml(&waiting)["status"], "awaiting_approval");
}

/// A reply found by its marker after a post whose record was lost is
/// recorded before any edit, so that an edit refused then stays owed on
/// that comment alone.
#[tokio::test]
async fn a_reply_found_by_its_marker_is_recorded_before_it_is_edited() {
    let h = Harness::new();
    drop(h.store.hold(|key, value| {
        key == "replies/3301" && String::from_utf8_lossy(value).contains("\"shown\":true")
    }));
    assert_eq!(comment(&h, 3301, 1, "sandcastle create").await, 202);
    let posted = reply(&h, 1, 3301);
    assert_eq!(record(&h, 3301).comment, None, "the post's record lost");
    assert_eq!(h.run("hello-1", 1).await.status, Status::Ready);
    *h.comments.refuse.lock().unwrap() = true;
    assert_eq!(publish(&h).await, [] as [String; 0]);
    let owed = record(&h, 3301);
    assert_eq!((owed.comment, owed.shown), (Some(posted.id), false));

    *h.comments.refuse.lock().unwrap() = false;
    h.advance(INTERVAL);
    publish(&h).await;
    assert_eq!(yaml(&reply(&h, 1, 3301))["status"], "ready");
    assert!(edited(&h).iter().all(|c| *c == posted.id));
    assert_eq!(h.comments.on(REPO, 1).len(), 1);
}
