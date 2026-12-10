//! Trees, contents and tarballs of the repositories and their refs.

use std::{collections::BTreeMap, fs};

use super::*;

async fn redirect(path: &str) -> (StatusCode, String) {
    let request = axum::http::Request::get(path).body(Body::empty()).unwrap();
    let response = router(demo()).oneshot(request).await.unwrap();
    let location = response.headers().get(header::LOCATION);
    let location = location.map_or("", |l| l.to_str().unwrap()).to_owned();
    (response.status(), location)
}

async fn sha(path: &str) -> String {
    let (status, body) = get(path).await;
    assert_eq!(status, StatusCode::OK, "{path}");
    let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
    value["sha"]
        .as_str()
        .or_else(|| value["commit"]["sha"].as_str())
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn a_directory_at_a_commit_is_a_page_of_its_files_with_their_contents() {
    let main = sha("/repos/demo/infra/branches/main").await;
    let (status, page) = get(&format!("/demo/infra/tree/{main}/stack")).await;
    let page = String::from_utf8(page).unwrap();
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        page.contains(&format!("demo/infra at {main}: stack/")),
        "{page}"
    );
    assert!(
        page.contains("<h2>main.tf</h2><pre># The demo stack"),
        "{page}"
    );
    // and the module it calls, outside its directory
    let (status, page) = get(&format!("/demo/infra/tree/{main}/modules/notice")).await;
    let page = String::from_utf8(page).unwrap();
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        page.contains("<h2>main.tf</h2><pre># The notice module"),
        "{page}"
    );
    assert!(!page.contains("The demo stack"), "{page}");
    // a directory named with reserved characters, and the repository's
    // root (a stack at `.`), are pages of their own files
    let dir = tempfile::tempdir().unwrap();
    let branch = dir.path().join("o/r/main");
    for (path, text) in [("stack/a.tf", "plain"), ("stack#prod/b.tf", "prod")] {
        fs::create_dir_all(branch.join(path).parent().unwrap()).unwrap();
        fs::write(branch.join(path), text).unwrap();
    }
    let repos = Repos::load(dir.path()).unwrap();
    let sha = repos.resolve("o/r", "main").unwrap();
    let app = router(repos);
    let page_of = |url: String| {
        let app = app.clone();
        async move {
            let (status, page) = get_from(app, &url).await;
            assert_eq!(status, StatusCode::OK, "{url}");
            String::from_utf8(page).unwrap()
        }
    };
    let page = page_of(format!("/o/r/tree/{sha}/stack%23prod")).await;
    assert!(page.contains("<h2>b.tf</h2><pre>prod"), "{page}");
    assert!(!page.contains("a.tf"), "{page}");
    let page = page_of(format!("/o/r/tree/{sha}")).await;
    assert!(page.contains("<h2>stack/a.tf</h2>"), "{page}");
    assert!(page.contains("<h2>stack#prod/b.tf</h2>"), "{page}");
    let (status, _) = get_from(app.clone(), &format!("/o/r/tree/{sha}/")).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "the root as a browser normalizes it"
    );
    for missing in [
        format!("/demo/infra/tree/{main}/nope"),
        "/demo/infra/tree/0000000000/stack".into(),
        format!("/demo/nope/tree/{main}/stack"),
    ] {
        assert_eq!(get(&missing).await.0, StatusCode::NOT_FOUND, "{missing}");
    }
}

