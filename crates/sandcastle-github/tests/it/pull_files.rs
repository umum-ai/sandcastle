//! `HttpGitHub::pull_files` and `pull_revision` against the fake GitHub,
//! served inside the test process: every page of a PR's files, a rename
//! with its previous path, and a PR changing more files than GitHub lists.

use std::path::Path;

use sandcastle_core::providers::{GitHub, PULL_FILES_LIMIT, PullFile};
use sandcastle_github::HttpGitHub;
use sandcastle_local::fake_github::{Repos, USERS, router};

/// Lays out `branch` of `acme/files` under `dir` with `files` (path,
/// contents).
fn layout(dir: &Path, branch: &str, files: &[(String, &str)]) {
    for (path, contents) in files {
        let file = dir.join("acme/files").join(branch).join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, contents).unwrap();
    }
}

/// The fake serving the repositories of `dir`, with PR 1 of `acme/files`
/// opened from `topic` into `main`; the client.
async fn opened(dir: &Path) -> HttpGitHub {
    let app = router(Repos::load(dir).unwrap());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let created = reqwest::Client::new()
        .post(format!("{base}/repos/acme/files/pulls"))
        .bearer_auth(USERS[0].1)
        .body(r#"{"title": "files", "head": "topic", "base": "main"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(created.status(), reqwest::StatusCode::CREATED);
    HttpGitHub::new(&base)
}

/// `n` files `f0000.txt`…, each its own bytes.
fn numbered(n: usize) -> Vec<(String, &'static str)> {
    (0..n).map(|i| (format!("f{i:04}.txt"), "x\n")).collect()
}

#[tokio::test]
async fn pull_files_reads_every_page_of_a_prs_files() {
    let dir = tempfile::tempdir().unwrap();
    layout(dir.path(), "main", &[("README".into(), "hi\n")]);
    let mut topic = numbered(150);
    topic.push(("README".into(), "hi\n"));
    layout(dir.path(), "topic", &topic);
    let github = opened(dir.path()).await;
    let files = github.pull_files("acme/files", 1).await.unwrap();
    let names: Vec<_> = files.iter().map(|f| f.filename.as_str()).collect();
    assert_eq!(names.len(), 150, "a page of 100 and one of 50");
    assert_eq!((names[0], names[149]), ("f0000.txt", "f0149.txt"));
    assert!(files.iter().all(|f| f.previous_filename.is_none()));
    let revision = github
        .pull_revision("acme/files", 1)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (revision.base.as_str(), revision.changed_files),
        ("main", 150)
    );
}

#[tokio::test]
async fn pull_files_reads_a_renamed_file_with_its_previous_filename() {
    let dir = tempfile::tempdir().unwrap();
    layout(dir.path(), "main", &[("old/name.txt".into(), "the same\n")]);
    layout(
        dir.path(),
        "topic",
        &[("new/name.txt".into(), "the same\n")],
    );
    let github = opened(dir.path()).await;
    let files = github.pull_files("acme/files", 1).await.unwrap();
    assert_eq!(
        files,
        [PullFile {
            filename: "new/name.txt".into(),
            previous_filename: Some("old/name.txt".into()),
        }]
    );
}

/// GitHub lists at most 3000 files of a PR: one changing 3001 is listed
/// cut, while its `changed_files` counts them all, so the client sees the
/// list is short.
#[tokio::test]
async fn a_pr_changing_3001_files_lists_3000_and_counts_3001() {
    let dir = tempfile::tempdir().unwrap();
    layout(dir.path(), "main", &[("README".into(), "hi\n")]);
    let mut topic = numbered(3001);
    topic.push(("README".into(), "hi\n"));
    layout(dir.path(), "topic", &topic);
    let github = opened(dir.path()).await;
    let revision = github
        .pull_revision("acme/files", 1)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(revision.changed_files, 3001);
    let files = github.pull_files("acme/files", 1).await.unwrap();
    assert_eq!(files.len() as u64, PULL_FILES_LIMIT);
    assert_eq!(files.last().unwrap().filename, "f2999.txt");
}
