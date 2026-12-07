//! Commands by comment on pull requests (PRD §6.1, §6.5) on the real router
//! and core: signed deliveries marked as a pull request's, the in-memory
//! Store, the clock the test moves, the GitHub double. The PR is the basis
//! and names the staging; a service not overridden deploys its repository's
//! branch named like the PR's head branch, else its default branch, each
//! resolved once at admission; the stack keeps its default branch. A fork's
//! PR answers every command `fork_pr`; a PR that cannot be read is answered
//! 502, nothing recorded.

use crate::common;

use common::{Harness, comment_event, deliver_to, sha};
use sandcastle_core::{providers::IssueComment, replies::marker, staging::Status};
use serde_json::{Value, json};

const REPO: &str = "demo/hello";
const HEAD: &str = "pr-greeting";

/// The harness with PR #3 of [`REPO`] open from its branch [`HEAD`], which
/// `demo/web` and the stack's `demo/infra` have too.
fn harness() -> Harness {
    let h = Harness::new();
    for repo in ["hello", "web", "infra"] {
        let at = sha(&format!("{repo}-pr"));
        h.github.set_branch(&format!("demo/{repo}"), HEAD, &at);
    }
    h.github.set_pull_from(REPO, 3, HEAD);
    h
}

/// A comment `id` with `body` on pull request `number` of [`REPO`], as
/// GitHub delivers it (`issue.pull_request` set).
fn pr_event(id: u64, number: u64, body: &str, at: std::time::Duration) -> Value {
    let mut event = comment_event(id, REPO, number, body, at);
    let url = format!("https://api.github.test/repos/{REPO}/pulls/{number}");
    event["issue"]["pull_request"] = json!({"url": url, "merged_at": null});
    event
}

async fn on_pr(h: &Harness, id: u64, number: u64, body: &str) -> u16 {
    deliver_to(h.router.clone(), &pr_event(id, number, body, h.now())).await
}

async fn on_issue(h: &Harness, id: u64, number: u64, body: &str) -> u16 {
    deliver_to(
        h.router.clone(),
        &comment_event(id, REPO, number, body, h.now()),
    )
    .await
}

/// The one comment of issue or PR `number` ending with the marker of
/// comment `id`.
fn reply(h: &Harness, number: u64, id: u64) -> IssueComment {
    let marker = marker(&id.to_string());
    let all = h.comments.on(REPO, number);
    let replies: Vec<_> = all.iter().filter(|c| c.body.ends_with(&marker)).collect();
    let [reply] = replies.as_slice() else {
        panic!("{all:#?}")
    };
    (*reply).clone()
}

fn yaml(reply: &IssueComment) -> Value {
    let (_, block) = reply.body.split_once("```yaml\n").expect(&reply.body);
    let (block, _) = block.split_once("```").unwrap();
    serde_yaml::from_str(block).unwrap()
}

/// Each service's `requested` and `sha` in a block.
fn composition(block: &Value) -> Value {
    block["composition"].clone()
}

fn pinned(requested: &str, sha: &str) -> Value {
    json!({"requested": requested, "sha": sha})
}

fn journal(h: &Harness, name: &str) -> Value {
    let record = &h.store.dump()[&format!("journal/{name}")];
    serde_json::from_slice(&record.value).unwrap()
}

