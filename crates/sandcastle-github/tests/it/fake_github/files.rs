//! Files at a commit: read and linked to their page, the pending config's
//! link still at its commit after the branch moved on.

use super::*;

/// A file at a commit, read raw through the contents API, as the config of
/// the control repository is read; a missing file, or a ref that does not
/// resolve, is `None`. The file's page at that commit (the pending config's
/// link) shows its content.
#[tokio::test]
async fn reads_a_file_at_a_commit_and_links_its_page() {
    let repos = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../demo/repos");
    let app = router(Repos::load(&repos).unwrap());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let github = HttpGitHub::new(&base);
    let main = github.resolve("demo/hello", "main").await.unwrap().unwrap();
    let feature = github.resolve("demo/hello", "feature").await.unwrap();
    let read = |sha: String, path: &'static str| {
        let github = &github;
        async move { github.file("demo/hello", &sha, path).await.unwrap() }
    };
    assert_eq!(
        read(main.clone(), "greeting.txt").await.as_deref(),
        Some(&b"hello from main\n"[..])
    );
    assert_eq!(
        read(feature.unwrap(), "greeting.txt").await.as_deref(),
        Some(&b"hello from feature\n"[..])
    );
    assert_eq!(read(main.clone(), "nope.txt").await, None);
    assert_eq!(read("0".repeat(40), "greeting.txt").await, None);
    let infra = github.resolve("demo/infra", "main").await.unwrap().unwrap();
    let nested = github
        .file("demo/infra", &infra, "stack/main.tf")
        .await
        .unwrap();
    assert!(nested.is_some_and(|b| !b.is_empty()));
    // a directory is no file: GitHub lists it as JSON even when asked raw
    assert_eq!(
        github.file("demo/infra", &infra, "stack").await.unwrap(),
        None
    );
    let client = reqwest::Client::new();
    let contents = format!("{base}/repos/demo/infra/contents/stack?ref={infra}");
    let listing = client
        .get(&contents)
        .header("accept", "application/vnd.github.raw+json")
        .send()
        .await
        .unwrap();
    assert_eq!(listing.status(), 200);
    assert_eq!(listing.headers()["content-type"], "application/json");
    let listing: serde_json::Value = listing.json().await.unwrap();
    assert!(
        listing
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["path"] == "stack/main.tf" && e["type"] == "file"),
        "{listing}"
    );
    // no representation but raw is served
    let plain = client.get(&contents).send().await.unwrap();
    assert_eq!(plain.status(), 406);

    let github_settings = sandcastle_core::config::GitHub {
        url: base.clone(),
        web: None,
        client_id: None,
        bot: None,
    };
    let link =
        sandcastle_core::config::file_link(&github_settings, "demo/hello", &main, "greeting.txt");
    let page = reqwest::get(&link).await.unwrap();
    assert_eq!(page.status(), 200, "{link}");
    let page = page.text().await.unwrap();
    assert!(page.contains("hello from main"), "{page}");
    let missing = reqwest::get(link.replace("greeting", "nope"))
        .await
        .unwrap();
    assert_eq!(missing.status(), 404);
}

/// The pending config's link, as a reconciler pass reports it from the
/// fake GitHub's control repository, opens the file's bytes at the reported
/// commit, also after the default branch moved on to another config.
#[tokio::test]
async fn the_pending_configs_link_shows_its_bytes_at_its_commit_after_the_branch_moves_on() {
    use sandcastle_core::{clock::ManualClock, config::Settings, control, store::MemStore};
    let dir = tempfile::tempdir().unwrap();
    let (first, second) = ("version: 1\nallow: [a]\n", "version: 1\nallow: [b]\n");
    for (branch, text) in [("main", first), ("other", second)] {
        let branch = dir.path().join("demo/control").join(branch);
        std::fs::create_dir_all(&branch).unwrap();
        std::fs::write(branch.join("sandcastle.yaml"), text).unwrap();
    }
    let branches = dir.path().join("default-branches");
    std::fs::write(&branches, "demo/control main\n").unwrap();
    let repos = Repos::load(dir.path())
        .unwrap()
        .with_default_branches(branches.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router(repos)).await.unwrap() });
    let settings = Settings::from_yaml(&format!(
        "version: 1\ncloud: {{adapter: local}}\npublic_url: http://x\ngithub: {{url: \"{base}\"}}\ncontrol: {{repo: demo/control, path: sandcastle.yaml}}\n"
    ))
    .unwrap();
    let (store, github) = (MemStore::default(), HttpGitHub::new(&base));
    // never moved: the read's deadline does not pass
    let clock = ManualClock::new(std::time::Duration::ZERO);
    let pending = async || {
        control::read(
            &store,
            &github,
            &clock,
            &settings,
            control::Reached {
                secrets: &sandcastle_core::providers::NoSecrets,
                states: &sandcastle_core::providers::NoSharedStates,
            },
        )
        .await
        .unwrap();
        control::configs(&store).unwrap().pending.unwrap()
    };
    let shown = pending().await;
    let main = github.resolve("demo/control", "main").await.unwrap();
    assert_eq!(Some(&shown.commit), main.as_ref());
    assert_eq!(
        shown.id,
        sandcastle_core::config::config_id(first.as_bytes())
    );
    std::fs::write(&branches, "demo/control other\n").unwrap();
    let moved = pending().await;
    assert_ne!(moved.commit, shown.commit);
    for (link, text) in [(&shown.link, first), (&moved.link, second)] {
        let page = reqwest::get(link).await.unwrap();
        assert_eq!(page.status(), 200, "{link}");
        let page = page.text().await.unwrap();
        assert!(page.contains(text.trim_end()), "{link}: {page}");
    }
}
