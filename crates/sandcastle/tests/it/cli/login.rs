//! `login`, by token exchange and by the browser flow: the tokens kept per
//! instance URL, the CLI's mark on every request, and the renewal of an
//! expired access token.

use super::*;

const OUTSIDER: &str = "gho_outsider_secret";
/// A signing key of a second instance.
const OTHER_KEY: &[u8] = b"a second instance's signing key!";

#[tokio::test]
async fn login_by_github_token_keeps_one_owner_only_token_per_instance_url_under_its_prefix() {
    let h = Harness::new();
    let (listener, origin) = listen().await;
    let (a, b) = (format!("{origin}/a"), format!("{origin}/b"));
    let both = Router::new()
        .nest("/a", instance(&h, &a, KEY))
        .nest("/b", instance(&h, &b, OTHER_KEY));
    serve(listener, both);
    let parent = tempfile::tempdir().unwrap();
    let dir = parent.path().join("tokens");
    let vars = || BTreeMap::from([(TOKEN_DIR.to_string(), dir.display().to_string())]);
    for url in [&a, &b] {
        let out = cli(
            &h,
            vars(),
            &format!("{ALLOWED}\n"),
            &["login", "--github-token", "--url", url],
        )
        .await;
        assert_eq!(
            (out.code, out.stdout.as_str()),
            (0, format!("logged in to {url}\n").as_str()),
            "{out:?}"
        );
        assert_eq!(out.stderr, "");
    }
    assert_eq!(
        std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    let files = stored(&dir);
    assert_eq!(files.len(), 2, "{files:?}");
    let mut tokens = BTreeMap::new();
    for file in &files {
        assert_eq!(
            std::fs::metadata(file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let text = std::fs::read_to_string(file).unwrap();
        assert!(!text.contains(ALLOWED), "{text}");
        let stored: Value = serde_json::from_str(&text).unwrap();
        assert!(stored.get("refresh_token").is_none(), "{stored}");
        tokens.insert(stored["url"].as_str().unwrap().to_owned(), stored);
    }
    assert_eq!(tokens.keys().collect::<Vec<_>>(), [&a, &b]);
    // each prefix is its own instance: one's token is refused at the other
    let refused = http()
        .get(format!("{b}/v1/stagings"))
        .bearer_auth(tokens[&a]["access_token"].as_str().unwrap())
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), 401);
    for url in [&a, &b] {
        let out = cli(&h, vars(), "", &["list", "--url", url]).await;
        assert_eq!(out.yaml(), json!({"stagings": []}));
    }
    assert!(
        h.said().iter().all(|l| !l.contains(ALLOWED)),
        "{:?}",
        h.said()
    );
}

#[tokio::test]
async fn login_by_github_token_outside_allow_ends_with_the_oauth_error_and_stores_nothing() {
    let s = Stand::new().await;
    let out = s
        .cli_with(&[], OUTSIDER, &["login", "--github-token"])
        .await;
    assert_eq!(out.code, 1, "{out:?}");
    assert_eq!(
        out.stderr,
        "invalid_request: the subject_token names no account allowed on this instance\n"
    );
    assert_eq!(out.stdout, "");
    let out = s.cli_with(&[], " \n", &["login", "--github-token"]).await;
    out.says("no GitHub token on standard input");
    assert_eq!(s.stored(), [] as [std::path::PathBuf; 0]);
    for line in s.h.said() {
        assert!(!line.contains(OUTSIDER), "{line}");
    }
}

/// The CLI marks each request it sends, its token exchange as its REST calls.
#[tokio::test]
async fn every_request_of_the_cli_carries_its_mark() {
    let h = Harness::new();
    let (listener, url) = listen().await;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    let router = instance(&h, &url, KEY).layer(axum::middleware::from_fn(
        move |request: axum::extract::Request, next: axum::middleware::Next| {
            let mark = request.headers().get("sandcastle-surface").cloned();
            let path = request.uri().path().to_owned();
            record.lock().unwrap().push((path, mark));
            next.run(request)
        },
    ));
    serve(listener, router);
    let tokens = tempfile::tempdir().unwrap();
    let vars = BTreeMap::from([
        ("SANDCASTLE_URL".to_string(), url),
        (TOKEN_DIR.to_string(), tokens.path().display().to_string()),
    ]);
    let login = cli(&h, vars.clone(), ALLOWED, &["login", "--github-token"]).await;
    assert_eq!(login.code, 0, "{login:?}");
    assert_eq!(cli(&h, vars, "", &["list"]).await.code, 0);
    let mark = Some(axum::http::HeaderValue::from_static("cli"));
    assert_eq!(
        *seen.lock().unwrap(),
        [
            ("/oauth/token".to_owned(), mark.clone()),
            ("/v1/stagings".to_owned(), mark)
        ]
    );
}

#[tokio::test]
async fn the_browser_login_stores_the_access_and_refresh_tokens_and_the_commands_work() {
    let s = Stand::new().await;
    let (out, mut secrets, _) = browser_login(&s, How::Approve("demo-agent")).await;
    assert_eq!(out.code, 0, "{out:?}");
    assert!(
        out.stdout.ends_with(&format!("logged in to {}\n", s.url)),
        "{out:?}"
    );
    let file = s.file();
    assert_eq!(file["url"], s.url.as_str());
    assert_eq!(file["expires_at"], s.h.now().as_secs() + 3600);
    secrets.push(file["refresh_token"].as_str().unwrap().to_owned());
    no_leak(&s, &out, &secrets);
    assert_eq!(s.cli(&["list"]).await.yaml(), json!({"stagings": []}));
}

#[tokio::test]
async fn a_browser_login_refused_ends_with_the_oauth_error_and_stores_nothing() {
    for (how, said) in [
        (
            How::Approve("outsider"),
            "access_denied: the GitHub account is not allowed on this instance\n",
        ),
        (
            How::Decline,
            "access_denied: the authorization was declined\n",
        ),
        (
            How::GitHubFails,
            "temporarily_unavailable: GitHub did not tell the account\n",
        ),
        (
            How::GitHubSilent("/login/oauth/access_token"),
            "temporarily_unavailable: GitHub did not tell the account\n",
        ),
        (
            How::GitHubSilent("/user"),
            "temporarily_unavailable: GitHub did not tell the account\n",
        ),
    ] {
        let s = if matches!(how, How::GitHubFails | How::GitHubSilent(_)) {
            Stand::on_fake().await
        } else {
            Stand::new().await
        };
        let (out, secrets, page) = browser_login(&s, how).await;
        assert_eq!((out.code, out.stderr.as_str()), (1, said), "{out:?}");
        // the browser's page says what the command printed
        assert_eq!(page, format!("Sandcastle: the login failed: {said}"));
        assert_eq!(s.stored(), [] as [std::path::PathBuf; 0]);
        if !secrets.is_empty() {
            no_leak(&s, &out, &secrets);
        }
    }
}

#[tokio::test]
async fn an_expired_access_token_is_renewed_with_the_rotated_refresh_token() {
    let s = Stand::new().await;
    let (out, _, _) = browser_login(&s, How::Approve("demo-agent")).await;
    assert_eq!(out.code, 0, "{out:?}");
    let mut refresh = s.file()["refresh_token"].clone();
    for _ in 0..2 {
        s.h.advance(3600);
        assert_eq!(s.cli(&["list"]).await.yaml(), json!({"stagings": []}));
        let file = s.file();
        assert_ne!(file["refresh_token"], refresh);
        assert_eq!(file["expires_at"], s.h.now().as_secs() + 3600);
        refresh = file["refresh_token"].clone();
    }
    // a refresh token the instance refuses
    s.h.advance(3600);
    let mut file = s.file();
    file["refresh_token"] = json!("not-a-refresh-token");
    s.write_file(&file);
    let out = s.cli(&["list"]).await;
    out.says("could not be renewed (invalid_grant: ");
    out.says(&format!("run `sandcastle login --url {}` again", s.url));
    // none at all, as after a login by token exchange
    file.as_object_mut().unwrap().remove("refresh_token");
    s.write_file(&file);
    let out = s.cli(&["list"]).await;
    out.says(&format!(
        "the stored token for {} has expired: run `sandcastle login --url {}` again",
        s.url, s.url
    ));
}

/// A token of the exchange has no refresh token: it is used up to the last
/// second the instance accepts it, then the CLI says to log in.
#[tokio::test]
async fn a_token_of_the_exchange_works_until_its_expiry() {
    let s = Stand::new().await;
    s.login().await;
    s.h.advance(3599);
    assert_eq!(s.cli(&["list"]).await.yaml(), json!({"stagings": []}));
    s.h.advance(1);
    s.cli(&["list"]).await.says(&format!(
        "the stored token for {} has expired: run `sandcastle login --url {}` again",
        s.url, s.url
    ));
}