#[tokio::test]
async fn a_pr_comment_is_admitted_and_replied_in_the_pr_composed_from_its_head_branch() {
    let h = harness();
    assert_eq!(on_pr(&h, 3001, 3, "sandcastle create").await, 202);
    let receipt = h.receipt("3001");
    assert_eq!(receipt["surface"], "comment");
    assert_eq!(
        receipt["command"],
        json!({"op": "up", "name": "hello-3", "overrides": {}, "basis": "demo/hello#3", "pull": true})
    );
    let shown = yaml(&reply(&h, 3, 3001));
    assert_eq!(shown["basis"], "demo/hello#3");
    assert_eq!(
        h.comments.on(REPO, 1),
        [] as [sandcastle_core::providers::IssueComment; 0]
    );
    // the same-named branch of each service; the stack on its default branch
    // though its repository has a branch of that name
    let pr = |repo: &str| pinned(HEAD, &sha(&format!("{repo}-pr")));
    assert_eq!(
        composition(&shown),
        json!({"hello": pr("hello"), "web": pr("web")})
    );
    assert_eq!(
        journal(&h, "hello-3")["stack"]["sha"],
        h.github.branch("demo/infra", "main")
    );
    assert_eq!(h.run("hello-3", 1).await.status, Status::Ready);
    let get = h.get("hello-3").await.unwrap();
    assert_eq!(get["basis"], "demo/hello#3");
    assert_eq!(h.wait("hello-3", 1, 0).await.unwrap(), get);

    // status without a name: the PR's staging; list: the live stagings
    assert_eq!(on_pr(&h, 3002, 3, "sandcastle status").await, 202);
    assert_eq!(yaml(&reply(&h, 3, 3002)), get);
    assert_eq!(on_pr(&h, 3003, 3, "sandcastle list").await, 202);
    let listed = yaml(&reply(&h, 3, 3003));
    assert_eq!(listed, h.list().await.unwrap());
    assert_eq!(listed["stagings"][0]["name"], "hello-3");

    // an override beats the head branch; the update keeps the basis
    assert_eq!(on_pr(&h, 3004, 3, "sandcastle create web=main").await, 202);
    let main = |repo: &str| pinned("main", &h.github.branch(repo, "main"));
    let shown = yaml(&reply(&h, 3, 3004));
    assert_eq!(
        (&shown["seq"], &shown["basis"]),
        (&json!(2), &json!("demo/hello#3"))
    );
    assert_eq!(
        composition(&shown),
        json!({"hello": pr("hello"), "web": main("demo/web")})
    );

    // a PR whose head branch only its own repository has: web on its default
    h.github.set_branch(REPO, "solo", &sha("hello-solo"));
    h.github.set_pull_from(REPO, 8, "solo");
    assert_eq!(on_pr(&h, 3005, 8, "sandcastle create").await, 202);
    assert_eq!(
        composition(&yaml(&reply(&h, 8, 3005))),
        json!({"hello": pinned("solo", &sha("hello-solo")), "web": main("demo/web")})
    );

    // an issue composes as before: overrides and default branches, and
    // GitHub is never asked for a pull request of its number
    assert_eq!(on_issue(&h, 3006, 1, "sandcastle create").await, 202);
    let shown = yaml(&reply(&h, 1, 3006));
    assert_eq!(shown["basis"], "demo/hello#1");
    assert_eq!(h.receipt("3006")["command"]["pull"], false);
    assert_eq!(
        composition(&shown),
        json!({"hello": main(REPO), "web": main("demo/web")})
    );
    let asked = h.github.resolves.lock().unwrap().clone();
    let pr_reads = asked.iter().filter(|(_, r)| r == "#1").count();
    assert_eq!(pr_reads, 0, "{asked:?}");
}

#[tokio::test]
async fn a_failed_lookup_of_a_same_named_branch_refuses_the_command_github() {
    let h = harness();
    assert_eq!(on_pr(&h, 3101, 3, "sandcastle create").await, 202);
    let journal_before = journal(&h, "hello-3");
    let failing = ("demo/web".to_owned(), HEAD.to_owned());
    h.github.branch_fails.lock().unwrap().insert(failing);
    // main is still readable: only the lookup fails, never taken as no branch
    assert_eq!(h.github.branch("demo/web", "main").len(), 40);
    assert_eq!(on_pr(&h, 3102, 3, "sandcastle create").await, 202);
    let refused = reply(&h, 3, 3102);
    assert!(refused.body.contains("(`github`)"), "{}", refused.body);
    assert!(refused.body.contains("demo/web"), "{}", refused.body);
    assert_eq!(h.receipt("3102")["state"], "rejected");
    assert_eq!(journal(&h, "hello-3"), journal_before);
    assert_eq!(h.seq("hello-3").await, 1);
}

#[tokio::test]
async fn an_unanswered_lookup_of_a_same_named_branch_refuses_the_command_github() {
    let h = harness();
    assert_eq!(on_pr(&h, 3111, 3, "sandcastle create").await, 202);
    let journal_before = journal(&h, "hello-3");
    // demo/web's first read in an admission is its branch named like the head
    let held = h.github.gates.hold("resolve", "demo/web");
    let (status, ()) = tokio::join!(on_pr(&h, 3112, 3, "sandcastle create"), async {
        h.github.gates.entered.notified().await;
        h.clock.until_sleeping(1).await;
        h.advance(10);
    });
    assert_eq!(status, 202);
    drop(held);
    let refused = reply(&h, 3, 3112);
    assert!(refused.body.contains("(`github`)"), "{}", refused.body);
    assert!(refused.body.contains("did not answer"), "{}", refused.body);
    assert_eq!(h.receipt("3112")["state"], "rejected");
    assert_eq!(journal(&h, "hello-3"), journal_before);
    assert_eq!(h.seq("hello-3").await, 1);
}

