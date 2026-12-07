//! The real GitHub client against the fake GitHub's handler, served inside
//! the test process.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use sandcastle_core::providers::GitHub;
use sandcastle_github::HttpGitHub;
use sandcastle_local::fake_github::{Repos, router};

mod files;
mod user_authorization;

async fn fake() -> HttpGitHub {
    let repos = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../demo/repos");
    let app = router(Repos::load(&repos).unwrap());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    HttpGitHub::new(&base)
}

fn read(dir: &Path, file: &str) -> String {
    std::fs::read_to_string(dir.join(file)).unwrap()
}

/// hello's main and feature: each tree at its SHA, with the migration its
/// job runs and its exec bit kept from the tree to the fetched file.
async fn fetches_hellos_main_and_feature(github: &HttpGitHub, main: &str, feature: &str) {
    for (sha, greeting) in [(main, "hello from main"), (feature, "hello from feature")] {
        let dir = tempfile::tempdir().unwrap();
        github.fetch("demo/hello", sha, dir.path()).await.unwrap();
        assert_eq!(read(dir.path(), "greeting.txt").trim(), greeting);
        assert!(read(dir.path(), "Dockerfile").contains("SANDCASTLE_SHA"));
    }

    // hello's main and feature carry the migration its job runs
    for sha in [main, feature] {
        let dir = tempfile::tempdir().unwrap();
        github.fetch("demo/hello", sha, dir.path()).await.unwrap();
        assert!(read(dir.path(), "Dockerfile").contains("COPY migrate.sh"));
        assert!(read(dir.path(), "migrate.sh").contains("applied"));
        // its exec bit kept from the tree to the fetched file
        let mode = |f: &str| {
            std::fs::metadata(dir.path().join(f))
                .unwrap()
                .permissions()
                .mode()
        };
        assert_eq!(mode("migrate.sh") & 0o111, 0o111);
        assert_eq!(mode("greeting.txt") & 0o111, 0);
    }
}

