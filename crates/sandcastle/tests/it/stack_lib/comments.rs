//! The comment command, the issue pages and the webhook the stand prints.

use super::*;

/// stack-up prints where the two demo issues' pages are, serve's webhook
/// endpoint, Sandcastle's bot account and the comment script; the header
/// says how to post and edit a comment with it.
#[test]
fn stack_env_prints_the_issue_pages_the_webhook_the_bot_and_the_comment_command() {
    use sandcastle_local::fake_github::{BOT_LOGIN, ISSUE_REPO, ISSUES};
    let s = Stand::with(4242, "http://127.0.0.1:4343");
    assert_eq!(ISSUE_REPO, "demo/hello");
    assert_eq!(ISSUES.map(|(n, _)| n), [1, 2, 7, 8]);
    assert_eq!(
        evaluated(&s, "SANDCASTLE_ISSUE_PAGE"),
        "http://127.0.0.1:4343/demo/hello/issues/1"
    );
    assert_eq!(
        evaluated(&s, "SANDCASTLE_OTHER_ISSUE_PAGE"),
        "http://127.0.0.1:4343/demo/hello/issues/2"
    );
    assert_eq!(
        evaluated(&s, "SANDCASTLE_PR_PAGE"),
        "http://127.0.0.1:4343/demo/hello/pull/3"
    );
    assert_eq!(
        evaluated(&s, "SANDCASTLE_WEBHOOK_URL"),
        format!("http://127.0.0.1:4242{}", sandcastle_server::WEBHOOK_PATH)
    );
    assert_eq!(evaluated(&s, "SANDCASTLE_BOT"), BOT_LOGIN);
    let command = evaluated(&s, "SANDCASTLE_COMMENT");
    assert!(command.ends_with("/comment"), "{command}");
    // one example to copy as printed, on a fresh start and a restore alike
    // (both print stack.env), and safe to eval
    assert_eq!(
        printed(&s, "SANDCASTLE_POST_COMMENT"),
        format!("'{command} demo-agent 1 \"sandcastle list\"'")
    );
    assert_eq!(
        evaluated(&s, "SANDCASTLE_POST_COMMENT"),
        format!("{command} demo-agent 1 \"sandcastle list\"")
    );
    // stack-up picks serve's port before the fake GitHub, which delivers to it
    s.bin(r#"echo "listening on ${*: -1}"; exec sleep 60"#);
    let (code, port, err) = s.up("serve_fresh http://gh reg:5000 4545");
    assert_eq!((code, port.as_str()), (0, "4545"), "{err}");
    let settings = std::fs::read_to_string(s.dir().join("settings.yaml")).unwrap();
    assert!(
        settings.contains("public_url: \"http://127.0.0.1:4545\""),
        "{settings}"
    );
    let up = std::fs::read_to_string(format!("{ROOT}/scripts/stack-up.sh")).unwrap();
    for line in [
        "#   SANDCASTLE_ISSUE_PAGE, SANDCASTLE_OTHER_ISSUE_PAGE (the pages of the two",
        "#     \"$SANDCASTLE_COMMENT\" demo-agent 1 'sandcastle list'",
        "#     \"$SANDCASTLE_COMMENT\" demo-agent edit <comment-id> 'sandcastle status'",
        "#   SANDCASTLE_WEBHOOK_URL (serve's GitHub webhook endpoint,",
    ] {
        assert!(up.contains(line), "{line}");
    }
}

/// The printed comment command, run as copied, posts and edits comments on
/// the demo issues through the fake GitHub as each account, a demo bot's
/// included (Sandcastle's own has no token but installation tokens), and the
/// issue's page posts one too; the fake GitHub delivers
/// each as an `issue_comment` event in GitHub's shape, signed over the
/// exact bytes sent with the stand's webhook secret, to its webhook URL.
#[tokio::test(flavor = "multi_thread")]
async fn the_printed_comment_command_posts_and_edits_comments_that_are_delivered_signed() {
    use axum::{body::Bytes, http::HeaderMap, routing::post};
    use sandcastle_local::fake_github::{Installation, Repos, router_with_app};

    // the receiver, in serve's place
    let (sent, delivered) = tokio::sync::mpsc::unbounded_channel::<(HeaderMap, Bytes)>();
    let receiver = axum::Router::new().route(
        "/github/webhook",
        post(move |headers: HeaderMap, body: Bytes| async move {
            sent.send((headers, body)).unwrap();
            axum::http::StatusCode::NO_CONTENT
        }),
    );
    let serve = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let serve_port = serve.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(serve, receiver).await.unwrap() });
    let github = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let github_url = format!("http://{}", github.local_addr().unwrap());

    let s = Stand::with(serve_port, &github_url);
    assert_eq!(s.lib("app_secret").0, 0);
    let read = |name: &str| std::fs::read_to_string(s.dir().join("data").join(name)).unwrap();
    let secret = read("github-webhook-secret");
    let repos = Repos::load(&std::path::Path::new(ROOT).join("demo/repos")).unwrap();
    let installation = Installation {
        webhook_url: evaluated(&s, "SANDCASTLE_WEBHOOK_URL"),
        webhook_secret: secret.clone(),
        app_id: read("github-app-id").trim().into(),
        public_key: sandcastle_local::secrets::app_key_pair().unwrap().1,
        token_lifetime: sandcastle_local::fake_github::TOKEN_LIFETIME,
    };
    let fake = router_with_app(
        repos,
        None,
        Some(installation),
        std::sync::Arc::new(sandcastle_core::clock::ManualClock::new(
            std::time::Duration::from_hours(500_000),
        )),
    );
    tokio::spawn(async move { axum::serve(github, fake).await.unwrap() });

    let mut c = Comments {
        command: evaluated(&s, "SANDCASTLE_COMMENT"),
        secret,
        delivered,
    };
    let id = comments_are_created_edited_and_by_the_bot(&mut c).await;
    the_printed_example_and_a_pull_request_take_comments(&s, &mut c, &github_url).await;
    comments_are_refused(&c, id).await;
    the_issue_page_posts_and_shows_comments(&s, &mut c, &github_url, id).await;
}