/// An untrusted component's `diff_url` is GitHub's compare view of its
/// commit against its repository's default branch: the fake's page shows
/// web's module change (`module-change`) and the remote module's pin
/// (`remote-pin-change`) as diffs, and nothing to compare for the default
/// branch's own head, as for the stack that follows it.
#[tokio::test]
async fn a_components_compare_link_is_a_page_of_its_changes_against_the_default_branch() {
    let github = sandcastle_core::config::GitHub {
        url: "http://api".into(),
        web: Some("http://gh/".into()),
        client_id: None,
        bot: None,
    };
    let page = |repo: &'static str, sha: String| {
        let at = sandcastle_core::staging::Directory::at(&github, repo, &sha, "main", "deploy/");
        assert_eq!(
            at.diff_url,
            format!("http://gh/{repo}/compare/main...{sha}")
        );
        async move {
            let (status, page) = get(at.diff_url.strip_prefix("http://gh").unwrap()).await;
            assert_eq!(status, StatusCode::OK);
            String::from_utf8(page).unwrap()
        }
    };
    let change = sha("/repos/demo/web/commits/module-change").await;
    let shown = page("demo/web", change).await;
    assert!(shown.contains("<h2>deploy/main.tf</h2>"), "{shown}");
    assert!(shown.contains("\n+ "), "{shown}");
    let pin = sha("/repos/demo/infra/commits/remote-pin-change").await;
    let shown = page("demo/infra", pin).await;
    assert!(
        shown.contains("<h2>modules/notice/banner.tf</h2>"),
        "{shown}"
    );
    assert!(!shown.contains("<h2>stack/"), "{shown}");
    let main = sha("/repos/demo/infra/commits/main").await;
    let shown = page("demo/infra", main).await;
    assert!(
        shown.contains("There isn't anything to compare."),
        "{shown}"
    );
    for missing in [
        "/demo/infra/compare/main...nope",
        "/demo/infra/compare/main",
        "/demo/nope/compare/main...main",
    ] {
        assert_eq!(get(missing).await.0, StatusCode::NOT_FOUND, "{missing}");
    }
}

#[tokio::test]
async fn the_default_branch_is_the_one_the_file_names_at_each_request() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("default-branches");
    let app = router(demo().with_default_branches(file.clone()));
    let default = |repo: &'static str| {
        let app = app.clone();
        async move {
            let (_, body) = get_from(app, &format!("/repos/{repo}")).await;
            let repo: serde_json::Value = serde_json::from_slice(&body).unwrap();
            repo["default_branch"].as_str().unwrap().to_owned()
        }
    };
    assert_eq!(default("demo/infra").await, "main", "no file yet");
    std::fs::write(&file, "demo/infra stack-comment\ndemo/hello nosuch\n").unwrap();
    assert_eq!(default("demo/infra").await, "stack-comment");
    assert_eq!(default("demo/hello").await, "main", "a branch it lacks");
    // the stack-comment ref differs from main only by its content
    let changed = sha("/repos/demo/infra/branches/stack-comment").await;
    assert_ne!(changed, sha("/repos/demo/infra/branches/main").await);
    std::fs::write(&file, "demo/infra main\n").unwrap();
    assert_eq!(default("demo/infra").await, "main");
}

#[tokio::test]
async fn serves_the_demo_project() {
    let (status, body) = get("/repos/demo/hello").await;
    assert_eq!(status, StatusCode::OK);
    let repo: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(repo["default_branch"], "main");

    let main = sha("/repos/demo/hello/branches/main").await;
    let feature = sha("/repos/demo/hello/branches/feature").await;
    assert_ne!(main, feature);
    assert_eq!(sha("/repos/demo/hello/commits/main").await, main);
    assert_eq!(
        sha(&format!("/repos/demo/hello/commits/{}", &feature[..7])).await,
        feature
    );
    sha("/repos/demo/infra/commits/main").await;

    let mut web = Vec::new();
    let branches = [
        "main",
        "feature",
        "broken",
        "module-change",
        "escaping-module",
        "remote-module",
    ];
    for branch in branches {
        web.push(sha(&format!("/repos/demo/web/branches/{branch}")).await);
    }
    web.sort();
    web.dedup();
    assert_eq!(web.len(), branches.len(), "{web:?}");
    let mut site = Vec::new();
    for branch in ["main", "second", "broken-build"] {
        site.push(sha(&format!("/repos/demo/site/branches/{branch}")).await);
    }
    site.sort();
    site.dedup();
    assert_eq!(site.len(), 3, "{site:?}");

    assert_eq!(
        get("/repos/demo/hello/commits/nope").await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(get("/repos/demo/nope").await.0, StatusCode::NOT_FOUND);

    let (status, location) = redirect("/repos/demo/hello/tarball/nope").await;
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(get(&location).await.0, StatusCode::NOT_FOUND);
    assert_eq!(
        get("/repos/demo/nope/tarball/main").await.0,
        StatusCode::NOT_FOUND
    );

    let (status, location) = redirect(&format!("/repos/demo/hello/tarball/{main}")).await;
    assert_eq!(status, StatusCode::FOUND);
    let (status, body) = get(&location).await;
    assert_eq!(status, StatusCode::OK);
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(body.as_slice()));
    let paths: Vec<String> = archive
        .entries()
        .unwrap()
        .map(|e| e.unwrap().path().unwrap().to_string_lossy().into_owned())
        .collect();
    assert!(
        paths.contains(&format!("demo-hello-{}/Dockerfile", &main[..7])),
        "{paths:?}"
    );
}

