//! The commands as REST answers them: their YAML, `status` and `wait`, and
//! each refusal on standard error.

use super::*;

#[tokio::test]
async fn the_commands_print_what_rest_answers_as_yaml() {
    let s = Stand::new().await;
    s.login().await;
    let create = s
        .cli(&[
            "create",
            "demo",
            "web=feature",
            "--request-id",
            "create-demo-1",
        ])
        .await;
    let handle = create.yaml();
    assert_eq!(
        (&handle["name"], &handle["seq"]),
        (&json!("demo"), &json!(1))
    );
    assert_eq!(s.h.receipt("create-demo-1")["surface"], "cli");
    let body = json!({"name": "demo", "overrides": {"web": "feature"}});
    let replayed = s
        .rest(None, "POST", "/stagings", Some("create-demo-1"), Some(body))
        .await;
    assert_eq!(replayed, (200, handle));
    s.h.run("demo", 1).await;

    let status = s.cli(&["status", "demo"]).await.yaml();
    assert_eq!(status, s.get("/stagings/demo").await);
    assert_eq!(status["status"], "ready");
    let wait = s.cli(&["wait", "demo"]).await.yaml();
    assert_eq!(
        wait,
        s.get("/stagings/demo/wait?seq=1&timeout_seconds=0").await
    );
    s.h.assert_services_live("demo", &wait).await;
    let logs = s.cli(&["logs", "demo"]).await.yaml();
    assert_eq!(logs, s.get("/stagings/demo/logs?seq=1").await);
    assert!(
        logs.to_string()
            .contains(&format!("{}/logs/demo/1/", s.url)),
        "{logs}"
    );
    let list = s.cli(&["list"]).await.yaml();
    assert_eq!(list, s.get("/stagings").await);
    assert_eq!(list["stagings"][0]["status"], "ready");

    let destroy = s
        .cli(&["destroy", "demo", "--request-id", "destroy-demo-1"])
        .await;
    let handle = destroy.yaml();
    assert_eq!(handle["seq"], 2);
    let replayed = s
        .rest(
            None,
            "DELETE",
            "/stagings/demo",
            Some("destroy-demo-1"),
            None,
        )
        .await;
    assert_eq!(replayed, (200, handle));
    s.h.run("demo", 2).await;

    // without --seq the latest (2), with it the seq named (1)
    let destroyed = s.cli(&["wait", "demo"]).await.yaml();
    assert_eq!(destroyed["status"], "destroyed");
    s.h.assert_staging_removed("demo");
    assert_eq!(
        destroyed,
        s.get("/stagings/demo/wait?seq=2&timeout_seconds=0").await
    );
    // seq 1 ended before seq 2: the instance refuses to wait for it
    let ended = s.rest(
        None,
        "GET",
        "/stagings/demo/wait?seq=1&timeout_seconds=0",
        None,
        None,
    );
    s.cli(&["wait", "demo", "--seq", "1"])
        .await
        .refused(&ended.await);
    let latest = s.cli(&["logs", "demo"]).await.yaml();
    assert_eq!(latest, s.get("/stagings/demo/logs?seq=2").await);
    let earlier = s.cli(&["logs", "demo", "--seq", "1"]).await.yaml();
    assert_eq!(earlier, logs);
    assert_ne!(earlier, latest);
}

#[tokio::test]
async fn status_and_wait_show_the_basis_of_a_staging_created_by_comment_and_null_without_one() {
    let s = Stand::new().await;
    s.login().await;
    let event = common::comment_event(1, "demo/hello", 1, "sandcastle create", s.h.now());
    assert_eq!(common::deliver_to(s.router.clone(), &event).await, 202);
    s.h.run("hello-1", 1).await;
    let status = s.cli(&["status", "hello-1"]).await.yaml();
    assert_eq!(status["basis"], "demo/hello#1");
    assert_eq!(status, s.get("/stagings/hello-1").await);
    let wait = s.cli(&["wait", "hello-1"]).await.yaml();
    assert_eq!(wait, status);

    s.cli(&["create", "plain"]).await.yaml();
    let status = s.cli(&["status", "plain"]).await.yaml();
    assert_eq!(status["basis"], Value::Null);
}

#[tokio::test]
async fn wait_exits_non_zero_at_the_timeout_on_failed_and_on_superseded() {
    let s = Stand::new().await;
    s.login().await;
    s.cli(&["create", "demo"]).await.yaml();
    // the clock moves only while the instance's wait sleeps on it
    let out =
        s.h.driven(s.cli(&["wait", "demo", "--timeout", "30s"]))
            .await;
    assert_eq!(out.code, 1, "{out:?}");
    let block: Value = serde_yaml::from_str(&out.stdout).unwrap();
    assert_eq!(
        (&block["seq"], &block["status"]),
        (&json!(1), &json!("converging"))
    );

    s.cli(&["create", "demo", "web=feature"]).await.yaml();
    let out = s.cli(&["wait", "demo", "--seq", "1"]).await;
    assert_eq!(out.code, 1, "{out:?}");
    let block: Value = serde_yaml::from_str(&out.stdout).unwrap();
    assert_eq!(
        block,
        s.get("/stagings/demo/wait?seq=1&timeout_seconds=0").await
    );
    assert_eq!(
        (&block["status"], &block["superseded_by"]),
        (&json!("superseded"), &json!(2))
    );

    *s.h.builder.fail.lock().unwrap() = Some("ERROR: failed to solve".into());
    s.cli(&["create", "bad"]).await.yaml();
    s.h.run("bad", 1).await;
    let out = s.cli(&["wait", "bad"]).await;
    assert_eq!(out.code, 1, "{out:?}");
    let block: Value = serde_yaml::from_str(&out.stdout).unwrap();
    assert_eq!(
        block,
        s.get("/stagings/bad/wait?seq=1&timeout_seconds=0").await
    );
    assert_eq!(block["status"], "failed");
    assert!(block["error"]["message"].is_string(), "{block}");
}

