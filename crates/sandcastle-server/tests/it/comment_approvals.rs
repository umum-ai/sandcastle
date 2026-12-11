//! Signed `approve`, `approve-config` and `unlock` commands follow REST's rules
//! and get one reply each. An approver can act outside `allow`. Recording the
//! claim before invoking the operation prevents redelivery from repeating it.
//! After a crash in between, the reply warns that the operation may never have run.

use crate::common;

use std::sync::Arc;

use common::{APPROVER, CONFIG, Harness, comment_event, deliver_to, push_config, sha};
use sandcastle_core::{
    config::config_id,
    providers::IssueComment,
    replies::{self, marker},
    staging::Status,
};
use serde_json::{Value, json};

const REPO: &str = "demo/hello";

/// A comment `id` by `login` on issue #1 of [`REPO`]: the delivery's status.
async fn comment(h: &Harness, login: &str, id: u64, body: &str) -> u16 {
    deliver_to(h.router.clone(), &event(login, id, body, h.now())).await
}

fn event(login: &str, id: u64, body: &str, at: std::time::Duration) -> Value {
    let mut event = comment_event(id, REPO, 1, body, at);
    let user = json!({"login": login, "id": 7, "type": "User"});
    (event["comment"]["user"], event["sender"]) = (user.clone(), user);
    event
}

/// The reply to comment `id`, as the double holds it.
fn reply(h: &Harness, id: u64) -> IssueComment {
    let marker = marker(&id.to_string());
    let all = h.comments.on(REPO, 1);
    let ours: Vec<_> = all.iter().filter(|c| c.body.ends_with(&marker)).collect();
    let [ours] = ours.as_slice() else {
        panic!("{all:#?}")
    };
    (*ours).clone()
}

fn yaml(reply: &IssueComment) -> Value {
    let (_, block) = reply.body.split_once("```yaml\n").expect(&reply.body);
    let (block, _) = block.split_once("```").unwrap();
    serde_yaml::from_str(block).unwrap()
}

/// The harness with demo-agent and the approver writers of [`REPO`].
fn harness(config: &str) -> Harness {
    let h = Harness::with_config("test", Arc::default(), config);
    for login in ["demo-agent", APPROVER, "third-agent"] {
        h.comments.permit(REPO, login, "write");
    }
    h
}

/// `hello-1` created by comment 100 on issue #1, waiting for the approval
/// of a change confined to the stack's local module.
async fn waiting(h: &Harness) -> String {
    let mut tree = h.github.tree(&sha("infra-main"));
    tree.get_mut("modules/web/main.tf").unwrap().0 = "# changed web module\n".into();
    h.github
        .set_commit("demo/infra", "main", &sha("infra-new"), tree);
    assert_eq!(
        comment(h, "demo-agent", 100, "sandcastle create").await,
        202
    );
    let result = h.run("hello-1", 1).await;
    assert_eq!(result.status, Status::AwaitingApproval, "{result:?}");
    h.ops.publish().await;
    assert_eq!(yaml(&reply(h, 100))["status"], "awaiting_approval");
    result.approval.unwrap().id
}

#[tokio::test]
async fn an_approvers_approve_restarts_the_waiting_staging_and_its_reply_goes_on_to_ready() {
    let h = harness(CONFIG);
    let id = waiting(&h).await;
    crate::trust::mcp_refuses_approval(&h, &id).await;
    // an allowed non-approver: refused, nothing changes
    let line = format!("sandcastle approve {id}");
    assert_eq!(comment(&h, "demo-agent", 101, &line).await, 202);
    let refused = reply(&h, 101).body;
    assert!(refused.contains("(`not_approver`)"), "{refused}");
    assert_eq!(
        h.get("hello-1").await.unwrap()["status"],
        "awaiting_approval"
    );

    assert_eq!(comment(&h, APPROVER, 102, &line).await, 202);
    let approved = yaml(&reply(&h, 102));
    assert_eq!(approved["id"], id.as_str());
    assert_eq!(
        approved["restarted"],
        json!([{"name": "hello-1", "seq": 1}])
    );
    assert_eq!(h.run("hello-1", 1).await.status, Status::Ready);
    h.ops.publish().await;
    assert_eq!(yaml(&reply(&h, 100))["status"], "ready");
    // the same id again: no staging waits on it, as over REST
    assert_eq!(comment(&h, APPROVER, 103, &line).await, 202);
    assert!(reply(&h, 103).body.contains("(`unknown_approval`)"));
    assert_eq!(h.comments.on(REPO, 1).len(), 4);
}

#[tokio::test]
async fn an_approver_outside_allow_is_taken_and_an_author_who_is_neither_is_ignored() {
    let config = CONFIG.replace("allow: [demo-agent, second-agent]", "allow: [demo-agent]");
    let h = harness(&config);
    let id = waiting(&h).await;
    let line = format!("sandcastle approve {id}");
    assert_eq!(comment(&h, "third-agent", 201, &line).await, 204);
    assert!(replies::read(&*h.store, "201").unwrap().is_none());
    // an approver's other commands still need `allow`
    assert_eq!(comment(&h, APPROVER, 202, "sandcastle list").await, 204);
    assert_eq!(comment(&h, APPROVER, 203, &line).await, 202);
    assert_eq!(yaml(&reply(&h, 203))["id"], id.as_str());
}

