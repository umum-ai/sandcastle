//! Commands by comment (PRD §6.5, §7.5, §11.2) on the real router and core:
//! signed `issue_comment` deliveries to the webhook endpoint, the in-memory
//! Store, the clock the test moves and the GitHub double of the bot's
//! comments and permissions. `sandcastle status [name]` and `sandcastle
//! list` get one reply each in their issue with what `get` and `list`
//! answer over REST; any other command one reply saying what is wrong, and
//! nothing admitted; a comment that is no command gets nothing, and nothing
//! is recorded. A reply that cannot be written is written by `serve`'s pass.

use crate::common;
use std::fmt::Write as _;

use axum::{body::Body, http::Request};
use common::{Harness, TOKEN, WEBHOOK_SECRET, comment_event as event};
use hmac::{Hmac, KeyInit, Mac};
use sandcastle_core::{
    providers::IssueComment,
    replies::{self, marker},
    store::{Store, Versioned},
    webhook::signature,
};
use sandcastle_server::WEBHOOK_PATH;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const REPO: &str = "demo/hello";

/// Delivers `body` signed with `signed` (none: unsigned): the status.
async fn deliver_raw(h: &Harness, body: &[u8], signed: Option<&str>) -> u16 {
    let mut request = Request::post(WEBHOOK_PATH)
        .header("content-type", "application/json")
        .header("x-github-event", "issue_comment")
        .header("x-github-delivery", "72d3162e-cc78-11e3-81ab-4c9367dc0958");
    if let Some(signed) = signed {
        request = request.header("x-hub-signature-256", signed);
    }
    h.send(request.body(Body::from(body.to_vec())).unwrap())
        .await
        .0
}

/// Delivers `event` signed with the instance's secret: the status.
async fn deliver(h: &Harness, event: &Value) -> u16 {
    let body = serde_json::to_vec(event).unwrap();
    let signed = signature(WEBHOOK_SECRET.as_bytes(), &body);
    deliver_raw(h, &body, Some(&signed)).await
}

/// A REST read as demo-agent.
async fn rest(h: &Harness, path: &str) -> Value {
    let request = Request::get(path).header("authorization", format!("Bearer {}", *TOKEN));
    let (status, body) = h.send(request.body(Body::empty()).unwrap()).await;
    assert_eq!(status, 200, "{body}");
    serde_json::from_str(&body).unwrap()
}

/// The YAML block of a reply, as JSON.
fn yaml(reply: &IssueComment) -> Value {
    let (_, block) = reply.body.split_once("```yaml\n").expect(&reply.body);
    let (block, _) = block.split_once("```").unwrap();
    serde_yaml::from_str(block).unwrap()
}

/// The one reply of issue `number` of [`REPO`] so far, ending with the
/// marker of comment `id`.
fn one_reply(h: &Harness, number: u64, id: u64) -> IssueComment {
    let replies = h.comments.on(REPO, number);
    let [reply] = replies.as_slice() else {
        panic!("{replies:#?}")
    };
    assert!(reply.body.ends_with(&marker(&id.to_string())), "{reply:?}");
    reply.clone()
}

/// The Store's records but the replies'.
fn records(h: &Harness) -> BTreeMap<String, Versioned> {
    let mut all = h.store.dump();
    all.retain(|k, _| !k.starts_with(replies::REPLIES));
    all
}

