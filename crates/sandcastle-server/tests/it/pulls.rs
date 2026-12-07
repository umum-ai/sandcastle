//! `#<PR>` refs (PRD §6.1, §6.2) on the real router and core, over MCP,
//! REST and signed comment deliveries, with the GitHub double's pull
//! requests: an override `#N` is resolved at admission to the head commit
//! of PR N of the service's repository, fetched, built and shown as
//! `requested: "#N"` with that SHA; an update with `#N` again resolves it
//! again; a PR from a fork is refused `fork_pr`, a number of no PR (one
//! past `u64` too) `unresolved_ref`, and a refusal admits nothing, changes nothing and
//! starts nothing. `list`'s entries carry the composition.

use crate::common;

use axum::{body::Body, http::Request};
use common::{Harness, TOKEN, block, comment_event, deliver_to, sha};
use sandcastle_core::{
    providers::IssueComment,
    replies::marker,
    staging::{Pinned, ResultBlock, Status},
};
use serde_json::{Value, json};

const HELLO: &str = "demo/hello";

/// Opens PR `n` of `demo/hello` (or moves its head) to a commit of the
/// branch `head`, greeting `hello from {head}`: the commit's SHA.
fn open_pr(h: &Harness, n: u64, head: &str) -> String {
    let sha = sha(head);
    h.github.set_branch(HELLO, head, &sha);
    h.github.set_pull(HELLO, n, &sha, false);
    sha
}

fn pinned(requested: &str, sha: &str) -> Pinned {
    Pinned {
        requested: requested.into(),
        sha: sha.into(),
    }
}

/// How many fetches and builds were made so far: a mark for [`built`].
fn mark(h: &Harness) -> (usize, usize) {
    let fetches = h.github.fetches.lock().unwrap().len();
    (fetches, h.builder.greetings().len())
}

/// Asserts that since `mark` the head `sha` of branch `head` was fetched
/// and its greeting built: the run's own, as stagings share nothing.
fn built(h: &Harness, (fetches, greetings): (usize, usize), sha: &str, head: &str) {
    let fetch_pair = (HELLO.to_owned(), sha.to_owned());
    let since = h.github.fetches.lock().unwrap()[fetches..].to_vec();
    assert!(since.contains(&fetch_pair), "{fetch_pair:?} in {since:?}");
    let greeting = format!("hello from {head}\n");
    let since = h.builder.greetings()[greetings..].to_vec();
    assert!(since.contains(&greeting), "{greeting:?} in {since:?}");
}