#[tokio::test]
async fn a_head_moved_after_admission_is_not_that_seqs_and_a_create_again_takes_it() {
    let h = harness();
    let first = sha("hello-pr");
    assert_eq!(on_pr(&h, 3201, 3, "sandcastle create").await, 202);
    let moved = sha("hello-pushed");
    h.github.set_branch(REPO, HEAD, &moved);
    let ready = h.run("hello-3", 1).await;
    assert_eq!(ready.status, Status::Ready);
    assert_eq!(ready.composition["hello"].sha, first);
    let fetched = h.github.fetches.lock().unwrap().clone();
    assert!(
        fetched.contains(&(REPO.into(), first.clone())),
        "{fetched:?}"
    );
    assert!(!fetched.iter().any(|(_, s)| *s == moved), "{fetched:?}");

    assert_eq!(on_pr(&h, 3202, 3, "sandcastle create").await, 202);
    let shown = yaml(&reply(&h, 3, 3202));
    assert_eq!(shown["seq"], 2);
    assert_eq!(shown["composition"]["hello"], pinned(HEAD, &moved));
    assert_eq!(h.run("hello-3", 2).await.composition["hello"].sha, moved);
}

#[tokio::test]
async fn a_pr_command_stopped_before_admission_is_admitted_once_with_its_refs_of_then() {
    let mut h = harness();
    let reached = h.faults.arm("after-reply-record");
    tokio::select! {
        biased;
        _ = reached => {}
        status = on_pr(&h, 3301, 3, "sandcastle create") => panic!("{status}"),
    }
    assert!(!h.store.dump().contains_key("receipts/3301"));
    let moved = sha("web-moved");
    h.github.set_branch("demo/web", HEAD, &moved);

    h.restart();
    h.ops.publish().await;
    assert_eq!(h.receipt("3301")["state"], "admitted");
    let shown = yaml(&reply(&h, 3, 3301));
    assert_eq!(
        (&shown["name"], &shown["seq"], &shown["basis"]),
        (&json!("hello-3"), &json!(1), &json!("demo/hello#3"))
    );
    assert_eq!(
        composition(&shown),
        json!({"hello": pinned(HEAD, &sha("hello-pr")), "web": pinned(HEAD, &moved)})
    );
    assert_eq!(h.executor.starts(), [("hello-3".into(), 1)]);
    assert_eq!(h.ops.publish().await, [] as [String; 0]);
    assert_eq!(h.comments.on(REPO, 3).len(), 1);
}

#[tokio::test]
async fn an_update_without_basis_of_a_pr_bound_staging_takes_default_branches_and_keeps_the_basis()
{
    let h = harness();
    assert_eq!(on_pr(&h, 3401, 3, "sandcastle create").await, 202);
    h.run("hello-3", 1).await;
    let handle = h
        .create("hello-3", json!({"web": "feature"}))
        .await
        .unwrap();
    assert_eq!(handle["seq"], 2);
    let get = h.get("hello-3").await.unwrap();
    assert_eq!(get["basis"], "demo/hello#3");
    assert_eq!(
        composition(&get),
        json!({
            "hello": pinned("main", &h.github.branch(REPO, "main")),
            "web": pinned("feature", &h.github.branch("demo/web", "feature")),
        })
    );
}

#[tokio::test]
async fn closed_and_merged_basis_prs_compose_from_their_branches() {
    let h = harness();
    for (number, branch, state) in [(4, "pr-closed", "closed"), (6, "pr-merged", "merged")] {
        h.github.set_branch(REPO, branch, &sha(branch));
        h.github.set_pull_from(REPO, number, branch);
        h.github.end_pull(REPO, number, state);
        assert_eq!(
            on_pr(&h, 3500 + number, number, "sandcastle create").await,
            202
        );
        let shown = yaml(&reply(&h, number, 3500 + number));
        assert_eq!(shown["name"], format!("hello-{number}"));
        assert_eq!(shown["basis"], format!("{REPO}#{number}"));
        assert_eq!(shown["composition"]["hello"], pinned(branch, &sha(branch)));
        let web = h.github.branch("demo/web", "main");
        assert_eq!(shown["composition"]["web"], pinned("main", &web));
    }
}