#[tokio::test]
async fn status_and_list_get_one_reply_each_with_what_get_and_list_answer() {
    let h = Harness::new();
    h.ready("hello-1", json!({})).await;
    h.ready("other", json!({})).await;

    assert_eq!(
        deliver(&h, &event(101, REPO, 1, "sandcastle list")).await,
        202
    );
    let list = one_reply(&h, 1, 101);
    assert!(
        list.body.starts_with("> sandcastle list\n"),
        "{}",
        list.body
    );
    let listed = rest(&h, "/v1/stagings").await;
    assert_eq!(yaml(&list), listed);
    assert_eq!(listed["stagings"].as_array().unwrap().len(), 2);

    // by name, and without one: the issue's own, `hello-1`
    let got = rest(&h, "/v1/stagings/hello-1").await;
    assert_eq!(got["status"], "ready");
    for (id, body) in [
        (102, "sandcastle status hello-1"),
        (103, "  sandcastle status\nthanks"),
    ] {
        assert_eq!(deliver(&h, &event(id, REPO, 1, body)).await, 202);
        let all = h.comments.on(REPO, 1);
        let reply = all.last().unwrap();
        assert!(reply.body.ends_with(&marker(&id.to_string())));
        assert_eq!(yaml(reply), got, "{body}");
    }
    assert_eq!(h.comments.on(REPO, 1).len(), 3);

    // an issue whose staging does not exist
    assert_eq!(
        deliver(&h, &event(104, REPO, 2, "sandcastle status")).await,
        202
    );
    let none = one_reply(&h, 2, 104);
    assert!(none.body.contains("no staging hello-2"), "{}", none.body);

    // a repository whose name gives no valid staging name
    h.comments.permit("demo/My_Repo", "demo-agent", "write");
    let event = event(105, "demo/My_Repo", 7, "sandcastle status");
    assert_eq!(deliver(&h, &event).await, 202);
    let [asks] = h.comments.on("demo/My_Repo", 7).try_into().unwrap();
    assert!(
        asks.body.contains("`my_repo-7` is not one"),
        "{}",
        asks.body
    );
    assert!(
        asks.body.contains("sandcastle status <name>"),
        "{}",
        asks.body
    );
}

#[tokio::test]
async fn a_malformed_command_gets_its_reason_and_admits_nothing() {
    let h = Harness::new();
    h.ready("hello-1", json!({})).await;
    let before = records(&h);
    for (id, body, reason) in [
        (
            201,
            "sandcastle status a b",
            "takes at most one name, not 2",
        ),
        (
            202,
            "sandcastle frobnicate",
            "`frobnicate` is not a command",
        ),
        (
            203,
            "sandcastle create demo hello=",
            "`hello=` is not `svc=ref`",
        ),
        (
            204,
            "sandcastle destroy hello-1 now",
            "`sandcastle destroy` takes at most one name, not 2",
        ),
        (
            205,
            "sandcastle list all",
            "`sandcastle list` takes no argument",
        ),
        (
            206,
            "sandcastle status Hello",
            "`Hello` is not a staging name",
        ),
        (207, "sandcastle", "No command"),
        (
            208,
            "sandcastle create Demo hello=main",
            "`Demo` is not a staging name",
        ),
        (
            209,
            "sandcastle create demo api=main",
            "`api` is no service of the config: its services are hello, web",
        ),
        (
            210,
            "sandcastle create demo =main",
            "`=main` is not `svc=ref`",
        ),
        (
            211,
            "sandcastle create demo web=main web=feature",
            "`web` is given more than once",
        ),
        (
            212,
            "sandcastle destroy Hello-1",
            "`Hello-1` is not a staging name",
        ),
        (
            213,
            "sandcastle create demo feature",
            "`feature` is not `svc=ref`",
        ),
    ] {
        assert_eq!(deliver(&h, &event(id, REPO, 1, body)).await, 202, "{body}");
        let all = h.comments.on(REPO, 1);
        assert_eq!(all.len() as u64, id - 200, "{body}");
        let reply = all.last().unwrap();
        assert!(reply.body.contains(reason), "{body}: {}", reply.body);
        assert!(!reply.body.contains("```yaml"), "{}", reply.body);
    }
    assert_eq!(records(&h), before, "no command admitted, no seq changed");
}

#[tokio::test]
async fn the_command_is_recorded_under_the_comments_id_and_a_redelivery_gets_no_second_reply() {
    let h = Harness::new();
    let list = event(301, REPO, 1, "sandcastle list");
    assert_eq!(deliver(&h, &list).await, 202);
    let reply = one_reply(&h, 1, 301);
    let (_, record) = replies::read(&*h.store, "301").unwrap().unwrap();
    assert_eq!(record.request_id, "301");
    assert_eq!(record.surface, "comment");
    assert_eq!(record.actor, "demo-agent");
    assert_eq!(record.basis, "demo/hello#1");
    assert_eq!(record.command, "sandcastle list");
    assert_eq!(record.comment, Some(reply.id));
    let stored = h.store.dump();

    assert_eq!(deliver(&h, &list).await, 204);
    one_reply(&h, 1, 301);
    assert_eq!(h.store.dump(), stored, "the record is left as it was");
    assert_eq!(*h.comments.posts.lock().unwrap(), 1);
}

