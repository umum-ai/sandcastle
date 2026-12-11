//! A PR ref as a staging's ref, the token and instance the CLI picks, and
//! the guards that keep a credential from any host but the instance.

use super::*;

#[tokio::test]
async fn a_pr_ref_deploys_its_head_updates_to_its_moved_head_and_a_fork_or_no_pr_is_refused() {
    let s = Stand::new().await;
    s.login().await;
    let github = &s.h.github;
    let head = |branch: &str| {
        let sha = common::sha(branch);
        github.set_branch("demo/hello", branch, &sha);
        github.set_pull("demo/hello", 3, &sha, false);
        sha
    };
    github.set_pull("demo/hello", 5, &common::sha("fork-head"), true);
    // past u64 no PR's number, even where a branch has that very name
    let past_u64 = ["#99999999999999999999", "#18446744073709551616"];
    for name in past_u64 {
        github.set_branch("demo/hello", name, &common::sha(name));
    }
    let first = head("pr-3");

    assert_eq!(
        s.cli(&["create", "demo", "hello=#3"]).await.yaml()["seq"],
        1
    );
    s.h.run("demo", 1).await;
    let status = s.cli(&["status", "demo"]).await.yaml();
    assert_eq!(status["status"], "ready");
    let pinned = |sha: &str| json!({"requested": "#3", "sha": sha});
    assert_eq!(status["composition"]["hello"], pinned(&first));
    assert_eq!(s.cli(&["wait", "demo"]).await.yaml(), status);
    let list = s.cli(&["list"]).await.yaml();
    assert_eq!(list["stagings"][0]["composition"], status["composition"]);
    let fetched = ("demo/hello".to_owned(), first);
    assert!(s.h.github.fetches.lock().unwrap().contains(&fetched));
    assert!(
        s.h.builder
            .greetings()
            .contains(&"hello from pr-3\n".to_owned())
    );

    // refused: nothing created, the staging's seq and composition kept,
    // nothing started; its request id again answers the same refusal
    let starts = s.h.executor.starts();
    let create = |name: &str, pr: &str| {
        let body = json!({"name": name, "overrides": {"hello": pr}});
        s.rest(None, "POST", "/stagings", None, Some(body))
    };
    // 1 is the number of an issue of demo/hello: no PR
    for (pr, code) in [
        ("#5", "fork_pr"),
        ("#99", "unresolved_ref"),
        ("#1", "unresolved_ref"),
        (past_u64[0], "unresolved_ref"),
        (past_u64[1], "unresolved_ref"),
    ] {
        for name in ["fresh", "demo"] {
            let rest = create(name, pr).await;
            assert_eq!((rest.0, rest.1["code"].as_str()), (422, Some(code)));
            let arg = format!("hello={pr}");
            let key = format!("{name}-{}", &pr[1..]);
            for _ in 0..2 {
                let args = ["create", name, &arg, "--request-id", &key];
                s.cli(&args).await.refused(&rest);
            }
        }
    }
    assert_eq!(s.h.executor.starts(), starts);
    assert!(
        s.cli(&["status", "fresh"])
            .await
            .stderr
            .starts_with("not_found: ")
    );
    assert_eq!(s.cli(&["status", "demo"]).await.yaml(), status);
    assert_eq!(s.cli(&["list"]).await.yaml(), list);
    for pr in ["#99", past_u64[0], past_u64[1]] {
        let said = create("xx", pr).await.1["message"].clone();
        assert_eq!(said, format!("{pr} is no pull request of demo/hello"));
    }
    let message = create("xx", "#5").await.1["message"].clone();
    assert!(
        message
            .as_str()
            .unwrap()
            .contains("fork PRs are not deployed"),
        "{message}"
    );

    // a push to the PR's head: the same #3 deploys it as the next seq
    let moved = head("pr-3-pushed");
    assert_eq!(
        s.cli(&["create", "demo", "hello=#3"]).await.yaml()["seq"],
        2
    );
    s.h.run("demo", 2).await;
    let status = s.cli(&["status", "demo"]).await.yaml();
    assert_eq!(
        (&status["seq"], &status["status"]),
        (&json!(2), &json!("ready"))
    );
    assert_eq!(status["composition"]["hello"], pinned(&moved));
    let fetched = ("demo/hello".to_owned(), moved);
    assert!(s.h.github.fetches.lock().unwrap().contains(&fetched));
    assert!(
        s.h.builder
            .greetings()
            .contains(&"hello from pr-3-pushed\n".to_owned())
    );
}

