//! A branch advanced by GraphQL `updateRefs`: the real client against the
//! fake GitHub served in this process, as the App, on `demo/repos`. The
//! fake's refusals each leave the branch where it was; a move by someone
//! else armed for the next update lands before it is judged; a PR whose base
//! then contains its head reads merged.

use std::path::PathBuf;
use std::sync::Arc;

use sandcastle_core::providers::{Advance, GitHub, NewCommit};
use sandcastle_github::HttpGitHub;
use sandcastle_local::fake_github::{Installation, Repos, TOKEN_LIFETIME, router_with_app};
use serde_json::{Value, json};

const REPO: &str = "demo/hello";

pub struct Fake {
    pub base: String,
    pub github: HttpGitHub,
}

impl Fake {
    pub async fn new() -> Self {
        let (private, public) = sandcastle_local::secrets::app_key_pair().unwrap();
        let installation = Installation {
            webhook_url: "http://127.0.0.1:9/none".into(),
            webhook_secret: "the secret".into(),
            app_id: "1".into(),
            public_key: public,
            token_lifetime: TOKEN_LIFETIME,
        };
        let clock = Arc::new(sandcastle_core::clock::ManualClock::new(
            std::time::Duration::from_hours(500_000),
        ));
        let repos = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../demo/repos");
        let repos = Repos::load(&repos).unwrap();
        let app = router_with_app(repos, None, Some(installation), clock.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let github = HttpGitHub::new(&base).with_app_key("1", &private, clock);
        Self {
            base,
            github: github.unwrap(),
        }
    }

    pub async fn get(&self, path: &str) -> Value {
        let answer = reqwest::get(format!("{}{path}", self.base)).await.unwrap();
        serde_json::from_slice(&answer.bytes().await.unwrap()).unwrap()
    }

    pub async fn post(&self, path: &str, body: &Value) -> Value {
        let answer = reqwest::Client::new()
            .post(format!("{}{path}", self.base))
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        assert!(answer.status().is_success(), "{path}: {}", answer.status());
        serde_json::from_slice(&answer.bytes().await.unwrap()).unwrap()
    }

    pub async fn main(&self) -> String {
        self.github.branch(REPO, "main").await.unwrap().unwrap()
    }

    async fn calls(&self) -> u64 {
        self.get("/_stand/update-refs").await["calls"]
            .as_u64()
            .unwrap()
    }

    async fn write_token(&self) -> String {
        let writable = [REPO.to_owned()];
        self.github.write_token(REPO, &writable).await.unwrap()
    }

    /// A commit created with `token`, of `main`'s tree, with `parents`.
    async fn commit(&self, parents: &[String], token: &str) -> String {
        let main = self.main().await;
        let tree = self.github.git_commit(REPO, &main).await.unwrap().unwrap();
        let new = NewCommit {
            message: "a commit of Sandcastle's",
            tree: &tree.tree,
            parents,
        };
        self.github.create_commit(REPO, &new, token).await.unwrap()
    }

    async fn advance(&self, from: &str, to: &str, token: &str) -> anyhow::Result<Advance> {
        self.github
            .advance_branch(REPO, "main", from, to, token)
            .await
    }
}

#[tokio::test]
async fn client_advances_a_branch_by_update_refs() {
    let fake = Fake::new().await;
    let repo = fake.get(&format!("/repos/{REPO}")).await;
    assert!(
        repo["node_id"].as_str().unwrap().starts_with("R_"),
        "{repo}"
    );
    let (main, token) = (fake.main().await, fake.write_token().await);
    let merge = fake.commit(std::slice::from_ref(&main), &token).await;
    assert_eq!(fake.calls().await, 0);
    let done = fake.advance(&main, &merge, &token).await.unwrap();
    assert_eq!(done, Advance::Advanced);
    assert_eq!(fake.main().await, merge);
    assert_eq!(fake.calls().await, 1);
    // the branch now serves the created commit's tree
    let read = fake.github.resolve(REPO, "main").await.unwrap();
    assert_eq!(read.as_deref(), Some(merge.as_str()));
}

#[tokio::test]
async fn update_refs_refuses_without_contents_write() {
    let fake = Fake::new().await;
    let (main, token) = (fake.main().await, fake.write_token().await);
    let merge = fake.commit(std::slice::from_ref(&main), &token).await;
    // a root run's token reads contents alone
    let read = fake.github.run_token(REPO).await.unwrap();
    let done = fake.advance(&main, &merge, &read).await.unwrap();
    assert_eq!(done, Advance::Forbidden);
    assert_eq!(fake.main().await, main);
    assert_eq!(fake.calls().await, 1);
}

#[tokio::test]
async fn update_refs_refuses_a_ref_not_at_before_oid() {
    let fake = Fake::new().await;
    let (main, token) = (fake.main().await, fake.write_token().await);
    let merge = fake.commit(std::slice::from_ref(&main), &token).await;
    let path = format!("/_stand/repos/{REPO}/branches/main/push");
    let moved = fake
        .post(&path, &json!({"files": {"NEWS": "moved\n"}}))
        .await;
    let moved = moved["sha"].as_str().unwrap().to_owned();
    let done = fake.advance(&main, &merge, &token).await.unwrap();
    assert_eq!(done, Advance::Moved);
    assert_eq!(fake.main().await, moved);
}

#[tokio::test]
async fn update_refs_refuses_a_move_not_fast_forward() {
    let fake = Fake::new().await;
    let (main, token) = (fake.main().await, fake.write_token().await);
    // a root commit: main is no ancestor of it
    let unrelated = fake.commit(&[], &token).await;
    let done = fake.advance(&main, &unrelated, &token).await.unwrap();
    assert_eq!(done, Advance::NotFastForward);
    assert_eq!(fake.main().await, main);
}

/// A move armed for the next update lands before it is judged: to a new
/// commit, then (on a fresh fake) to a PR's head, which merges that PR on
/// GitHub: `merged`, closed, `mergeable` null, its files as at the merge.
#[tokio::test]
async fn update_refs_after_an_armed_move_is_refused() {
    let fake = Fake::new().await;
    let (main, token) = (fake.main().await, fake.write_token().await);
    let merge = fake.commit(std::slice::from_ref(&main), &token).await;
    let path = format!("/_stand/repos/{REPO}/branches/main/push");
    let armed = json!({"files": {"NEWS": "moved\n"}, "armed": true});
    assert_eq!(fake.post(&path, &armed).await["armed"], true);
    assert_eq!(fake.main().await, main);
    let done = fake.advance(&main, &merge, &token).await.unwrap();
    assert_eq!(done, Advance::Moved);
    let moved = fake.main().await;
    assert!(moved != main && moved != merge);
    assert_eq!(fake.get("/_stand/update-refs").await["armed"], json!([]));

    let fake = Fake::new().await;
    let (main, token) = (fake.main().await, fake.write_token().await);
    let merge = fake.commit(std::slice::from_ref(&main), &token).await;
    let pull = fake.get(&format!("/repos/{REPO}/pulls/3")).await;
    let files = fake.github.pull_files(REPO, 3).await.unwrap();
    assert_eq!(
        (pull["merged"].as_bool(), pull["state"].as_str()),
        (Some(false), Some("open"))
    );
    let head = pull["head"]["sha"].as_str().unwrap().to_owned();
    let armed = json!({"head_of": 3, "armed": true});
    fake.post(&path, &armed).await;
    let done = fake.advance(&main, &merge, &token).await.unwrap();
    assert_eq!(done, Advance::Moved);
    assert_eq!(fake.main().await, head);
    let pull = fake.get(&format!("/repos/{REPO}/pulls/3")).await;
    assert_eq!(pull["merged"], true, "{pull}");
    assert_eq!(
        (pull["state"].as_str(), &pull["mergeable"]),
        (Some("closed"), &Value::Null)
    );
    assert_eq!(pull["base"]["sha"].as_str(), Some(head.as_str()));
    assert_eq!(fake.github.pull_files(REPO, 3).await.unwrap(), files);
    let revision = fake.github.pull_revision(REPO, 3).await.unwrap().unwrap();
    assert!(revision.merged);
    // the base was moved to its head: that is the commit of its merge
    assert_eq!(revision.merge_commit, Some(head));
    assert_eq!(fake.calls().await, 1);
}

/// An answer lost after the update took effect: the client errs, the
/// branch moved, the call counted.
#[tokio::test]
async fn update_refs_answer_dropped_after_it_took_effect() {
    let fake = Fake::new().await;
    let (main, token) = (fake.main().await, fake.write_token().await);
    let merge = fake.commit(std::slice::from_ref(&main), &token).await;
    fake.post("/_stand/update-refs/drop-next", &json!({})).await;
    assert!(fake.advance(&main, &merge, &token).await.is_err());
    assert_eq!(fake.main().await, merge);
    assert_eq!(fake.calls().await, 1);
    // a second update from the old base is refused: the branch moved
    let again = fake.advance(&main, &merge, &token).await.unwrap();
    assert_eq!(again, Advance::Moved);
    assert_eq!(fake.calls().await, 2);
}

/// Two updates from the same tip, sent together: one moves the branch, the
/// other is refused as stale, and the branch stays at the winner's commit.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn update_refs_from_one_tip_move_the_branch_once() {
    let fake = Arc::new(Fake::new().await);
    let (main, token) = (fake.main().await, fake.write_token().await);
    // a line of commits after main, each a fast-forward of it
    let mut commits = vec![main.clone()];
    for _ in 0..8 {
        let parent = commits.last().unwrap().clone();
        commits.push(fake.commit(&[parent], &token).await);
    }
    commits.remove(0);
    let sent: Vec<_> = commits
        .iter()
        .map(|to| {
            let (fake, main, to, token) = (fake.clone(), main.clone(), to.clone(), token.clone());
            tokio::spawn(async move { (fake.advance(&main, &to, &token).await.unwrap(), to) })
        })
        .collect();
    let mut advanced = Vec::new();
    for done in sent {
        let (done, to) = done.await.unwrap();
        match done {
            Advance::Advanced => advanced.push(to),
            refused => assert_eq!(refused, Advance::Moved),
        }
    }
    assert_eq!(advanced.len(), 1, "{advanced:?}");
    assert_eq!(fake.main().await, advanced[0]);
}