#[tokio::test]
async fn no_command_of_an_allowed_writer_on_an_issue_or_a_pr_gets_a_reply_or_records_anything() {
    let h = Harness::new();
    // in allow, but no writer of demo/hello; a writer, but not in allow
    h.comments.permit(REPO, "second-agent", "read");
    h.comments.permit(REPO, "outsider", "write");
    h.github.set_pull(REPO, 3, &common::sha("hello-pr"), false);
    let before = h.store.dump();
    let issue = event(401, REPO, 1, "sandcastle list");
    // the same comment on a pull request, as GitHub marks it
    let mut pull = event(402, REPO, 3, "sandcastle list");
    pull["issue"]["pull_request"] = json!({"url": "http://github.test/repos/demo/hello/pulls/3"});
    for good in [&issue, &pull] {
        ignored(&h, good).await;
    }
    assert_eq!(h.store.dump(), before, "nothing recorded");
    assert_eq!(*h.comments.posts.lock().unwrap(), 0, "no reply");

    // the same comments, with everything allowed, are commands
    *h.comments.permission_fails.lock().unwrap() = false;
    assert_eq!(deliver(&h, &issue).await, 202);
    one_reply(&h, 1, 401);
    assert_eq!(deliver(&h, &pull).await, 202);
    one_reply(&h, 3, 402);
}

/// Delivers what is no command of `good` (an allowed writer's command),
/// each ignored, and `good` itself while its permission cannot be read.
async fn ignored(h: &Harness, good: &Value) {
    *h.comments.permission_fails.lock().unwrap() = false;
    let by = |login: &str| {
        let mut e = good.clone();
        e["comment"]["user"]["login"] = login.into();
        e["sender"]["login"] = login.into();
        e
    };
    let mut cases: Vec<(&str, Value)> = Vec::new();
    let mut edited = good.clone();
    edited["action"] = "edited".into();
    edited["changes"] = json!({"body": {"from": "a list"}});
    cases.push(("an edit", edited));
    let mut bot = good.clone();
    bot["comment"]["user"]["type"] = "Bot".into();
    bot["sender"]["type"] = "Bot".into();
    cases.push(("by a bot", bot));
    let mut sender = good.clone();
    sender["sender"] = json!({"login": "second-agent", "id": 2, "type": "User"});
    cases.push(("sent by another", sender));
    let mut plain = good.clone();
    plain["comment"]["body"] = "please sandcastle list".into();
    cases.push(("no command", plain));
    cases.push(("not in allow", by("outsider")));
    cases.push(("no write access", by("second-agent")));
    for (what, event) in &cases {
        assert_eq!(deliver(h, event).await, 204, "{what}");
    }

    // unsigned, or signed with another secret: refused
    let body = serde_json::to_vec(good).unwrap();
    let other = signature(b"another secret", &body);
    assert_eq!(deliver_raw(h, &body, None).await, 401);
    assert_eq!(deliver_raw(h, &body, Some(&other)).await, 401);

    // a permission that cannot be read: an error status
    *h.comments.permission_fails.lock().unwrap() = true;
    assert_eq!(deliver(h, good).await, 502);
}