/// The printed comment command, and the receiver of the webhook deliveries.
struct Comments {
    command: String,
    secret: String,
    delivered: tokio::sync::mpsc::UnboundedReceiver<(axum::http::HeaderMap, axum::body::Bytes)>,
}

impl Comments {
    /// Runs the command with `args`: its code, standard output and error.
    async fn comment(&self, args: &str) -> (Option<i32>, String, String) {
        let line = format!("{} {args}", self.command);
        let out = tokio::task::spawn_blocking(move || {
            Command::new("sh")
                .args(["-c", &line])
                .current_dir("/")
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .output()
                .unwrap()
        })
        .await
        .unwrap();
        let stdout = String::from_utf8(out.stdout).unwrap();
        (
            out.status.code(),
            stdout,
            String::from_utf8(out.stderr).unwrap(),
        )
    }

    /// The next delivery, its headers checked and its signature verified.
    async fn next(&mut self) -> serde_json::Value {
        let (headers, body) = self.delivered.recv().await.unwrap();
        let header = |name: &str| headers[name].to_str().unwrap().to_owned();
        assert_eq!(header("x-github-event"), "issue_comment");
        assert_eq!(header("content-type"), "application/json");
        assert_eq!(header("x-github-delivery").len(), 36);
        let signed = header("x-hub-signature-256");
        assert!(sandcastle_core::webhook::verifies(
            self.secret.as_bytes(),
            &body,
            &signed
        ));
        serde_json::from_slice(&body).unwrap()
    }
}

/// A comment created, edited, and one by the bot: the deliveries; the id of
/// the first comment.
async fn comments_are_created_edited_and_by_the_bot(c: &mut Comments) -> u64 {
    use serde_json::Value;

    let (code, out, err) = c.comment("demo-agent 1 'sandcastle list \"quoted\"'").await;
    assert_eq!(code, Some(0), "{err}");
    let created: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(created["body"], "sandcastle list \"quoted\"");
    assert_eq!(created["user"]["login"], "demo-agent");
    assert_eq!(created["user"]["type"], "User");
    let id = created["id"].as_u64().unwrap();
    let event = c.next().await;
    assert_eq!(event["action"], "created");
    assert_eq!(event["comment"], created);
    assert_eq!(event["sender"]["login"], "demo-agent");
    assert_eq!(event["issue"]["number"], 1);
    assert!(event["issue"].get("pull_request").is_none(), "{event}");
    assert_eq!(event["repository"]["full_name"], "demo/hello");
    assert_eq!(event["repository"]["name"], "hello");
    assert_eq!(event["repository"]["owner"]["login"], "demo");
    assert!(event["installation"]["id"].is_u64(), "{event}");

    let (code, out, err) = c
        .comment(&format!("demo-agent edit {id} 'sandcastle status'"))
        .await;
    assert_eq!(code, Some(0), "{err}");
    let edited: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        (edited["id"].as_u64(), edited["body"].as_str()),
        (Some(id), Some("sandcastle status"))
    );
    let event = c.next().await;
    assert_eq!(event["action"], "edited");
    assert_eq!(
        event["changes"]["body"]["from"],
        "sandcastle list \"quoted\""
    );
    assert_eq!(event["comment"]["body"], "sandcastle status");

    let (code, out, err) = c.comment("'demo-bot[bot]' 2 'a reply'").await;
    assert_eq!(code, Some(0), "{err}");
    let bot: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(bot["user"]["login"], "demo-bot[bot]");
    assert_eq!(bot["user"]["type"], "Bot");
    let event = c.next().await;
    assert_eq!(event["sender"]["type"], "Bot");
    assert_eq!(event["issue"]["number"], 2);
    assert!(bot["id"].as_u64().unwrap() > id);
    id
}