/// A REST call as demo-agent, with `key` as its `Idempotency-Key`: the
/// status and the JSON answer.
async fn rest(
    h: &Harness,
    method: &str,
    path: &str,
    key: Option<&str>,
    body: Value,
) -> (u16, Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(format!("/v1{path}"))
        .header("authorization", format!("Bearer {}", *TOKEN));
    if let Some(key) = key {
        request = request.header("idempotency-key", key);
    }
    let body = match body {
        Value::Null => Body::empty(),
        body => Body::from(body.to_string()),
    };
    let (status, text) = h.send(request.body(body).unwrap()).await;
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

/// Delivers comment `id` with `body` on issue `number` of `demo/hello`.
async fn comment(h: &Harness, id: u64, number: u64, body: &str) {
    let event = comment_event(id, HELLO, number, body, h.now());
    assert_eq!(deliver_to(h.router.clone(), &event).await, 202, "{body}");
}

/// The reply to comment `id` on issue `number`.
fn reply(h: &Harness, number: u64, id: u64) -> IssueComment {
    let marker = marker(&id.to_string());
    let all = h.comments.on(HELLO, number);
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

fn hello(result: &ResultBlock) -> Pinned {
    result.composition["hello"].clone()
}

#[tokio::test]
async fn a_pr_ref_deploys_the_prs_head_over_mcp_rest_and_by_comment() {
    let h = Harness::new();
    let head = open_pr(&h, 3, "pr-3");
    let want = pinned("#3", &head);

    // MCP: get and wait
    let since = mark(&h);
    let handle = h.create("mm", json!({"hello": "#3"})).await.unwrap();
    assert_eq!(handle["seq"], 1);
    let ran = h.run("mm", 1).await;
    assert_eq!(ran.status, Status::Ready, "{:?}", ran.error);
    assert_eq!(hello(&block(h.get("mm").await.unwrap())), want);
    assert_eq!(hello(&block(h.wait("mm", 1, 0).await.unwrap())), want);
    built(&h, since, &head, "pr-3");
    h.destroyed("mm").await;

    // REST: get and wait
    let since = mark(&h);
    let create = json!({"name": "rr", "overrides": {"hello": "#3"}});
    let (status, handle) = rest(&h, "POST", "/stagings", Some("rr-1"), create).await;
    assert_eq!((status, &handle["seq"]), (200, &json!(1)), "{handle}");
    assert_eq!(h.run("rr", 1).await.status, Status::Ready);
    let (_, got) = rest(&h, "GET", "/stagings/rr", None, Value::Null).await;
    assert_eq!(got["composition"]["hello"], json!(want));
    let wait_path = "/stagings/rr/wait?seq=1&timeout_seconds=0";
    let (_, waited) = rest(&h, "GET", wait_path, None, Value::Null).await;
    assert_eq!(waited["composition"]["hello"], json!(want));
    built(&h, since, &head, "pr-3");
    h.destroyed("rr").await;

    // by comment: the reply and `sandcastle status`
    let since = mark(&h);
    comment(&h, 3001, 1, "sandcastle create cc hello=#3").await;
    assert_eq!(
        h.receipt("3001")["command"]["overrides"],
        json!({"hello": "#3"})
    );
    assert_eq!(h.run("cc", 1).await.status, Status::Ready);
    built(&h, since, &head, "pr-3");
    h.ops.publish().await;
    let shown = yaml(&reply(&h, 1, 3001));
    assert_eq!(shown["status"], "ready");
    assert_eq!(shown["composition"]["hello"], json!(want));
    comment(&h, 3002, 1, "sandcastle status cc").await;
    let status = yaml(&reply(&h, 1, 3002));
    assert_eq!(status["composition"]["hello"], json!(want));
    assert_eq!(status["basis"], "demo/hello#1");
}

#[tokio::test]
async fn lists_entries_carry_each_services_composition_on_rest_mcp_and_by_comment() {
    let h = Harness::new();
    let head = open_pr(&h, 3, "pr-3");
    h.ready("pr", json!({"hello": "#3"})).await;
    h.ready("plain", json!({"web": "feature"})).await;
    let pr = json!({"hello": pinned("#3", &head), "web": pinned("main", &sha("web-main"))});
    let plain = json!({
        "hello": pinned("main", &sha("hello-main")),
        "web": pinned("feature", &sha("web-feature")),
    });
    let of = |stagings: &Value, name: &str| {
        let all = stagings["stagings"].as_array().unwrap();
        let entry = all.iter().find(|s| s["name"] == name).unwrap();
        entry["composition"].clone()
    };

    let mcp = h.list().await.unwrap();
    assert_eq!(
        (of(&mcp, "pr"), of(&mcp, "plain")),
        (pr.clone(), plain.clone())
    );
    let (_, rest) = rest(&h, "GET", "/stagings", None, Value::Null).await;
    assert_eq!(rest, mcp);
    comment(&h, 3101, 2, "sandcastle list").await;
    let listed = yaml(&reply(&h, 2, 3101));
    assert_eq!((of(&listed, "pr"), of(&listed, "plain")), (pr, plain));
}

#[tokio::test]
async fn an_update_with_the_same_pr_deploys_its_moved_head_as_the_next_seq() {
    let h = Harness::new();
    let first = open_pr(&h, 3, "pr-3");
    let created = h.create_with("pr-1", "aa", json!({"hello": "#3"})).await;
    assert_eq!(created.unwrap()["seq"], 1);
    assert_eq!(h.run("aa", 1).await.status, Status::Ready);
    assert_eq!(
        hello(&block(h.get("aa").await.unwrap())),
        pinned("#3", &first)
    );

    // a push to the PR's head: the same #3 under a new request id
    let moved = open_pr(&h, 3, "pr-3-pushed");
    assert_ne!(moved, first);
    let since = mark(&h);
    let updated = h.create_with("pr-2", "aa", json!({"hello": "#3"})).await;
    assert_eq!(updated.unwrap()["seq"], 2);
    let ran = h.run("aa", 2).await;
    assert_eq!(ran.status, Status::Ready, "{:?}", ran.error);
    assert_eq!(hello(&ran), pinned("#3", &moved));
    built(&h, since, &moved, "pr-3-pushed");
    // the first request id still answers its own seq
    let again = h.create_with("pr-1", "aa", json!({"hello": "#3"})).await;
    assert_eq!(again.unwrap()["seq"], 1);
}

#[tokio::test]
async fn a_default_branch_named_like_a_pr_is_a_branch_and_an_override_of_it_the_pr() {
    let h = Harness::new();
    let branch = sha("hash-three");
    h.github.set_branch(HELLO, "#3", &branch);
    h.github.set_default_branch(HELLO, "#3");
    let pr = open_pr(&h, 3, "pr-3");
    assert_ne!(branch, pr);
    let since = mark(&h);

    h.ready("dflt", json!({})).await;
    let got = block(h.get("dflt").await.unwrap());
    assert_eq!(hello(&got), pinned("#3", &branch));
    h.ready("over", json!({"hello": "#3"})).await;
    let got = block(h.get("over").await.unwrap());
    assert_eq!(hello(&got), pinned("#3", &pr));
    built(&h, since, &pr, "pr-3");
}

#[tokio::test]
async fn a_pr_resolves_to_its_last_head_whatever_became_of_it() {
    // GitHub answers a closed or merged PR as an open one: its last head
    let h = Harness::new();
    for (n, state) in [(4, "closed"), (6, "merged")] {
        let last = open_pr(&h, n, &format!("pr-{n}-last"));
        h.github.end_pull(HELLO, n, state);
        let since = mark(&h);
        let name = format!("pr{n}");
        h.ready(&name, json!({"hello": format!("#{n}")})).await;
        assert_eq!(
            hello(&block(h.get(&name).await.unwrap())),
            pinned(&format!("#{n}"), &last),
            "{state}"
        );
        built(&h, since, &last, &format!("pr-{n}-last"));
        h.destroyed(&name).await;
    }
}

/// A merged PR whose head branch was deleted: GitHub keeps its last head
/// (`refs/pull/N/head`), so `#N` deploys that commit on every surface.
#[tokio::test]
async fn a_pr_whose_head_branch_was_deleted_deploys_its_last_head_on_every_surface() {
    let h = Harness::new();
    let last = open_pr(&h, 11, "pr-11-gone");
    h.github.end_pull(HELLO, 11, "merged");
    h.github.remove_branch(HELLO, "pr-11-gone");
    let want = pinned("#11", &last);

    let since = mark(&h);
    h.ready("gm", json!({"hello": "#11"})).await;
    assert_eq!(hello(&block(h.get("gm").await.unwrap())), want);
    built(&h, since, &last, "pr-11-gone");

    let create = json!({"name": "gr", "overrides": {"hello": "#11"}});
    let (status, _) = rest(&h, "POST", "/stagings", Some("gr-1"), create).await;
    assert_eq!(status, 200);
    assert_eq!(h.run("gr", 1).await.status, Status::Ready);
    let (_, got) = rest(&h, "GET", "/stagings/gr", None, Value::Null).await;
    assert_eq!(got["composition"]["hello"], json!(want));

    comment(&h, 3201, 1, "sandcastle create gc hello=#11").await;
    assert_eq!(h.run("gc", 1).await.status, Status::Ready);
    h.ops.publish().await;
    let shown = yaml(&reply(&h, 1, 3201));
    assert_eq!(
        (&shown["status"], &shown["composition"]["hello"]),
        (&json!("ready"), &json!(want))
    );
}

/// Numbers past `u64::MAX`: twenty nines, and `u64::MAX + 1`.
const PAST_U64: [&str; 2] = ["#99999999999999999999", "#18446744073709551616"];

#[tokio::test]
async fn u64_max_is_a_pr_number_resolved_to_its_head() {
    let h = Harness::new();
    let head = open_pr(&h, u64::MAX, "pr-max");
    let since = mark(&h);
    let r = "#18446744073709551615";
    h.ready("max", json!({"hello": r})).await;
    assert_eq!(hello(&block(h.get("max").await.unwrap())), pinned(r, &head));
    built(&h, since, &head, "pr-max");
}

/// What a refusal must leave as it was: the Store but its receipts and
/// replies, the executions started and the fetches.
fn untouched(h: &Harness) -> impl Fn(&Harness) + use<> {
    let mut records = h.store.records();
    records.retain(|k, _| !k.starts_with("replies/"));
    let starts = h.executor.starts();
    let fetches = h.github.fetches.lock().unwrap().clone();
    move |h: &Harness| {
        let mut now = h.store.records();
        now.retain(|k, _| !k.starts_with("replies/"));
        assert_eq!(now, records);
        assert_eq!(h.executor.starts(), starts);
        assert_eq!(*h.github.fetches.lock().unwrap(), fetches);
    }
}

#[tokio::test]
async fn a_fork_pr_and_a_number_of_no_pr_are_refused_on_each_surface_changing_nothing() {
    let h = Harness::new();
    h.github.set_pull(HELLO, 5, &sha("fork-head"), true);
    // past u64 no PR's number: refused as a missing PR, never resolved as
    // the branch of that very name
    for name in PAST_U64 {
        h.github.set_branch(HELLO, name, &sha(name));
    }
    let live = h.ready("live", json!({"hello": "feature"})).await;
    // 1 is the number of the issue the comments go to: no PR
    let refusals = [
        (
            "#5",
            "fork_pr",
            "#5 of demo/hello is a pull request from a fork: fork PRs are not deployed",
        ),
        (
            "#99",
            "unresolved_ref",
            "#99 is no pull request of demo/hello",
        ),
        (
            "#1",
            "unresolved_ref",
            "#1 is no pull request of demo/hello",
        ),
        (
            PAST_U64[0],
            "unresolved_ref",
            "#99999999999999999999 is no pull request of demo/hello",
        ),
        (
            PAST_U64[1],
            "unresolved_ref",
            "#18446744073709551616 is no pull request of demo/hello",
        ),
    ];
    let mut id = 3200;
    for (pr, code, message) in refusals {
        for name in ["fresh", "live"] {
            let same = untouched(&h);
            let overrides = json!({"hello": pr});
            let said = format!("{code}: {message}");
            id += 1;

            // MCP, and its request id again
            let key = format!("mcp-{id}");
            let mcp = h.create_with(&key, name, overrides.clone()).await;
            assert_eq!(mcp, Err(said.clone()), "{name} {pr}");
            assert_eq!(
                h.create_with(&key, name, overrides.clone()).await,
                Err(said.clone())
            );

            // REST: 422 {code, message}, and its key again
            let key = format!("rest-{id}");
            let body = json!({"name": name, "overrides": overrides});
            let refused = (422, json!({"code": code, "message": message}));
            let first = rest(&h, "POST", "/stagings", Some(&key), body.clone()).await;
            assert_eq!(first, refused, "{name} {pr}");
            assert_eq!(
                rest(&h, "POST", "/stagings", Some(&key), body).await,
                refused
            );

            // by comment: the reply's answer
            comment(&h, id, 2, &format!("sandcastle create {name} hello={pr}")).await;
            let answer = reply(&h, 2, id).body;
            assert!(
                answer.contains(code) && answer.contains(message),
                "{answer}"
            );
            assert!(!answer.contains("```yaml"), "{answer}");
            // the same comment delivered again: taken already, the same one reply
            let again = comment_event(
                id,
                HELLO,
                2,
                &format!("sandcastle create {name} hello={pr}"),
                h.now(),
            );
            assert_eq!(deliver_to(h.router.clone(), &again).await, 204);
            assert_eq!(reply(&h, 2, id).body, answer);

            same(&h);
            if name == "fresh" {
                assert!(h.get("fresh").await.unwrap_err().starts_with("not_found: "));
            } else {
                let now = block(h.get("live").await.unwrap());
                assert_eq!((now.seq, &now.composition), (live.seq, &live.composition));
            }
        }
    }
    let listed = h.list().await.unwrap();
    assert_eq!(listed["stagings"].as_array().unwrap().len(), 1, "{listed}");
}
