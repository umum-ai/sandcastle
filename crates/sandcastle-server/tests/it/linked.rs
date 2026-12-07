//! Open pull requests linked to the basis in the composition (PRD §6.1) on
//! the real router and core, with the GitHub double's open PRs and their
//! bodies: a service not overridden deploys the newest open PR of its
//! repository whose body names the basis after a closing keyword (not a
//! fork's), shown as `requested: "#N"` with its head SHA, before the branch
//! named like a PR basis's head and the default branch; the stack never
//! takes one. A read of the open PRs that fails or goes unanswered refuses
//! `github`, nothing admitted.

use crate::common;

use common::{Harness, comment_event, deliver_to, sha};
use sandcastle_core::{providers::IssueComment, replies::marker};
use serde_json::{Value, json};

const REPO: &str = "demo/hello";
const WEB: &str = "demo/web";
const HEAD: &str = "pr-greeting";

/// The harness with issue #1 of [`REPO`], PR #3 open from its branch
/// [`HEAD`] (which `demo/web` has too), and demo-agent a writer of [`REPO`].
fn harness() -> Harness {
    let h = Harness::new();
    for repo in [REPO, WEB] {
        h.github.set_branch(repo, HEAD, &sha(&format!("{repo}-pr")));
    }
    h.github.set_pull_from(REPO, 3, HEAD);
    h.github.issues.lock().unwrap().insert((REPO.into(), 1));
    h.comments.permit(REPO, "demo-agent", "write");
    h
}

/// Opens PR `number` of `repo` from a branch of its own, its body `body`:
/// its head SHA.
fn link(h: &Harness, repo: &str, number: u64, body: &str) -> String {
    let head = sha(&format!("{repo}-{number}"));
    h.github
        .link_pull(repo, number, &format!("linked-{number}"), &head, body);
    head
}

fn pinned(requested: &str, sha: &str) -> Value {
    json!({"requested": requested, "sha": sha})
}

fn main(h: &Harness, repo: &str) -> Value {
    pinned("main", &h.github.branch(repo, "main"))
}

/// The reply to comment `id` on issue or PR `number` of [`REPO`].
fn reply(h: &Harness, number: u64, id: u64) -> IssueComment {
    let marker = marker(&id.to_string());
    let all = h.comments.on(REPO, number);
    let found = all.iter().find(|c| c.body.ends_with(&marker));
    found.unwrap_or_else(|| panic!("{all:#?}")).clone()
}

/// A create by comment `id` on issue or PR `number` (`pull`: the delivery
/// marks it a pull request's): the composition of the staging it admitted.
async fn by_comment(h: &Harness, id: u64, number: u64, pull: bool, body: &str) -> Value {
    let mut event = comment_event(id, REPO, number, body, h.now());
    if pull {
        let url = format!("https://api.github.test/repos/{REPO}/pulls/{number}");
        event["issue"]["pull_request"] = json!({"url": url, "merged_at": null});
    }
    assert_eq!(deliver_to(h.router.clone(), &event).await, 202);
    let name = format!("hello-{number}");
    h.get(&name).await.unwrap()["composition"].clone()
}

#[tokio::test]
async fn a_linked_pr_composes_its_service_on_an_issue_basis_over_every_surface() {
    let h = harness();
    let head = link(&h, WEB, 11, "Adds a page.\n\nCloses demo/hello#1");
    let want = json!({"hello": main(&h, REPO), "web": pinned("#11", &head)});

    assert_eq!(
        by_comment(&h, 5001, 1, false, "sandcastle create").await,
        want
    );
    assert!(reply(&h, 1, 5001).body.contains("requested: '#11'"));
    h.destroyed("hello-1").await;

    let mcp = json!({"basis": "demo/hello#1", "request_id": "m1"});
    h.call("create_staging", mcp).await.unwrap();
    assert_eq!(h.get("hello-1").await.unwrap()["composition"], want);
    h.destroyed("hello-1").await;

    rest_create(&h, "r1", "demo/hello#1").await;
    assert_eq!(h.get("hello-1").await.unwrap()["composition"], want);
}

/// A create over REST with the basis `basis` and the idempotency key `key`.
async fn rest_create(h: &Harness, key: &str, basis: &str) {
    let token = common::token_for(common::KEY, "demo-agent", common::BASE, 4_000_000_000);
    let request = axum::http::Request::post("/v1/stagings")
        .header("authorization", format!("Bearer {token}"))
        .header("idempotency-key", key)
        .body(axum::body::Body::from(json!({"basis": basis}).to_string()))
        .unwrap();
    let (status, text) = h.send(request).await;
    assert_eq!(status, 200, "{text}");
}

#[tokio::test]
async fn on_a_pr_basis_given_over_mcp_and_rest_a_linked_pr_beats_the_same_named_branch() {
    let h = harness();
    let hello = link(&h, REPO, 12, "Fixes #3");
    let want = json!({"hello": pinned("#12", &hello), "web": pinned(HEAD, &sha("demo/web-pr"))});

    let mcp = json!({"basis": "demo/hello#3", "request_id": "m1"});
    h.call("create_staging", mcp).await.unwrap();
    assert_eq!(h.get("hello-3").await.unwrap()["composition"], want);
    h.destroyed("hello-3").await;

    rest_create(&h, "r1", "demo/hello#3").await;
    assert_eq!(h.get("hello-3").await.unwrap()["composition"], want);
}