/// A delivery as GitHub sends it, byte for byte, with its signature computed
/// here as GitHub documents it; the same JSON respaced is other bytes.
#[tokio::test]
async fn a_literal_github_delivery_is_taken_and_the_same_respaced_is_refused() {
    const PAYLOAD: &str = r#"{
  "action": "created",
  "issue": {
    "url": "https://api.github.com/repos/demo/hello/issues/1",
    "html_url": "https://github.com/demo/hello/issues/1",
    "id": 1,
    "node_id": "I_1",
    "number": 1,
    "title": "Try Sandcastle from a comment",
    "user": {"login": "demo-approver", "id": 3, "type": "User", "site_admin": false},
    "labels": [],
    "state": "open",
    "locked": false,
    "comments": 1,
    "created_at": "2026-12-01T10:00:00Z",
    "updated_at": "2026-12-06T10:00:00Z",
    "author_association": "OWNER",
    "body": "Comment here."
  },
  "comment": {
    "url": "https://api.github.com/repos/demo/hello/issues/comments/501",
    "html_url": "https://github.com/demo/hello/issues/1#issuecomment-501",
    "issue_url": "https://api.github.com/repos/demo/hello/issues/1",
    "id": 501,
    "node_id": "IC_501",
    "user": {"login": "demo-agent", "id": 1, "type": "User", "site_admin": false},
    "created_at": "2026-12-06T10:00:00Z",
    "updated_at": "2026-12-06T10:00:00Z",
    "author_association": "COLLABORATOR",
    "body": "sandcastle list",
    "reactions": {"total_count": 0}
  },
  "repository": {
    "id": 1,
    "node_id": "R_1",
    "name": "hello",
    "full_name": "demo/hello",
    "private": false,
    "owner": {"login": "demo", "id": 100, "type": "Organization"}
  },
  "sender": {"login": "demo-agent", "id": 1, "type": "User", "site_admin": false},
  "installation": {"id": 1, "node_id": "MDIzOkludGVncmF0aW9uSW5zdGFsbGF0aW9uMQ=="}
}"#;
    let h = Harness::new();
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(WEBHOOK_SECRET.as_bytes()).unwrap();
    mac.update(PAYLOAD.as_bytes());
    let hex = mac
        .finalize()
        .into_bytes()
        .iter()
        .fold(String::new(), |mut hex, b| {
            write!(hex, "{b:02x}").unwrap();
            hex
        });
    let signed = format!("sha256={hex}");

    let before = h.store.dump();
    let respaced = PAYLOAD.replace("\n  ", "\n    ");
    assert_eq!(
        deliver_raw(&h, respaced.as_bytes(), Some(&signed)).await,
        401
    );
    assert_eq!(h.store.dump(), before, "nothing recorded");
    assert_eq!(
        h.comments.on(REPO, 1),
        [] as [sandcastle_core::providers::IssueComment; 0]
    );

    assert_eq!(
        deliver_raw(&h, PAYLOAD.as_bytes(), Some(&signed)).await,
        202
    );
    one_reply(&h, 1, 501);
}

#[tokio::test]
async fn a_refused_reply_is_written_by_the_pass_once_writes_come_back() {
    let h = Harness::new();
    let _serve = h.serve_background();
    h.clock.until_sleeping(1).await;
    *h.comments.refuse.lock().unwrap() = true;
    assert_eq!(
        deliver(&h, &event(601, REPO, 1, "sandcastle list")).await,
        202
    );
    assert_eq!(
        h.comments.on(REPO, 1),
        [] as [sandcastle_core::providers::IssueComment; 0]
    );
    let (_, owed) = replies::read(&*h.store, "601").unwrap().unwrap();
    assert_eq!(owed.comment, None);

    h.tick().await;
    assert!(h.comments.on(REPO, 1).is_empty(), "still refused");
    *h.comments.refuse.lock().unwrap() = false;
    h.tick().await;
    let reply = one_reply(&h, 1, 601);
    let (_, record) = replies::read(&*h.store, "601").unwrap().unwrap();
    assert_eq!(record.comment, Some(reply.id));
    h.tick().await;
    one_reply(&h, 1, 601);
}

#[tokio::test]
async fn a_second_serve_writes_at_its_start_the_reply_the_first_left_owed() {
    let mut h = Harness::new();
    *h.comments.refuse.lock().unwrap() = true;
    assert_eq!(
        deliver(&h, &event(701, REPO, 1, "sandcastle list")).await,
        202
    );
    assert_eq!(
        h.comments.on(REPO, 1),
        [] as [sandcastle_core::providers::IssueComment; 0]
    );

    h.restart();
    *h.comments.refuse.lock().unwrap() = false;
    let _serve = h.serve_background();
    h.clock.until_sleeping(1).await;
    one_reply(&h, 1, 701);
}