#[tokio::test]
async fn a_staging_bound_to_an_issue_or_a_pr_is_refused_from_any_other_basis() {
    let h = harness();
    h.github.set_branch(REPO, "pr-closed", &sha("pr-closed"));
    h.github.set_pull_from(REPO, 4, "pr-closed");
    h.github.end_pull(REPO, 4, "closed");
    assert_eq!(on_pr(&h, 3601, 3, "sandcastle create").await, 202);
    assert_eq!(on_issue(&h, 3602, 1, "sandcastle create").await, 202);
    let before = h.store.dump();
    let refusals = [
        (3603, 1, false, "sandcastle create hello-3", "demo/hello#3"),
        (3604, 1, false, "sandcastle destroy hello-3", "demo/hello#3"),
        (3605, 4, true, "sandcastle create hello-3", "demo/hello#3"),
        (3606, 4, true, "sandcastle destroy hello-3", "demo/hello#3"),
        (3607, 3, true, "sandcastle create hello-1", "demo/hello#1"),
        (3608, 3, true, "sandcastle destroy hello-1", "demo/hello#1"),
    ];
    for (id, number, pull, body, bound) in refusals {
        let status = if pull {
            on_pr(&h, id, number, body).await
        } else {
            on_issue(&h, id, number, body).await
        };
        assert_eq!(status, 202);
        let refused = reply(&h, number, id).body;
        assert!(refused.contains("(`bound_elsewhere`)"), "{refused}");
        assert!(
            refused.contains(&format!("is bound to {bound}")),
            "{refused}"
        );
        assert!(!refused.contains("another issue"), "{refused}");
    }
    for name in ["hello-3", "hello-1"] {
        let key = format!("journal/{name}");
        assert_eq!(h.store.dump()[&key], before[&key], "{name}");
    }
}

#[tokio::test]
async fn every_command_on_a_forks_pr_is_answered_fork_pr_and_admits_nothing() {
    let h = harness();
    h.github.set_pull(REPO, 5, &sha("fork-head"), true);
    h.ready("solo", json!({})).await;
    let before = h.store.dump()["journal/solo"].clone();
    let starts = h.executor.starts();
    let commands = [
        "sandcastle create solo",
        "sandcastle destroy solo",
        "sandcastle create",
        "sandcastle status",
        "sandcastle list",
    ];
    for (id, body) in (3701..).zip(commands) {
        assert_eq!(on_pr(&h, id, 5, body).await, 202, "{body}");
        let answer = reply(&h, 5, id).body;
        assert!(answer.contains("(`fork_pr`)"), "{answer}");
        assert!(!answer.contains("```yaml"), "{answer}");
        assert!(!h.store.dump().contains_key(&format!("receipts/{id}")));
    }
    assert_eq!(h.store.dump()["journal/solo"], before);
    assert_eq!(h.executor.starts(), starts);
    let listed = h.list().await.unwrap();
    assert_eq!(listed["stagings"].as_array().unwrap().len(), 1, "{listed}");
}

#[tokio::test]
async fn a_pr_that_cannot_be_read_is_answered_502_and_nothing_is_recorded() {
    let h = harness();
    let before = h.store.dump();
    *h.github.down.lock().unwrap() = Some("connection refused".into());
    assert_eq!(on_pr(&h, 3801, 3, "sandcastle list").await, 502);
    *h.github.down.lock().unwrap() = None;

    // no answer within GitHub's time on the clock
    let held = h.github.gates.hold("resolve", REPO);
    let (status, ()) = tokio::join!(on_pr(&h, 3802, 3, "sandcastle create"), async {
        h.github.gates.entered.notified().await;
        h.clock.until_sleeping(1).await;
        h.advance(10);
    });
    assert_eq!(status, 502);
    drop(held);
    assert_eq!(h.store.dump(), before, "nothing recorded");
    assert_eq!(*h.comments.posts.lock().unwrap(), 0, "no reply");
}
