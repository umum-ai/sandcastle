//! The statuses a PR's page shows: its head's, and once it is merged those
//! of the commit its merge put on the base, each under its commit.

use serde_json::{Value, json};

use super::drift::{read, send, shown, stand, token};
use super::scopes::{app_of, app_router};
use super::*;

const REPO: &str = "demo/hello";
const FORK: &str = "demo-fork/hello";

async fn pull(router: &Router, n: u64) -> Value {
    read(router, &format!("/repos/{REPO}/pulls/{n}")).await
}

fn sha(value: &Value) -> &str {
    value.as_str().unwrap()
}

/// Sets `context` as `state` on the commit `sha` of `repo`: the item a page
/// shows.
async fn set(router: &Router, (repo, sha): (&str, &str), context: &str, state: &str) -> String {
    let token = &token(router, json!({"statuses": "write"})).await;
    let url = format!("https://drift.test/{context}");
    let status =
        json!({"state": state, "context": context, "description": "<1 root>", "target_url": url});
    let path = format!("/repos/{repo}/statuses/{sha}");
    let (code, made) = send(router, ("POST", &path), token, status).await;
    assert_eq!(code, StatusCode::CREATED, "{made}");
    format!(
        "<li><b class=\"context\">{context}</b> <span class=\"state\">{state}</span> &lt;1 root&gt; <a href=\"{url}\">Details</a></li>"
    )
}

/// The statuses of PR `n`'s page.
async fn section(router: &Router, n: u64) -> String {
    let page = shown(router, &format!("/{REPO}/pull/{n}")).await;
    let (_, section) = page
        .split_once("<h2>Statuses</h2><ul id=\"statuses\">")
        .unwrap();
    section.split_once("</ul><ol ").unwrap().0.to_owned()
}

/// What the page shows of the commit `sha` of `repo`, whose page the link
/// opens with the same `items`.
async fn group(router: &Router, (repo, sha): (&str, &str), items: &str) -> String {
    let path = format!("/{repo}/commit/{sha}");
    let page = shown(router, &path).await;
    assert!(
        page.contains(&format!("<ul id=\"statuses\">{items}</ul>")),
        "{page}"
    );
    format!("<li>commit <a href=\"{path}\">{sha}</a><ul>{items}</ul></li>")
}

/// An open PR's page shows its head's statuses alone, its test merge
/// nowhere; merged, by a squash or a merge commit, the merge's too.
#[tokio::test]
async fn a_merged_pr_shows_the_statuses_of_its_head_and_its_merge() {
    for (n, method) in [(3, "squash"), (9, "merge")] {
        let router = &app_router();
        let before = pull(router, n).await;
        let head = sha(&before["head"]["sha"]);
        let on_head = set(router, (REPO, head), "ci", "success").await;
        assert_eq!(section(router, n).await, on_head);
        let page = shown(router, &format!("/{REPO}/pull/{n}")).await;
        assert!(!page.contains(sha(&before["merge_commit_sha"])), "{page}");

        let merge = format!("repos/{REPO}/pulls/{n}/merge");
        let (code, _) = stand(router, &merge, &format!("merge_method={method}")).await;
        assert_eq!(code, StatusCode::OK);
        let after = pull(router, n).await;
        let merge = sha(&after["merge_commit_sha"]);
        assert_ne!(merge, head);
        set(router, (REPO, merge), "roots", "failure").await;
        let on_merge = set(router, (REPO, merge), "roots", "success").await;
        let groups = [
            group(router, (REPO, head), &on_head).await,
            group(router, (REPO, merge), &on_merge).await,
        ];
        assert_eq!(section(router, n).await, groups.concat());
    }
}

/// A base moved to the PR's head: one commit, its statuses shown once.
#[tokio::test]
async fn a_pr_merged_at_its_head_shows_its_statuses_once() {
    let router = &app_router();
    let head = pull(router, 3).await["head"]["sha"].clone();
    let push = "/_stand/repos/demo/hello/branches/main/push";
    let (code, _) = send(router, ("POST", push), "", json!({"head_of": 3})).await;
    assert_eq!(code, StatusCode::OK);
    let after = pull(router, 3).await;
    assert_eq!(
        (&after["merged"], &after["merge_commit_sha"]),
        (&json!(true), &head)
    );
    let status = set(router, (REPO, sha(&head)), "roots", "failure").await;
    let one = group(router, (REPO, sha(&head)), &status).await;
    assert_eq!(section(router, 3).await, one);
}

/// A PR merged with no `merge_commit_sha` (a fixture, its branch deleted or
/// not, or one a fake that keeps a state marks merged) shows its head's
/// statuses alone.
#[tokio::test]
async fn a_pr_merged_by_no_commit_shows_its_heads_statuses() {
    let dir = tempfile::tempdir().unwrap();
    let repos = demo().with_state_dir(dir.path()).unwrap();
    let kept = app_of(repos);
    let (code, _) = stand(&kept, "repos/demo/hello/pulls/9/merge", "").await;
    assert_eq!(code, StatusCode::OK);
    for (router, n) in [(&app_router(), 6), (&app_router(), 11), (&kept, 9)] {
        let merged = pull(router, n).await;
        assert_eq!(
            (&merged["merged"], &merged["merge_commit_sha"]),
            (&json!(true), &Value::Null)
        );
        let head = sha(&merged["head"]["sha"]);
        let status = set(router, (REPO, head), "ci", "success").await;
        let one = group(router, (REPO, head), &status).await;
        assert_eq!(section(router, n).await, one);
    }
}

/// The head of a fork's PR is a commit of the fork: its statuses are read
/// there, open and merged, the merge's in the PR's repository.
#[tokio::test]
async fn a_fork_prs_head_shows_its_statuses_in_the_fork() {
    let dir = tempfile::tempdir().unwrap();
    for (branch, file) in [
        ("demo/hello/main", "README.md"),
        ("demo-fork/hello/main", "README.md"),
        ("demo-fork/hello/patch-1", "new.md"),
    ] {
        let branch = dir.path().join(branch);
        std::fs::create_dir_all(&branch).unwrap();
        std::fs::write(branch.join(file), "# hello\n").unwrap();
    }
    let base = dir.path().join("demo-fork/hello/patch-1/.base");
    std::fs::write(base, "main\n").unwrap();
    let router = &app_of(Repos::load(dir.path()).unwrap());
    // the fixture PR 5: from demo-fork/hello's patch-1
    let head = pull(router, 5).await["head"]["sha"].clone();
    let head = (FORK, sha(&head));
    let on_head = set(router, head, "ci", "success").await;
    assert_eq!(section(router, 5).await, on_head);

    let (code, _) = stand(router, "repos/demo/hello/pulls/5/merge", "").await;
    assert_eq!(code, StatusCode::OK);
    let merge = pull(router, 5).await["merge_commit_sha"].clone();
    let merge = (REPO, sha(&merge));
    let on_merge = set(router, merge, "roots", "failure").await;
    let groups = [
        group(router, head, &on_head).await,
        group(router, merge, &on_merge).await,
    ];
    assert_eq!(section(router, 5).await, groups.concat());
}