/// A PR merged by a move of its base to its head (`by`) while its test
/// merge is frozen shows no test merge but its head, the commit of its
/// merge, and a push to its old head branch or to its base after changes
/// neither its head, nor that commit, nor its files, which stay those it had.
async fn merged_pr_keeps_its_head_and_files(by: Value) {
    let fake = Fake::new().await;
    let client = reqwest::Client::new();
    let url = |path: &str| format!("{}/_stand/repos/{REPO}/pulls/3/{path}", fake.base);
    let frozen = client.post(url("test-merge")).form(&[("hold", "frozen")]);
    assert!(frozen.send().await.unwrap().status().is_success());
    let files = fake.github.pull_files(REPO, 3).await.unwrap();
    assert_eq!(files.len(), 1, "{files:?}");
    let before = fake.get(&format!("/repos/{REPO}/pulls/3")).await;
    let path = format!("/_stand/repos/{REPO}/branches/main/push");
    fake.post(&path, &by).await;
    let merged = fake.get(&format!("/repos/{REPO}/pulls/3")).await;
    assert_eq!(merged["changed_files"], before["changed_files"], "{merged}");
    assert_eq!(fake.github.pull_files(REPO, 3).await.unwrap(), files);
    let pushed = client.post(url("push")).send().await.unwrap();
    assert!(pushed.status().is_success(), "{}", pushed.status());
    fake.post(&path, &json!({"files": {"LATER": "\n"}})).await;
    let pull = fake.get(&format!("/repos/{REPO}/pulls/3")).await;
    assert_eq!(
        (
            &pull["merged"],
            &pull["mergeable"],
            &pull["merge_commit_sha"]
        ),
        (&json!(true), &Value::Null, &before["head"]["sha"]),
        "{pull}"
    );
    assert_eq!(pull["head"]["sha"], before["head"]["sha"]);
    assert_eq!(pull["changed_files"], before["changed_files"]);
    assert_eq!(fake.github.pull_files(REPO, 3).await.unwrap(), files);
}