/// The printed example, run as copied, and a pull request's number.
async fn the_printed_example_and_a_pull_request_take_comments(
    s: &Stand,
    c: &mut Comments,
    github_url: &str,
) {
    use serde_json::Value;

    // the printed example, run as copied
    let example = evaluated(s, "SANDCASTLE_POST_COMMENT");
    let example = example.strip_prefix(&c.command).unwrap().to_owned();
    let (code, out, err) = c.comment(&example).await;
    assert_eq!(code, Some(0), "{err}");
    let posted: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(posted["body"], "sandcastle list");
    assert_eq!(posted["user"]["login"], "demo-agent");
    assert_eq!(c.next().await["issue"]["number"], 1);

    // a pull request's number takes a comment too, delivered as GitHub does
    let (code, out, err) = c.comment("demo-agent 3 'sandcastle list'").await;
    assert_eq!(code, Some(0), "{err}");
    let on_pr: Value = serde_json::from_str(&out).unwrap();
    assert!(
        on_pr["html_url"].as_str().unwrap().contains("/pull/3#"),
        "{on_pr}"
    );
    let event = c.next().await;
    assert_eq!(event["issue"]["number"], 3);
    assert_eq!(
        event["issue"]["pull_request"]["html_url"],
        format!("{github_url}/demo/hello/pull/3")
    );
    assert!(
        event["issue"]["pull_request"]["merged_at"].is_null(),
        "{event}"
    );
}

/// Refusals: another's comment, an account the stand has not, a number of
/// neither.
async fn comments_are_refused(c: &Comments, id: u64) {
    let (code, _, err) = c
        .comment(&format!("demo-reader edit {id} 'sandcastle list'"))
        .await;
    assert_eq!(code, Some(1), "{err}");
    assert!(err.contains("403"), "{err}");
    assert_eq!(c.comment("someone 1 'sandcastle list'").await.0, Some(2));
    let (code, _, err) = c.comment("demo-agent 99 'sandcastle list'").await;
    assert_eq!(code, Some(1), "{err}");
    assert!(err.contains("404"), "{err}");
}

/// The issue's page: its comments, and its form posting one as a demo account.
async fn the_issue_page_posts_and_shows_comments(
    s: &Stand,
    c: &mut Comments,
    github_url: &str,
    id: u64,
) {
    let page_url = evaluated(s, "SANDCASTLE_ISSUE_PAGE");
    let browser = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let posted = browser
        .post(&page_url)
        .form(&[("login", "demo-outsider"), ("body", "sandcastle list")])
        .send()
        .await
        .unwrap();
    assert_eq!(posted.status(), 303);
    let long = "x".repeat(sandcastle_local::fake_github::MAX_COMMENT_CHARS + 1);
    let refused = browser
        .post(&page_url)
        .form(&[("login", "demo-agent"), ("body", long.as_str())])
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), 422);
    // the API refuses a body over GitHub's limit too, created or edited:
    // nothing stored (the page below shows none)
    let api = format!("{github_url}/repos/demo/hello/issues");
    for (method, url) in [
        (reqwest::Method::POST, format!("{api}/1/comments")),
        (reqwest::Method::PATCH, format!("{api}/comments/{id}")),
    ] {
        let refused = browser
            .request(method, url)
            .bearer_auth(sandcastle_local::fake_github::USERS[0].1)
            .json(&serde_json::json!({"body": long}))
            .send()
            .await
            .unwrap();
        assert_eq!(refused.status(), 422);
    }
    let event = c.next().await;
    assert_eq!(event["action"], "created");
    assert_eq!(event["comment"]["user"]["login"], "demo-outsider");
    let page = browser.get(&page_url).send().await.unwrap();
    assert_eq!(page.status(), 200);
    let page = page.text().await.unwrap();
    for shown in [
        "sandcastle status",
        "demo-outsider",
        "demo-reader",
        &id.to_string(),
    ] {
        assert!(page.contains(shown), "{shown}: {page}");
    }
    assert!(!page.contains(&long[..100]), "a long body is stored");
    assert!(
        !page.contains("a reply"),
        "issue 2's comment on issue 1's page"
    );
}