#[tokio::test]
async fn a_seq_whose_three_starts_were_lost_shows_failed_as_rest_does_and_an_update_runs_it_again()
{
    // each start's launcher and execution die before either records it
    let mut h = Harness::new();
    h.stop_after_launch(h.create("demo", json!({}))).await;
    h.lose_launch("demo");
    for _ in 0..2 {
        h.stop_after_launch(sandcastle_server::reconcile(&h.ops))
            .await;
        h.lose_launch("demo");
    }
    sandcastle_server::reconcile(&h.ops).await;
    let s = Stand::with(h).await;
    s.login().await;

    let status = s.cli(&["status", "demo"]).await.yaml();
    assert_eq!(status, s.get("/stagings/demo").await);
    assert_eq!(
        (&status["seq"], &status["status"]),
        (&json!(1), &json!("failed"))
    );
    assert_eq!(status["error"]["step"], "start");
    let message = status["error"]["message"].as_str().unwrap();
    assert!(
        message.starts_with("the execution of seq 1 crashed again and again: starts 1 to 3"),
        "{message}"
    );
    let out = s.cli(&["wait", "demo"]).await;
    assert_eq!(out.code, 1, "{out:?}");
    let wait: Value = serde_yaml::from_str(&out.stdout).unwrap();
    assert_eq!(
        wait,
        s.get("/stagings/demo/wait?seq=1&timeout_seconds=0").await
    );
    assert_eq!(wait["error"], status["error"]);
    let list = s.cli(&["list"]).await.yaml();
    assert_eq!(list, s.get("/stagings").await);
    let listed = &list["stagings"][0];
    assert_eq!(
        (&listed["seq"], &listed["status"]),
        (&json!(1), &json!("failed"))
    );
    let logs = s.cli(&["logs", "demo"]).await.yaml();
    assert_eq!(logs, s.get("/stagings/demo/logs?seq=1").await);
    let starts: Vec<String> = logs["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| match e["event"].as_str().unwrap() {
            "execution_started" => Some(format!("start {}", e["start"])),
            "lost_start" => Some(format!("lost {}", e["start"])),
            _ => None,
        })
        .collect();
    assert_eq!(
        starts,
        [
            "start 1", "lost 1", "start 2", "lost 2", "start 3", "lost 3"
        ]
    );

    let update = s.cli(&["create", "demo", "web=feature"]).await.yaml();
    assert_eq!(update["seq"], 2);
    let result = s.h.run("demo", 2).await;
    assert_eq!(
        result.status,
        sandcastle_core::staging::Status::Ready,
        "{:?}",
        result.error
    );
}

#[tokio::test]
async fn each_refusal_prints_its_rest_code_and_message_on_standard_error() {
    let s = Stand::new().await;
    s.login().await;
    let create = |body: Value| s.rest(None, "POST", "/stagings", None, Some(body));
    s.cli(&["create", "Bad"])
        .await
        .refused(&create(json!({"name": "Bad"})).await);
    let unknown = create(json!({"name": "demo", "overrides": {"nope": "main"}})).await;
    s.cli(&["create", "demo", "nope=main"])
        .await
        .refused(&unknown);

    let first = s.cli(&["create", "demo", "--request-id", "k-1"]).await;
    let again = s.cli(&["create", "demo", "--request-id", "k-1"]).await;
    assert_eq!(again.yaml(), first.yaml());
    assert_eq!(s.get("/stagings/demo").await["seq"], 1);
    let reused = s
        .rest(None, "DELETE", "/stagings/demo", Some("k-1"), None)
        .await;
    s.cli(&["destroy", "demo", "--request-id", "k-1"])
        .await
        .refused(&reused);

    for name in ["second", "third"] {
        s.cli(&["create", name]).await.yaml();
    }
    s.cli(&["create", "fourth"])
        .await
        .refused(&create(json!({"name": "fourth"})).await);
    let missing = s.rest(None, "GET", "/stagings/nosuch", None, None).await;
    s.cli(&["status", "nosuch"]).await.refused(&missing);
    let bogus = s.rest(Some("bogus"), "GET", "/stagings", None, None).await;
    s.cli_with(&[("SANDCASTLE_TOKEN", "bogus")], "", &["list"])
        .await
        .refused(&bogus);
    // a dot segment would change the route: refused as REST refuses a name
    // that starts with `.`, before anything is sent
    let dotted = s.rest(None, "GET", "/stagings/.x", None, None).await;
    s.cli(&["status", ".x"]).await.refused(&dotted);
    for dot in [".", ".."] {
        let message = dotted.1["message"].as_str().unwrap().replace(".x", dot);
        let rest = (400, json!({"code": "invalid_path", "message": message}));
        for args in [
            &["status", dot][..],
            &["destroy", dot],
            &["wait", dot, "--seq", "1"],
            &["logs", dot],
        ] {
            s.cli(args).await.refused(&rest);
        }
    }
    // demo-agent is no approver
    let approve = s
        .rest(None, "POST", "/approvals/0123456789abcdef", None, None)
        .await;
    s.cli(&["approve", "0123456789abcdef"])
        .await
        .refused(&approve);
    for (rest, code) in [
        (&approve, "not_approver"),
        (&dotted, "invalid_path"),
        (&unknown, "unknown_service"),
        (&reused, "request_id_reused"),
        (&missing, "not_found"),
        (&bogus, "unauthorized"),
    ] {
        assert_eq!(rest.1["code"], code);
    }
}
