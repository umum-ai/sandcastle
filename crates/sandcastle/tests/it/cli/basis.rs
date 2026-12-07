//! `create` and `destroy` with `--basis`: the name from the basis, a first
//! `svc=ref` with no name taken as an override, the PR's branches, `basis`
//! in `status` and `list`, a comment of its own per command, and each
//! refusal on standard error with no comment.

use super::*;

const REPO: &str = "demo/hello";

/// A stand whose GitHub double has issue #1, PR #3 from `pr-greeting`
/// (which `demo/web` and `demo/infra` have too) and PR #5 from a fork.
async fn stand() -> Stand {
    let h = Harness::new();
    for repo in ["hello", "web", "infra"] {
        let at = common::sha(&format!("{repo}-pr"));
        h.github
            .set_branch(&format!("demo/{repo}"), "pr-greeting", &at);
    }
    let head = (common::sha("hello-pr"), false, "open", "pr-greeting".into());
    h.github
        .pulls
        .lock()
        .unwrap()
        .insert((REPO.into(), 3), head);
    h.github.set_pull(REPO, 5, &common::sha("fork-head"), true);
    h.github.issues.lock().unwrap().insert((REPO.into(), 1));
    let s = Stand::with(h).await;
    s.login().await;
    s
}

#[tokio::test]
async fn create_and_destroy_with_a_basis_name_compose_and_comment_on_it() {
    let s = stand().await;
    let created = s.cli(&["create", "--basis", "demo/hello#3"]).await.yaml();
    assert_eq!(
        (&created["name"], &created["seq"]),
        (&json!("hello-3"), &json!(1))
    );
    let status = s.cli(&["status", "hello-3"]).await.yaml();
    assert_eq!(status["basis"], "demo/hello#3");
    let pr = |repo: &str| common::sha(&format!("{repo}-pr"));
    assert_eq!(status["composition"]["hello"]["sha"], pr("hello"));
    assert_eq!(status["composition"]["web"]["requested"], "pr-greeting");

    // no name: the first svc=ref is an override, not a name
    let update = s
        .cli(&["create", "--basis", "demo/hello#3", "web=main"])
        .await;
    let update = update.yaml();
    assert_eq!(
        (&update["name"], &update["seq"]),
        (&json!("hello-3"), &json!(2))
    );
    let command = &s.h.receipt(update["request_id"].as_str().unwrap())["command"];
    assert_eq!(command["overrides"], json!({"web": "main"}));
    let status = s.cli(&["status", "hello-3"]).await.yaml();
    assert_eq!(status["composition"]["web"]["requested"], "main");
    assert_eq!(status["composition"]["hello"]["requested"], "pr-greeting");
    let list = s.cli(&["list"]).await.yaml();
    assert_eq!(list["stagings"][0]["basis"], "demo/hello#3");
    assert_eq!(s.h.comments.on(REPO, 3).len(), 2);

    let destroyed = s
        .cli(&["destroy", "hello-3", "--basis", "demo/hello#3"])
        .await;
    assert_eq!(destroyed.yaml()["seq"], 3);
    assert_eq!(s.h.comments.on(REPO, 3).len(), 3);
    let destroy_comment = s.h.comments.on(REPO, 3).pop().unwrap();
    assert!(
        destroy_comment
            .body
            .starts_with("> destroy hello-3 by demo-agent over the CLI\n")
    );
}

#[tokio::test]
async fn a_basis_refused_over_the_cli_says_why_and_writes_no_comment() {
    let s = stand().await;
    s.cli(&["create", "--basis", "demo/hello#3"]).await.yaml();
    let posted = s.h.comments.on(REPO, 3).len();
    for (args, code) in [
        (
            &["create", "hello-3", "--basis", "demo/hello#1"][..],
            "bound_elsewhere",
        ),
        (
            &["destroy", "hello-3", "--basis", "demo/hello#1"][..],
            "bound_elsewhere",
        ),
        (&["create", "--basis", "demo/hello#5"][..], "fork_pr"),
        (&["create", "--basis", "hello#3"][..], "invalid_basis"),
        (
            &["destroy", "hello-3", "--basis", "demo/hello"][..],
            "invalid_basis",
        ),
        (
            &["create", "--basis", "demo/hello#999"][..],
            "unknown_basis",
        ),
    ] {
        let out = s.cli(args).await;
        assert_eq!(out.code, 1, "{args:?}: {out:?}");
        assert!(
            out.stderr.starts_with(&format!("{code}: ")),
            "{args:?}: {out:?}"
        );
    }
    let out = s
        .cli(&["create", "hello-3", "--basis", "demo/hello#1"])
        .await;
    out.says("bound to demo/hello#3 until it is destroyed\n");
    s.cli(&["create"])
        .await
        .says("create names its staging, or gives --basis");
    assert_eq!(s.h.comments.on(REPO, 3).len(), posted);
    assert_eq!(s.h.comments.on(REPO, 1), []);
    assert_eq!(s.cli(&["status", "hello-3"]).await.yaml()["seq"], 1);
}

/// An open PR of `demo/web` whose body closes the issue composes `web` from
/// its head, shown as `#N` with its SHA, on an issue basis given with
/// `--basis`.
#[tokio::test]
async fn create_with_a_basis_composes_a_service_from_its_linked_pr() {
    let s = stand().await;
    let head = common::sha("web-linked");
    s.h.github
        .link_pull("demo/web", 12, "linked", &head, "Closes demo/hello#1");
    let created = s.cli(&["create", "--basis", "demo/hello#1"]).await.yaml();
    assert_eq!(created["name"], "hello-1");
    let status = s.cli(&["status", "hello-1"]).await.yaml();
    assert_eq!(
        status["composition"]["web"],
        json!({"requested": "#12", "sha": head})
    );
}

/// On a pull request basis given with `--basis`, an open PR of the basis's
/// own repository whose body says `Fixes #3` composes its service before
/// the branch named like the basis's head.
#[tokio::test]
async fn create_with_a_pr_basis_composes_a_service_from_its_linked_pr() {
    let s = stand().await;
    let head = common::sha("hello-linked");
    s.h.github.link_pull(REPO, 13, "linked", &head, "Fixes #3");
    s.cli(&["create", "--basis", "demo/hello#3"]).await.yaml();
    let status = s.cli(&["status", "hello-3"]).await.yaml();
    assert_eq!(
        status["composition"]["hello"],
        json!({"requested": "#13", "sha": head})
    );
    assert_eq!(status["composition"]["web"]["requested"], "pr-greeting");
}