#[tokio::test]
async fn on_a_pr_basis_a_linked_pr_beats_the_same_named_branch_and_an_override_wins() {
    let h = harness();
    // the basis PR's own repository names it `#3`
    let hello = link(&h, REPO, 12, "fixes #3");
    let web = link(&h, WEB, 13, "Resolves demo/hello#3");
    let got = by_comment(&h, 5101, 3, true, "sandcastle create").await;
    assert_eq!(
        got,
        json!({"hello": pinned("#12", &hello), "web": pinned("#13", &web)})
    );
    let got = by_comment(&h, 5102, 3, true, "sandcastle create web=main").await;
    assert_eq!(
        got,
        json!({"hello": pinned("#12", &hello), "web": main(&h, WEB)})
    );
    // without a linked PR, the same-named branch
    h.github.set_pull_state(WEB, 13, "closed");
    let got = by_comment(&h, 5103, 3, true, "sandcastle create").await;
    assert_eq!(got["web"], pinned(HEAD, &sha("demo/web-pr")));
}

#[tokio::test]
async fn of_two_linked_prs_the_higher_number_wins() {
    let h = harness();
    let newer = link(&h, WEB, 15, "closes demo/hello#1");
    link(&h, WEB, 14, "CLOSES demo/hello#1");
    let got = by_comment(&h, 5201, 1, false, "sandcastle create").await;
    assert_eq!(got["web"], pinned("#15", &newer));
}

#[tokio::test]
async fn closed_merged_fork_and_unlinked_prs_leave_the_default_branch() {
    let h = harness();
    link(&h, WEB, 21, "Fixes demo/hello#1");
    h.github.set_pull_state(WEB, 21, "closed");
    link(&h, WEB, 22, "Fixes demo/hello#1");
    h.github.set_pull_state(WEB, 22, "merged");
    h.github.set_pull(WEB, 23, &sha("fork-head"), true);
    h.github
        .bodies
        .lock()
        .unwrap()
        .insert((WEB.into(), 23), "Fixes demo/hello#1".into());
    link(&h, WEB, 24, "Refs demo/hello#1, fixes demo/hello#10");
    // `#1` names an issue of the PR's own repository only
    link(&h, WEB, 25, "Fixes #1");
    let got = by_comment(&h, 5301, 1, false, "sandcastle create").await;
    assert_eq!(got, json!({"hello": main(&h, REPO), "web": main(&h, WEB)}));
}

#[tokio::test]
async fn a_service_of_the_stacks_repository_takes_a_linked_pr_and_the_stack_does_not() {
    let config = common::CONFIG.replace(
        "  web: {repo: demo/web, build: {dockerfile: Dockerfile}}",
        "  web: {repo: demo/web, build: {dockerfile: Dockerfile}}\n  ops: {repo: demo/infra, build: {dockerfile: Dockerfile}}",
    );
    let h = Harness::with_config("test", std::sync::Arc::default(), &config);
    h.github.issues.lock().unwrap().insert((REPO.into(), 1));
    let head = link(&h, "demo/infra", 31, "Closes demo/hello#1");
    let mcp = json!({"basis": "demo/hello#1", "request_id": "m1"});
    h.call("create_staging", mcp).await.unwrap();
    let get = h.get("hello-1").await.unwrap();
    assert_eq!(get["composition"]["ops"], pinned("#31", &head));
    let stack = h.github.branch("demo/infra", "main");
    assert_ne!(stack, head);
    let journal = &h.store.dump()["journal/hello-1"];
    let journal: Value = serde_json::from_slice(&journal.value).unwrap();
    assert_eq!(journal["stack"]["sha"], stack, "{journal:#}");
}

#[tokio::test]
async fn an_open_prs_read_that_fails_or_goes_unanswered_refuses_github() {
    let h = harness();
    link(&h, WEB, 11, "Closes demo/hello#1");
    h.github.list_fails.lock().unwrap().insert(WEB.into());
    let refused = h
        .call(
            "create_staging",
            json!({"basis": "demo/hello#1", "request_id": "m1"}),
        )
        .await
        .unwrap_err();
    assert!(refused.contains("github"), "{refused}");
    // every service overridden: the open PRs are read all the same
    let overridden = json!({"basis": "demo/hello#1", "request_id": "m0",
        "overrides": {"hello": "main", "web": "main"}});
    let refused = h.call("create_staging", overridden).await.unwrap_err();
    assert!(refused.contains("github"), "{refused}");
    assert!(!h.store.dump().contains_key("journal/hello-1"));
    h.github.list_fails.lock().unwrap().clear();

    let held = h.github.gates.hold("pulls", WEB);
    let (refused, ()) = tokio::join!(
        h.call(
            "create_staging",
            json!({"basis": "demo/hello#1", "request_id": "m2"})
        ),
        async {
            h.github.gates.entered.notified().await;
            h.clock.until_sleeping(1).await;
            h.advance(10);
        }
    );
    drop(held);
    let refused = refused.unwrap_err();
    assert!(refused.contains("github"), "{refused}");
    assert!(refused.contains("did not answer"), "{refused}");
    assert!(!h.store.dump().contains_key("journal/hello-1"));
    assert_eq!(h.comments.on(REPO, 1), [] as [IssueComment; 0]);
}
