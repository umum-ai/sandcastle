//! A pull request's files (`GET …/pulls/{number}/files`): in pages with the
//! `Link` header, a rename told from a removal and an addition, and the
//! counts of the PR.

use serde_json::{Value, json};

use super::*;

/// Lays out `branch` of `acme/files` under `dir` with `files` (path,
/// contents).
pub(super) fn layout(dir: &std::path::Path, branch: &str, files: &[(String, String)]) {
    for (path, contents) in files {
        let file = dir.join("acme/files").join(branch).join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, contents).unwrap();
    }
}

/// Opens a PR of `acme/files` from `head` into `main` as a demo account:
/// its JSON.
pub(super) async fn open(router: &Router, head: &str) -> Value {
    let json = json!({"title": "a change", "head": head, "base": "main"}).to_string();
    let request = api("POST", "/repos/acme/files/pulls", USERS[0].1);
    let (status, _, body) = call(router, request, &json).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    serde_json::from_str(&body).unwrap()
}

/// `path`'s status, `Link` and JSON.
async fn read(router: &Router, path: &str) -> (StatusCode, String, Value) {
    let request = axum::http::Request::get(path).body(Body::empty()).unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let link = response.headers().get(header::LINK);
    let link = link.map_or("", |l| l.to_str().unwrap()).to_owned();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        link,
        serde_json::from_slice(&body).unwrap_or_default(),
    )
}