#[tokio::test]
async fn sandcastle_token_overrides_the_stored_one_and_the_instance_is_the_flag_then_the_variable()
{
    let s = Stand::new().await;
    let out = s.cli(&["list"]).await;
    out.says(&format!(
        "no token for {}: run `sandcastle login --url {}`",
        s.url, s.url
    ));
    // through the stand's wrappers, the login they hand it
    let stand = [("SANDCASTLE_LOGIN", "/stand/agent-login")];
    let out = s.cli_with(&stand, "", &["list"]).await;
    out.says(&format!(
        "no token for {}: run `/stand/agent-login` (or set SANDCASTLE_TOKEN)",
        s.url
    ));
    let token = s.token().await;
    let out = s
        .cli_with(&[("SANDCASTLE_TOKEN", &token)], "", &["list"])
        .await;
    assert_eq!(out.yaml(), json!({"stagings": []}));
    s.login().await;
    let bogus = s.rest(Some("bogus"), "GET", "/stagings", None, None).await;
    // a stored token is there, and the variable's is the one sent
    s.cli_with(&[("SANDCASTLE_TOKEN", "bogus")], "", &["list"])
        .await
        .refused(&bogus);

    let unreachable = [("SANDCASTLE_URL", "http://127.0.0.1:1")];
    let out = s
        .cli_with(&unreachable, "", &["list", "--url", &s.url])
        .await;
    assert_eq!(out.yaml(), json!({"stagings": []}));
    let out = s
        .cli_with(
            &[unreachable[0], ("SANDCASTLE_TOKEN", &token)],
            "",
            &["list"],
        )
        .await;
    out.says("cannot reach the instance at http://127.0.0.1:1: ");
    let out = s.cli_with(&[("SANDCASTLE_URL", "")], "", &["list"]).await;
    out.says("no instance: give --url <instance URL> or set SANDCASTLE_URL");
}

#[tokio::test]
async fn no_credential_goes_to_a_plain_http_host_off_loopback_or_through_a_redirect() {
    let s = Stand::new().await;
    let token = s.token().await;
    for args in [&["list"][..], &["login", "--github-token"]] {
        let off = [
            ("SANDCASTLE_URL", "http://sandcastle.test:8080"),
            ("SANDCASTLE_TOKEN", &token),
        ];
        let out = s.cli_with(&off, ALLOWED, args).await;
        out.says("refusing the instance URL http://sandcastle.test:8080: plain http carries tokens only to a loopback address");
    }

    // an instance that redirects everything to another host, which records what reaches it
    let reached = Arc::new(Mutex::new(Vec::new()));
    let (elsewhere, other) = listen().await;
    let record = reached.clone();
    serve(
        elsewhere,
        Router::new().fallback(move |request: axum::extract::Request| {
            record.lock().unwrap().push(request.uri().to_string());
            async { "taken" }
        }),
    );
    let (listener, redirecting) = listen().await;
    let to = format!("{other}/stolen");
    serve(
        listener,
        Router::new().fallback(move || {
            let to = to.clone();
            async move { axum::response::Redirect::temporary(&to) }
        }),
    );
    let at = [
        ("SANDCASTLE_URL", redirecting.as_str()),
        ("SANDCASTLE_TOKEN", token.as_str()),
    ];
    for args in [
        &["list"][..],
        &["status", "demo"],
        &["login", "--github-token"],
    ] {
        let out = s.cli_with(&at, ALLOWED, args).await;
        out.says(&format!(
            "answered 307 Temporary Redirect, redirecting to {other}/stolen: not followed"
        ));
        assert!(!out.stderr.contains(&token) && !out.stderr.contains(ALLOWED));
    }
    assert!(
        reached.lock().unwrap().is_empty(),
        "{:?}",
        reached.lock().unwrap()
    );
    assert_eq!(s.stored(), [] as [std::path::PathBuf; 0]);
}