#[tokio::test]
async fn a_derived_ref_is_its_bases_tree_with_its_own_files_under_a_sha_of_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let write = |path: &str, text: &str| {
        let path = dir.path().join("o/r").join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write("main/a.txt", "a\n");
    write("main/d/b.txt", "b\n");
    write("one/.base", "main\n");
    write("one/d/b.txt", "b of one\n");
    write("one/c.txt", "c\n");
    write("two/.base", "one\n");
    write("two/a.txt", "a of two\n");
    let repos = Repos::load(dir.path()).unwrap();
    let sha = |r: &str| repos.resolve("o/r", r).unwrap();
    let (main, one, two) = (sha("main"), sha("one"), sha("two"));
    assert!(main != one && one != two && main != two);
    let app = router(repos);
    let text = |files: &BTreeMap<String, (u32, String)>| -> Vec<(String, String)> {
        files
            .iter()
            .map(|(p, (_, t))| (p.clone(), t.clone()))
            .collect()
    };
    let pairs = |list: &[(&str, &str)]| -> Vec<(String, String)> {
        list.iter()
            .map(|(p, t)| ((*p).into(), (*t).into()))
            .collect()
    };
    // served by its SHA: the base's files with its own over them, no .base
    assert_eq!(
        text(&tarball(app.clone(), "o/r", &one).await),
        pairs(&[
            ("a.txt", "a\n"),
            ("c.txt", "c\n"),
            ("d/b.txt", "b of one\n")
        ])
    );
    assert_eq!(
        text(&tarball(app.clone(), "o/r", &two).await),
        pairs(&[
            ("a.txt", "a of two\n"),
            ("c.txt", "c\n"),
            ("d/b.txt", "b of one\n")
        ])
    );
    assert_eq!(
        text(&tarball(app, "o/r", &main).await),
        pairs(&[("a.txt", "a\n"), ("d/b.txt", "b\n")])
    );
    // a base that is no branch: the load fails
    write("bad/.base", "nowhere\n");
    assert!(Repos::load(dir.path()).is_err());
}

#[tokio::test]
async fn a_files_exec_bit_is_kept_in_its_commits_sha_and_its_tarball() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("o/r/main");
    std::fs::create_dir_all(&main).unwrap();
    std::fs::write(main.join("run.sh"), "echo hi\n").unwrap();
    std::fs::write(main.join("data.txt"), "x\n").unwrap();
    let mode = |m| {
        std::fs::set_permissions(main.join("run.sh"), fs::Permissions::from_mode(m)).unwrap();
    };
    mode(0o644);
    let plain = Repos::load(dir.path())
        .unwrap()
        .resolve("o/r", "main")
        .unwrap();
    mode(0o755);
    let repos = Repos::load(dir.path()).unwrap();
    let exec = repos.resolve("o/r", "main").unwrap();
    // only the exec bit changed: another commit
    assert_ne!(plain, exec);
    let files = tarball(router(repos), "o/r", &exec).await;
    assert_eq!(files["run.sh"].0, 0o755);
    assert_eq!(files["data.txt"].0, 0o644);
    // the demo's migration script is executable
    let main = demo().resolve("demo/hello", "main").unwrap();
    let files = tarball(router(demo()), "demo/hello", &main).await;
    assert_eq!(files["migrate.sh"].0, 0o755);
    assert_eq!(files["Dockerfile"].0, 0o644);
}