/// A PR adding 130 files lists 30 a page by default, `per_page` up to 100,
/// by filename, with the next and last pages linked until the last.
#[tokio::test]
async fn the_files_of_a_pr_list_in_pages_with_a_link_to_the_next_and_last() {
    let dir = tempfile::tempdir().unwrap();
    layout(dir.path(), "main", &[("README".into(), "hi\n".into())]);
    let added: Vec<_> = (0..130)
        .map(|i| (format!("f{i:03}.txt"), format!("{i}\nline\n")))
        .collect();
    layout(dir.path(), "topic", &[("README".into(), "hi\n".into())]);
    layout(dir.path(), "topic", &added);
    let router = router(Repos::load(dir.path()).unwrap());
    let pr = open(&router, "topic").await;
    assert_eq!(pr["number"], 1);
    assert_eq!(
        (&pr["changed_files"], &pr["additions"], &pr["deletions"]),
        (&json!(130), &json!(260), &json!(0))
    );

    let (status, link, page) = read(&router, "/repos/acme/files/pulls/1/files").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page.as_array().unwrap().len(), 30);
    assert!(
        link.contains("files?per_page=30&page=2>; rel=\"next\""),
        "{link}"
    );
    assert!(
        link.contains("files?per_page=30&page=5>; rel=\"last\""),
        "{link}"
    );
    let first = &page[0];
    assert_eq!(
        (&first["filename"], &first["status"], &first["additions"]),
        (&json!("f000.txt"), &json!("added"), &json!(2))
    );
    assert_eq!(first["changes"], 2);
    assert_eq!(first["sha"].as_str().unwrap().len(), 40);
    for url in ["blob_url", "raw_url", "contents_url"] {
        assert!(first[url].as_str().unwrap().contains("f000.txt"), "{url}");
    }

    let path = "/repos/acme/files/pulls/1/files?per_page=100&page=2";
    let (_, link, page) = read(&router, path).await;
    let names: Vec<_> = (page.as_array().unwrap().iter())
        .map(|f| f["filename"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names.len(), 30);
    assert_eq!(
        (names[0].as_str(), names[29].as_str()),
        ("f100.txt", "f129.txt")
    );
    assert_eq!(link, "", "the last page links nothing");
    let (status, _, _) = read(&router, "/repos/acme/files/pulls/2/files").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// A file moved with its bytes is one `renamed` entry with its
/// `previous_filename`; a file whose bytes changed is `modified`, one gone
/// `removed`, a second copy of the moved bytes `added`.
#[tokio::test]
async fn a_moved_file_is_listed_once_as_renamed_with_its_previous_filename() {
    let dir = tempfile::tempdir().unwrap();
    let file = |p: &str, c: &str| (p.to_owned(), c.to_owned());
    let main = [
        file("docs/old.md", "the same\n"),
        file("gone.txt", "bye\n"),
        file("edit.txt", "a\nb\n"),
    ];
    layout(dir.path(), "main", &main);
    let topic = [
        file("docs/new.md", "the same\n"),
        file("docs/z-copy.md", "the same\n"),
        file("edit.txt", "a\nc\nd\n"),
    ];
    layout(dir.path(), "topic", &topic);
    let router = router(Repos::load(dir.path()).unwrap());
    let pr = open(&router, "topic").await;
    assert_eq!(pr["changed_files"], 4);

    let (_, _, files) = read(&router, "/repos/acme/files/pulls/1/files").await;
    let shown: Vec<_> = (files.as_array().unwrap().iter())
        .map(|f| {
            let previous = f.get("previous_filename").cloned();
            (f["filename"].clone(), f["status"].clone(), previous)
        })
        .collect();
    assert_eq!(
        shown,
        [
            (
                json!("docs/new.md"),
                json!("renamed"),
                Some(json!("docs/old.md"))
            ),
            (json!("docs/z-copy.md"), json!("added"), None),
            (json!("edit.txt"), json!("modified"), None),
            (json!("gone.txt"), json!("removed"), None),
        ]
    );
    assert_eq!(
        (&files[2]["additions"], &files[2]["deletions"]),
        (&json!(2), &json!(1))
    );
}

/// Writes `contents` at `path` (`<owner>/<repo>/<branch>/…`) under `dir`.
fn put(dir: &std::path::Path, path: &str, contents: &str) {
    let file = dir.join(path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, contents).unwrap();
}

/// The filenames of PR `n` of `repo`'s files, every one on its first page.
async fn filenames(router: &Router, repo: &str, n: u64) -> Vec<String> {
    let path = format!("/repos/{repo}/pulls/{n}/files?per_page=100");
    let (status, _, files) = read(router, &path).await;
    assert_eq!(status, StatusCode::OK, "{files}");
    (files.as_array().unwrap().iter())
        .map(|f| f["filename"].as_str().unwrap().to_owned())
        .collect()
}

/// A PR's files are compared from the merge base, as GitHub compares a PR:
/// a base that moved on from where the head forked (both derive from
/// `main`) lists none of its own changes, a root's file the head does not
/// touch among them; only the head's.
#[tokio::test]
async fn a_prs_files_count_from_the_merge_base_not_a_base_moved_on() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    put(d, "acme/files/main/roots/net/main.tf", "# net\n");
    put(d, "acme/files/main/roots/app/main.tf", "# app\n");
    put(d, "acme/files/moved/.base", "main\n");
    put(
        d,
        "acme/files/moved/roots/net/main.tf",
        "# net, on the base\n",
    );
    put(
        d,
        "acme/files/moved/roots/net/new.tf",
        "# added on the base\n",
    );
    put(d, "acme/files/topic/.base", "main\n");
    put(d, "acme/files/topic/roots/app/main.tf", "# app, changed\n");
    let router = router(Repos::load(d).unwrap());
    let json = json!({"title": "app", "head": "topic", "base": "moved"}).to_string();
    let request = api("POST", "/repos/acme/files/pulls", USERS[0].1);
    let (status, _, body) = call(&router, request, &json).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let pr: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(pr["changed_files"], 1);
    let n = pr["number"].as_u64().unwrap();
    assert_eq!(
        filenames(&router, "acme/files", n).await,
        ["roots/app/main.tf"]
    );
}

/// A fork's PR whose fork the fake serves lists the files its head
/// changes, a root's among them, and shows that head's commit.
#[tokio::test]
async fn a_fork_prs_files_are_its_heads_when_the_fork_is_served() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    put(d, "demo/hello/main/roots/app/main.tf", "# app\n");
    put(d, "demo-fork/hello/main/roots/app/main.tf", "# app\n");
    put(d, "demo-fork/hello/patch-1/.base", "main\n");
    put(
        d,
        "demo-fork/hello/patch-1/roots/app/main.tf",
        "# from a fork\n",
    );
    let repos = Repos::load(d).unwrap();
    let head = repos.resolve("demo-fork/hello", "patch-1").unwrap();
    let router = router(repos);
    // the fixture PR 5 of demo/hello: from demo-fork/hello's patch-1
    let (status, _, pr) = read(&router, "/repos/demo/hello/pulls/5").await;
    assert_eq!(status, StatusCode::OK, "{pr}");
    assert_eq!(
        (&pr["head"]["sha"], &pr["changed_files"]),
        (&json!(head), &json!(1))
    );
    assert_eq!(
        filenames(&router, "demo/hello", 5).await,
        ["roots/app/main.tf"]
    );
}