#[tokio::test]
async fn wrong_ids_get_rests_refusals_and_a_wrong_number_of_words_says_what_is_wrong() {
    let h = harness(CONFIG);
    let asked = [
        (
            301,
            "sandcastle approve 0123456789abcdef",
            "(`unknown_approval`)",
        ),
        (
            302,
            "sandcastle approve-config 0123456789abcdef",
            "(`unknown_config`)",
        ),
        (
            303,
            "sandcastle unlock demo 0123456789abcdef",
            "(`not_found`)",
        ),
        (304, "sandcastle approve", "takes one id, not 0"),
        (305, "sandcastle approve-config a b", "takes one id, not 2"),
        (
            306,
            "sandcastle unlock demo",
            "takes a name and a lock id, not 1 words",
        ),
    ];
    for (id, line, said) in asked {
        assert_eq!(comment(&h, APPROVER, id, line).await, 202);
        let body = reply(&h, id).body;
        assert!(body.contains(said), "{line}: {body}");
    }
    // the current config's id: already current, nothing changed
    let current = config_id(CONFIG.replace("{instance}", "test").as_bytes());
    let line = format!("sandcastle approve-config {current}");
    assert_eq!(comment(&h, APPROVER, 307, &line).await, 202);
    let body = reply(&h, 307).body;
    assert!(
        body.contains("is already the current config: nothing changed (`already_current`)"),
        "{body}"
    );
}

#[tokio::test]
async fn an_approvers_unlock_releases_the_lock_and_a_wrong_lock_id_is_refused() {
    let h = harness(CONFIG);
    h.ready("demo", json!({})).await;
    let other = h.iac.take("demo", "operator@laptop");
    h.create("demo", json!({"web": "feature"})).await.unwrap();
    assert_eq!(h.run("demo", 2).await.status, Status::NeedsAttention);

    let wrong = "sandcastle unlock demo 0123456789abcdef";
    assert_eq!(comment(&h, APPROVER, 401, wrong).await, 202);
    assert!(reply(&h, 401).body.contains("(`wrong_lock`)"));
    assert!(h.iac.locks.lock().unwrap().contains_key("demo"));
    let line = format!("sandcastle unlock demo {}", other.id);
    assert_eq!(comment(&h, "demo-agent", 402, &line).await, 202);
    assert!(reply(&h, 402).body.contains("(`not_approver`)"));

    assert_eq!(comment(&h, APPROVER, 403, &line).await, 202);
    let unlocked = yaml(&reply(&h, 403));
    assert_eq!(
        unlocked,
        json!({"name": "demo", "seq": 2, "lock": {"id": other.id, "holder": other.holder}})
    );
    assert_eq!(h.run("demo", 2).await.status, Status::Ready);
    assert!(!h.iac.locks.lock().unwrap().contains_key("demo"));
    assert_eq!(h.comments.on(REPO, 1).len(), 3);
}

#[tokio::test]
async fn a_redelivered_comment_replays_its_first_answer_after_the_config_changed() {
    let h = harness(CONFIG);
    let text = CONFIG
        .replace("{instance}", "test")
        .replace("stagings: 3", "stagings: 2");
    let id = config_id(text.as_bytes());
    let line = format!("sandcastle approve-config {id}");
    let first = event(APPROVER, 501, &line, h.now());
    assert_eq!(deliver_to(h.router.clone(), &first).await, 202);
    let refused = reply(&h, 501);
    assert!(
        refused.body.contains("(`unknown_config`)"),
        "{}",
        refused.body
    );

    // the config becomes pending; the same delivery again runs nothing
    push_config(&h.github, &h.settings, &text);
    sandcastle_server::reconcile(&h.ops).await;
    assert_eq!(deliver_to(h.router.clone(), &first).await, 204);
    h.ops.publish().await;
    assert_eq!(reply(&h, 501), refused);
    let configs = h.ops.configs().unwrap();
    assert_eq!(configs.pending.unwrap().id, id);

    // a new comment approves it; another finds it current
    assert_eq!(comment(&h, APPROVER, 502, &line).await, 202);
    assert_eq!(yaml(&reply(&h, 502))["id"], id.as_str());
    assert_eq!(comment(&h, APPROVER, 503, &line).await, 202);
    assert!(reply(&h, 503).body.contains("(`already_current`)"));
}

#[tokio::test]
async fn a_crash_after_the_claim_runs_the_command_no_more_and_the_reply_says_it_may_not_have_run() {
    let mut h = harness(CONFIG);
    let text = CONFIG
        .replace("{instance}", "test")
        .replace("stagings: 3", "stagings: 2");
    push_config(&h.github, &h.settings, &text);
    sandcastle_server::reconcile(&h.ops).await;
    let id = config_id(text.as_bytes());
    let line = format!("sandcastle approve-config {id}");
    let reached = h.faults.arm("after-reply-record");
    tokio::select! {
        biased;
        _ = reached => {}
        status = comment(&h, APPROVER, 601, &line) => panic!("{status}"),
    }
    h.restart();
    assert_eq!(comment(&h, APPROVER, 601, &line).await, 204);
    h.ops.publish().await;
    let body = reply(&h, 601).body;
    assert!(body.starts_with(&format!("> {line}\n\n")), "{body}");
    assert!(body.contains("it may not have run"), "{body}");
    assert!(body.contains("sandcastle config"), "{body}");
    assert!(body.contains("repeat it with a new comment"), "{body}");
    assert_eq!(h.ops.configs().unwrap().pending.unwrap().id, id);
    h.ops.publish().await;
    assert_eq!(h.comments.on(REPO, 1).len(), 1);
}