/// A link's own mode (0777 on Linux) is none of the file's.
#[tokio::test]
async fn a_linked_file_has_the_mode_of_the_file_it_leads_to() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("repos/o/r/main");
    std::fs::create_dir_all(&main).unwrap();
    for (name, mode) in [("run.sh", 0o755), ("data.txt", 0o444)] {
        let file = dir.path().join(name);
        std::fs::write(&file, "x\n").unwrap();
        std::fs::set_permissions(&file, fs::Permissions::from_mode(mode)).unwrap();
        symlink(&file, main.join(name)).unwrap();
    }
    let repos = Repos::load(&dir.path().join("repos")).unwrap();
    let head = repos.resolve("o/r", "main").unwrap();
    let files = tarball(router(repos), "o/r", &head).await;
    assert_eq!(files["run.sh"].0, 0o755);
    assert_eq!(files["data.txt"].0, 0o644);
}

#[tokio::test]
async fn a_slow_build_ref_of_any_suffix_is_served_on_request_with_its_own_greeting_and_sha() {
    // One running fake, never reloaded.
    let app = router(demo());
    let slow = demo().resolve("demo/hello", "slow-build").unwrap();
    let mut shas = vec![slow.clone()];
    for x in ["a1", "2026-12-05-b"] {
        let reference = format!("slow-build-{x}");
        let (status, body) = get_from(
            app.clone(),
            &format!("/repos/demo/hello/commits/{reference}"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{reference}");
        let sha = serde_json::from_slice::<serde_json::Value>(&body).unwrap()["sha"]
            .as_str()
            .unwrap()
            .to_owned();
        let (status, body) = get_from(
            app.clone(),
            &format!("/repos/demo/hello/branches/{reference}"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let branch: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(branch["commit"]["sha"], sha.as_str());
        // fetched by its SHA: slow-build's tree with a greeting of its own
        let files = tarball(app.clone(), "demo/hello", &sha).await;
        let base = tarball(app.clone(), "demo/hello", &slow).await;
        assert_eq!(files["greeting.txt"].1, format!("hello from {reference}\n"));
        assert_eq!(files["Dockerfile"], base["Dockerfile"]);
        assert_eq!(files["migrate.sh"], base["migrate.sh"]);
        assert_eq!(files.len(), base.len());
        // by a prefix too, and the same again on the next request
        let (status, _) = get_from(
            app.clone(),
            &format!("/repos/demo/hello/commits/{}", &sha[..7]),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (_, again) = get_from(
            app.clone(),
            &format!("/repos/demo/hello/commits/{reference}"),
        )
        .await;
        assert!(String::from_utf8(again).unwrap().contains(&sha));
        shas.push(sha);
    }
    shas.dedup();
    assert_eq!(shas.len(), 3, "{shas:?}");
    // slow-build's Dockerfile copies the greeting before its slow step,
    // so a new greeting misses the layer cache of that step
    let dockerfile = &tarball(app.clone(), "demo/hello", &slow).await["Dockerfile"].1;
    let copy = dockerfile.find("COPY greeting.txt").unwrap();
    let sleep = dockerfile.find("sleep 30").unwrap();
    assert!(copy < sleep, "{dockerfile}");
    // no other suffix and no other repository derives a ref
    for (repo, reference) in [
        ("demo/hello", "slow-build-"),
        ("demo/hello", "slow-build-A"),
        ("demo/hello", "slow-build--x"),
        ("demo/hello", "slow-probe-x"),
        ("demo/web", "slow-build-x"),
    ] {
        let (status, _) =
            get_from(app.clone(), &format!("/repos/{repo}/commits/{reference}")).await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{repo} {reference}"
        );
    }
}

#[test]
fn the_webs_pr_greeting_branch_changes_the_greeting_alone() {
    let demo = demo();
    let main = demo.tree("demo/web", "main").unwrap();
    let branch = demo.tree("demo/web", "pr-greeting").unwrap();
    assert_ne!(
        demo.resolve("demo/web", "pr-greeting"),
        demo.resolve("demo/web", "main")
    );
    assert_eq!(branch["greeting.txt"], b"web from pr-greeting\n");
    let mut same = branch;
    same.insert("greeting.txt".into(), main["greeting.txt"].clone());
    assert_eq!(
        same, main,
        "only greeting.txt differs, so deploy/ is main's"
    );
    assert!(main.keys().any(|p| p.starts_with("deploy/")));
}