#[tokio::test]
async fn resolves_refs_and_fetches_trees_at_a_sha() {
    let github = fake().await;
    assert_eq!(github.default_branch("demo/hello").await.unwrap(), "main");
    let main = github.resolve("demo/hello", "main").await.unwrap().unwrap();
    let feature = github
        .resolve("demo/hello", "feature")
        .await
        .unwrap()
        .unwrap();
    assert_ne!(main, feature);
    assert_eq!(main.len(), 40);
    assert_eq!(
        github.resolve("demo/hello", &feature).await.unwrap(),
        Some(feature.clone())
    );
    assert_eq!(github.resolve("demo/hello", "nope").await.unwrap(), None);
    // a ref is one path segment: no suffix can turn it into a query, a
    // fragment or another path that resolves
    for bad in [
        "main?typo",
        "main#x",
        "main/x",
        "../hello/commits/main",
        "%6Dain",
        "..",
        ".",
    ] {
        assert_eq!(
            github.resolve("demo/hello", bad).await.unwrap(),
            None,
            "{bad}"
        );
    }
    assert_eq!(github.resolve("demo/nope", "main").await.unwrap(), None);

    fetches_hellos_main_and_feature(&github, &main, &feature).await;

    // a fresh slow ref, resolved and fetched by its SHA from the running fake
    let slow = github
        .resolve("demo/hello", "slow-build-q7")
        .await
        .unwrap()
        .unwrap();
    assert_ne!(
        slow,
        github
            .resolve("demo/hello", "slow-build")
            .await
            .unwrap()
            .unwrap()
    );
    let dir = tempfile::tempdir().unwrap();
    github.fetch("demo/hello", &slow, dir.path()).await.unwrap();
    assert_eq!(
        read(dir.path(), "greeting.txt"),
        "hello from slow-build-q7\n"
    );

    // a ref that fails at each step, each distinct from main and the others
    let mut shas = vec![main.clone(), feature.clone()];
    for (repo, branch) in [
        ("demo/hello", "broken-build"),
        ("demo/hello", "broken-apply"),
        ("demo/hello", "broken-migrate"),
        ("demo/web", "broken"),
        ("demo/web", "module-change"),
        ("demo/web", "escaping-module"),
        ("demo/web", "remote-module"),
    ] {
        let sha = github.resolve(repo, branch).await.unwrap();
        let sha = sha.unwrap_or_else(|| panic!("{repo} has no {branch}"));
        assert!(!shas.contains(&sha), "{repo}@{branch}");
        shas.push(sha);
    }
    let web_main = github.resolve("demo/web", "main").await.unwrap().unwrap();
    assert!(!shas.contains(&web_main));

    assert_eq!(github.default_branch("demo/infra").await.unwrap(), "main");
    let infra = github.resolve("demo/infra", "main").await.unwrap().unwrap();
    let dir = tempfile::tempdir().unwrap();
    github
        .fetch("demo/infra", &infra, dir.path())
        .await
        .unwrap();
    let stack = read(dir.path(), "stack/main.tf");
    assert!(stack.contains(r#"output "sandcastle""#));
    assert!(stack.contains("migrate = [docker_container.hello_migrate.name]"));

    let dir = tempfile::tempdir().unwrap();
    assert!(
        github
            .fetch("demo/hello", &"0".repeat(40), dir.path())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn user_names_the_account_of_each_demo_token_and_reports_a_refusal() {
    use sandcastle_local::fake_github::USERS;
    let github = fake().await;
    for (login, token) in USERS {
        assert_eq!(github.user(token).await.unwrap().as_deref(), Some(login));
    }
    assert_eq!(github.user("gho_not_a_demo_token").await.unwrap(), None);
    // a GitHub that does not answer is an error, which never names the token
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let gone = HttpGitHub::new(&format!("http://{}", listener.local_addr().unwrap()));
    drop(listener);
    let error = format!("{:#}", gone.user(USERS[0].1).await.unwrap_err());
    assert!(error.contains("/user"), "{error}");
    assert!(!error.contains(USERS[0].1), "{error}");
}

/// A reply comment: posted with the installation's token it is authored by
/// the bot, and its delivery, signed over its bytes with the secret, reads as
/// an `issue_comment` `created` by an author of type `Bot`; the stand serves
/// those bytes again.
#[tokio::test]
async fn a_comment_written_with_the_bots_token_is_the_bots_and_delivered_signed() {
    use axum::{body::Bytes, http::HeaderMap, routing::post};
    use sandcastle_core::webhook::{
        EVENT_HEADER, ISSUE_COMMENT, IssueComment, SIGNATURE_HEADER, verifies,
    };
    use sandcastle_local::fake_github::{BOT_LOGIN, ISSUE_REPO, Installation, router_with_app};

    let (sent, mut received) = tokio::sync::mpsc::unbounded_channel();
    let hook = axum::Router::new().route(
        "/github/webhook",
        post(move |headers: HeaderMap, body: Bytes| async move {
            sent.send((headers, body)).unwrap();
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let webhook_url = format!("http://{}/github/webhook", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, hook).await.unwrap() });

    let repos = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../demo/repos");
    let installation = Installation {
        webhook_url,
        webhook_secret: "the secret".into(),
        token: "the bot's token".into(),
    };
    let app = router_with_app(
        Repos::load(&repos).unwrap(),
        None,
        Some(installation),
        std::sync::Arc::new(sandcastle_core::clock::ManualClock::new(
            std::time::Duration::from_secs(1_800_000_000),
        )),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let github = HttpGitHub::new(&base);

    let id = github
        .comment("the bot's token", ISSUE_REPO, 1, "the reply")
        .await
        .unwrap();
    let (headers, body) = received.recv().await.unwrap();
    assert_eq!(headers[EVENT_HEADER], ISSUE_COMMENT);
    let signed = headers[SIGNATURE_HEADER].to_str().unwrap();
    assert!(verifies(b"the secret", &body, signed));
    let event: IssueComment = serde_json::from_slice(&body).unwrap();
    assert_eq!(event.action, "created");
    assert_eq!(event.repository.full_name, ISSUE_REPO);
    assert_eq!((event.issue.number, &event.issue.pull_request), (1, &None));
    assert_eq!(
        (event.comment.id, event.comment.body.as_str()),
        (id, "the reply")
    );
    assert_eq!(event.comment.user.login, BOT_LOGIN);
    assert_eq!(event.comment.user.kind, "Bot");
    assert_eq!(event.sender, event.comment.user);

    // the stand keeps the exact bytes sent, for a walk that sends them again
    let kept = reqwest::get(format!("{base}/_stand/deliveries/{id}"))
        .await
        .unwrap();
    assert_eq!(kept.bytes().await.unwrap(), body);
    let none = reqwest::get(format!("{base}/_stand/deliveries/1")).await;
    assert_eq!(none.unwrap().status(), 404);

    // any other token writes nothing
    let refused = github.comment("not a token", ISSUE_REPO, 1, "x").await;
    assert!(refused.unwrap_err().to_string().contains("401"));
}

/// The comment write pins the REST API version it was built against.
#[tokio::test]
async fn a_comment_write_pins_the_api_version() {
    use axum::{Json, http::HeaderMap, routing::post};
    use sandcastle_github::API_VERSION;

    let (sent, mut received) = tokio::sync::mpsc::unbounded_channel();
    let app = axum::Router::new().route(
        "/repos/demo/hello/issues/1/comments",
        post(move |headers: HeaderMap| async move {
            sent.send(headers).unwrap();
            Json(serde_json::json!({ "id": 7 }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let id = HttpGitHub::new(&base)
        .comment("t", "demo/hello", 1, "x")
        .await
        .unwrap();
    assert_eq!(id, 7);
    let headers = received.recv().await.unwrap();
    assert_eq!(headers["x-github-api-version"], API_VERSION);
    assert_eq!(headers["accept"], "application/vnd.github+json");
}

/// The bot's calls against the fake GitHub: each demo account's
/// permission, a reply posted and listed back as the bot's, the comments
/// read past one page, and a write refused while the stand's switch is on.
#[tokio::test]
async fn the_bot_reads_permissions_and_posts_and_lists_comments_on_the_fake() {
    use sandcastle_core::providers::IssueComments;
    use sandcastle_github::Bot;
    use sandcastle_local::fake_github::{
        BOT_LOGIN, ISSUE_REPO, ISSUE_REPO_PERMISSIONS, Installation, router_with_app,
    };

    const TOKEN: &str = "the bot's token";
    let repos = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../demo/repos");
    let installation = Installation {
        webhook_url: "http://127.0.0.1:9/github/webhook".into(),
        webhook_secret: "the secret".into(),
        token: TOKEN.into(),
    };
    let app = router_with_app(
        Repos::load(&repos).unwrap(),
        None,
        Some(installation),
        std::sync::Arc::new(sandcastle_core::clock::ManualClock::new(
            std::time::Duration::from_secs(1_800_000_000),
        )),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let bot = Bot {
        github: HttpGitHub::new(&base),
        token: TOKEN.into(),
        login: BOT_LOGIN.into(),
    };

    for (login, permission) in ISSUE_REPO_PERMISSIONS {
        assert_eq!(bot.permission(ISSUE_REPO, login).await.unwrap(), permission);
    }
    assert_eq!(bot.permission(ISSUE_REPO, BOT_LOGIN).await.unwrap(), "none");
    let error = format!(
        "{:#}",
        bot.permission(ISSUE_REPO, "nobody").await.unwrap_err()
    );
    assert!(error.contains("404") && !error.contains(TOKEN), "{error}");

    let id = bot.post(ISSUE_REPO, 2, "a reply").await.unwrap();
    let [reply] = bot
        .comments(ISSUE_REPO, 2)
        .await
        .unwrap()
        .try_into()
        .unwrap();
    assert_eq!((reply.id, reply.bot), (id, true));
    assert_eq!(
        (reply.login.as_str(), reply.body.as_str()),
        (BOT_LOGIN, "a reply")
    );

    for n in 0..104 {
        bot.post(ISSUE_REPO, 2, &format!("{n}")).await.unwrap();
    }
    let all = bot.comments(ISSUE_REPO, 2).await.unwrap();
    assert_eq!(all.len(), 105);
    assert_eq!(all[104].body, "103");

    let switch = |refused: &'static str| {
        let url = format!("{base}/_stand/comment-writes");
        async move {
            let form = [("refused", refused)];
            let answer = reqwest::Client::new().post(url).form(&form).send().await;
            assert_eq!(answer.unwrap().status(), 200);
        }
    };
    switch("true").await;
    let refused = bot.post(ISSUE_REPO, 2, "x").await.unwrap_err().to_string();
    assert!(refused.contains("503"), "{refused}");
    switch("false").await;
    bot.post(ISSUE_REPO, 2, "x").await.unwrap();
    assert_eq!(bot.comments(ISSUE_REPO, 2).await.unwrap().len(), 106);
}

#[tokio::test]
async fn the_stands_prs_resolve_to_their_heads_and_the_fork_is_told() {
    use sandcastle_core::providers::PullHead;
    let github = fake().await;
    let open = github.resolve("demo/hello", "pr-greeting").await.unwrap();
    let closed = github.resolve("demo/hello", "pr-closed").await.unwrap();
    let merged = github.resolve("demo/hello", "pr-merged").await.unwrap();
    let (open, closed, merged) = (open.unwrap(), closed.unwrap(), merged.unwrap());
    let pull = |n| github.pull_request("demo/hello", n);
    let same = |sha: String, branch: &str| {
        let branch = branch.into();
        Some(PullHead {
            sha,
            branch,
            fork: false,
        })
    };
    assert_eq!(pull(3).await.unwrap(), same(open, "pr-greeting"));
    // closed, still its last head
    assert_eq!(pull(4).await.unwrap(), same(closed, "pr-closed"));
    // merged, its last head too
    assert_eq!(pull(6).await.unwrap(), same(merged, "pr-merged"));
    // merged, its head branch deleted: its last head by SHA alone
    let gone = pull(11).await.unwrap().unwrap();
    assert_eq!((gone.branch.as_str(), gone.fork), ("pr-deleted", false));
    let by_name = github.resolve("demo/hello", "pr-deleted").await.unwrap();
    assert_eq!(by_name, None);
    let by_sha = github.resolve("demo/hello", &gone.sha).await.unwrap();
    assert_eq!(by_sha, Some(gone.sha));
    let fork = pull(5).await.unwrap().unwrap();
    assert!(fork.fork);
    assert_eq!(fork.branch, "patch-1");
    // the issues' numbers and a number of nothing: no PR
    for n in [1, 2, 99] {
        assert_eq!(pull(n).await.unwrap(), None, "{n}");
    }
}

/// A branch is found by its name only, a name of hex digits too: never a
/// commit's full SHA or a prefix of one, which `resolve` takes.
#[tokio::test]
async fn a_branch_is_found_by_its_name_alone_never_by_a_sha_or_its_prefix() {
    let dir = tempfile::tempdir().unwrap();
    for (branch, greeting) in [
        ("main", "hello from main"),
        ("decade12", "hello from decade12"),
    ] {
        let at = dir.path().join("demo/hello").join(branch);
        std::fs::create_dir_all(&at).unwrap();
        std::fs::write(at.join("greeting.txt"), greeting).unwrap();
    }
    let app = router(Repos::load(dir.path()).unwrap());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let github = HttpGitHub::new(&base);

    let main = github.resolve("demo/hello", "main").await.unwrap().unwrap();
    let hex = github.resolve("demo/hello", "decade12").await.unwrap();
    assert_eq!(
        github.branch("demo/hello", "main").await.unwrap(),
        Some(main.clone())
    );
    assert_eq!(github.branch("demo/hello", "decade12").await.unwrap(), hex);
    assert!(hex.is_some_and(|sha| sha != main));
    // a commit's full SHA and its prefixes resolve as commits, never as branches
    for sha in [&main[..], &main[..12], &main[..7]] {
        assert_eq!(
            github.resolve("demo/hello", sha).await.unwrap(),
            Some(main.clone())
        );
        assert_eq!(
            github.branch("demo/hello", sha).await.unwrap(),
            None,
            "{sha}"
        );
    }
    assert_eq!(github.branch("demo/hello", "nope").await.unwrap(), None);
    assert_eq!(github.branch("demo/nope", "main").await.unwrap(), None);
}