#[tokio::test]
async fn a_merged_pr_keeps_its_head_and_files_after_a_push() {
    merged_pr_keeps_its_head_and_files(json!({"head_of": 3})).await;
}

/// The same, the base fast-forwarded to the PR's head branch by name.
#[tokio::test]
async fn a_pr_merged_by_a_fast_forward_keeps_its_files() {
    merged_pr_keeps_its_head_and_files(json!({"to": "pr-greeting"})).await;
}

/// GitHub's compare tells whether a commit contains another: the base
/// moved to a PR's head holds it, and a commit after it too; one of
/// another line does not.
#[tokio::test]
async fn compare_tells_whether_a_commit_contains_another() {
    let fake = Fake::new().await;
    let token = fake.write_token().await;
    let main = fake.main().await;
    let head = fake.get(&format!("/repos/{REPO}/pulls/3")).await["head"]["sha"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(!fake.github.contains(REPO, &main, &head).await.unwrap());
    let later = fake.commit(std::slice::from_ref(&head), &token).await;
    assert!(fake.github.contains(REPO, &later, &head).await.unwrap());
    assert!(fake.github.contains(REPO, &head, &head).await.unwrap());
    let other = fake.commit(&[], &token).await;
    assert!(!fake.github.contains(REPO, &other, &head).await.unwrap());
}