#[tokio::test]
async fn a_pass_while_the_first_write_is_held_leaves_exactly_one_reply() {
    let h = Harness::new();
    let release = h.comments.hold();
    let router = h.router.clone();
    let body = serde_json::to_vec(&event(801, REPO, 1, "sandcastle list")).unwrap();
    let signed = signature(WEBHOOK_SECRET.as_bytes(), &body);
    let delivery = tokio::spawn(async move {
        let request = Request::post(WEBHOOK_PATH)
            .header("x-github-event", "issue_comment")
            .header("x-hub-signature-256", signed)
            .body(Body::from(body))
            .unwrap();
        common::send(router, request).await.0
    });
    h.comments.holding.notified().await;
    assert!(h.ops.publish().await.is_empty(), "the pass leaves it");
    release.send(()).unwrap();
    assert_eq!(delivery.await.unwrap(), 202);
    one_reply(&h, 1, 801);
    assert_eq!(h.ops.publish().await, [] as [String; 0]);
    one_reply(&h, 1, 801);
    assert_eq!(*h.comments.posts.lock().unwrap(), 1);
}

/// A reply posted whose answer was lost (the comment is in the issue, its
/// record still owes it) is found by the pass and recorded, not posted again.
#[tokio::test]
async fn a_reply_posted_without_its_record_is_found_by_the_pass_not_posted_again() {
    let h = Harness::new();
    assert_eq!(
        deliver(&h, &event(901, REPO, 1, "sandcastle list")).await,
        202
    );
    let reply = one_reply(&h, 1, 901);
    let (generation, mut record) = replies::read(&*h.store, "901").unwrap().unwrap();
    (record.comment, record.shown) = (None, false);
    let value = serde_json::to_vec(&record).unwrap();
    h.store.put("replies/901", &value, generation).unwrap();

    let done = h.ops.publish().await;
    assert_eq!(
        done,
        [format!("reply to comment 901: comment {}", reply.id)]
    );
    one_reply(&h, 1, 901);
    assert_eq!(*h.comments.posts.lock().unwrap(), 1);
    let (_, record) = replies::read(&*h.store, "901").unwrap().unwrap();
    assert_eq!(record.comment, Some(reply.id));
}

/// Another bot's comment ending with an owed reply's marker is not taken for
/// Sandcastle's reply: the pass posts it, once.
#[tokio::test]
async fn another_bots_comment_with_the_marker_does_not_stand_for_the_reply() {
    let h = Harness::new();
    *h.comments.refuse.lock().unwrap() = true;
    assert_eq!(
        deliver(&h, &event(951, REPO, 1, "sandcastle list")).await,
        202
    );
    let forged = IssueComment {
        id: 42,
        login: "demo-bot[bot]".into(),
        bot: true,
        body: format!("not the reply\n\n{}", marker("951")),
    };
    h.comments
        .posted
        .lock()
        .unwrap()
        .push((REPO.into(), 1, forged));
    *h.comments.refuse.lock().unwrap() = false;

    let done = h.ops.publish().await;
    let ours: Vec<_> = h
        .comments
        .on(REPO, 1)
        .into_iter()
        .filter(|c| c.id != 42)
        .collect();
    let [reply] = ours.as_slice() else {
        panic!("{ours:#?}")
    };
    assert_eq!(reply.login, common::BOT);
    assert!(reply.body.ends_with(&marker("951")), "{reply:?}");
    assert_eq!(
        done,
        [format!("reply to comment 951: comment {}", reply.id)]
    );
    let (_, record) = replies::read(&*h.store, "951").unwrap().unwrap();
    assert_eq!(record.comment, Some(reply.id));
    assert_eq!(h.ops.publish().await, [] as [String; 0]);
    assert_eq!(h.comments.on(REPO, 1).len(), 2);
}
