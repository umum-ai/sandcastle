//! The client's commit statuses and issues, what the drift report writes,
//! against the fake GitHub served in this process, as the App.

use sandcastle_core::providers::{CombinedStatus, CommitStatus, GitHub, ListedIssue};
use sandcastle_github::HttpGitHub;
use sandcastle_local::fake_github::BOT_LOGIN;
use serde_json::{Value, json};

use crate::refs::Fake;

const REPO: &str = "demo/hello";

impl Fake {
    /// The tokens it minted for `permissions` alone, as `/_stand/tokens`
    /// shows them.
    async fn minted(&self, permissions: Value) -> Vec<Value> {
        let client = reqwest::Client::new();
        let tokens = client.get(format!("{}/_stand/tokens", self.base));
        let tokens = tokens.header("accept", "application/json").send().await;
        let tokens = tokens.unwrap().bytes().await.unwrap();
        let tokens: Value = serde_json::from_slice(&tokens).unwrap();
        let all = tokens["tokens"].as_array().unwrap().iter();
        let all = all.filter(|t| t["permissions"] == permissions);
        all.cloned().collect()
    }
}

fn status(context: &str, state: &str) -> CommitStatus {
    CommitStatus {
        state: state.into(),
        context: context.into(),
        description: "no root drifted".into(),
        url: "https://sandcastle.test/roots".into(),
    }
}

#[tokio::test]
async fn client_sets_and_reads_commit_statuses_with_a_token_of_statuses_alone() {
    let fake = Fake::new().await;
    let main = fake.main().await;
    let none = fake.github.combined_status(REPO, &main).await.unwrap();
    let pending = CombinedStatus {
        state: "pending".into(),
        statuses: vec![],
    };
    assert_eq!(none, pending);
    for state in ["failure", "success"] {
        let status = status("sandcastle/drift", state);
        fake.github.set_status(REPO, &main, &status).await.unwrap();
    }
    let read = fake.github.combined_status(REPO, &main).await.unwrap();
    let success = CombinedStatus {
        state: "success".into(),
        statuses: vec![status("sandcastle/drift", "success")],
    };
    assert_eq!(read, success, "the latest of the context");
    let [token] = &fake.minted(json!({"statuses": "write"})).await[..] else {
        panic!("one token of statuses: write alone");
    };
    assert_eq!(token["writes"].as_array().unwrap().len(), 2);
    assert_eq!(token["reads"][0]["covered"], true);

    // every page, of 100 contexts and more
    for n in 0..100 {
        let status = status(&format!("context {n}"), "success");
        fake.github.set_status(REPO, &main, &status).await.unwrap();
    }
    let read = fake.github.combined_status(REPO, &main).await.unwrap();
    assert_eq!(read.statuses.len(), 101);
    // GitHub's refusal is an error
    let unknown = status("sandcastle/drift", "drifted");
    let refused = fake.github.set_status(REPO, &main, &unknown).await;
    assert!(refused.unwrap_err().to_string().contains("422"));
}

#[tokio::test]
async fn client_opens_edits_lists_and_pins_an_issue() {
    let fake = Fake::new().await;
    let github = &fake.github;
    let opened = github.open_issue(REPO, "Drift", "one root").await.unwrap();
    assert_eq!(opened, 12);
    let path = format!("/_stand/repos/{REPO}/issues/12/close");
    fake.post(&path, &json!({})).await;
    assert!(github.edit_issue(REPO, 12, "two roots").await.unwrap());
    assert!(github.issue(REPO, 12).await.unwrap().unwrap().open);
    assert!(!github.edit_issue(REPO, 99, "two roots").await.unwrap());

    // the issues alone, no PR among them, the bot's body as edited
    let issues = github.issues(REPO).await.unwrap();
    let numbers: Vec<_> = issues.iter().map(|i| i.number).collect();
    assert_eq!(numbers, [12, 8, 7, 2, 1]);
    let drift = ListedIssue {
        number: 12,
        login: BOT_LOGIN.into(),
        body: "two roots".into(),
    };
    assert_eq!(issues[0], drift);

    for number in [12, 12, 1, 2] {
        assert!(github.pin_issue(REPO, number).await.unwrap(), "{number}");
    }
    assert!(!github.pin_issue(REPO, 7).await.unwrap(), "a fourth");
    assert!(github.pin_issue(REPO, 99).await.is_err(), "no such issue");
    let written = fake.minted(json!({"issues": "write"})).await;
    assert_eq!(written.len(), 1, "{written:?}");

    // an answer lost is an error, and the issue is there; every page of them
    fake.post("/_stand/issues/drop-next", &json!({})).await;
    assert!(github.open_issue(REPO, "Drift", "lost").await.is_err());
    assert_eq!(github.issues(REPO).await.unwrap()[0].body, "lost");
    for _ in 0..100 {
        github.open_issue(REPO, "Drift", "more").await.unwrap();
    }
    assert_eq!(github.issues(REPO).await.unwrap().len(), 106);
}

/// A client that does not act as the App, an execution's, writes none.
#[tokio::test]
async fn only_the_app_writes_statuses_and_issues() {
    let fake = Fake::new().await;
    let token = fake.github.run_token(REPO).await.unwrap();
    let main = fake.main().await;
    let scoped = HttpGitHub::new(&fake.base).with_token(Some(token), vec![REPO.into()]);
    let status = status("sandcastle/drift", "success");
    assert!(scoped.set_status(REPO, &main, &status).await.is_err());
    assert!(scoped.open_issue(REPO, "Drift", "").await.is_err());
    assert!(scoped.edit_issue(REPO, 1, "").await.is_err());
    assert!(scoped.pin_issue(REPO, 1).await.is_err());
    assert!(!scoped.refused(), "nothing was sent past its scope");
}

/// A PR squashed reads merged by the squash's commit, though its base does
/// not contain its head.
#[tokio::test]
async fn a_squashed_pr_reads_its_merge_commit() {
    let fake = Fake::new().await;
    let path = format!("/_stand/repos/{REPO}/pulls/3/merge");
    let open = fake.github.pull_revision(REPO, 3).await.unwrap().unwrap();
    assert_eq!((open.merged, open.merge_commit), (false, None));
    fake.post(&path, &json!({"merge_method": "squash"})).await;
    let pull = fake.github.pull_revision(REPO, 3).await.unwrap().unwrap();
    let main = fake.main().await;
    assert!(pull.merged);
    assert_eq!(pull.merge_commit.as_deref(), Some(main.as_str()));
    let contains = fake.github.contains(REPO, &main, &pull.head).await;
    assert!(!contains.unwrap());
}
