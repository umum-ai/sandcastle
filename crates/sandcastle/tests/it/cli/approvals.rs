//! The approvals, configs, closures and locks a staging waits on, as
//! `status`, `wait` and `list` show them, and the approver's commands
//! (`config` and `approve-config`: [`super::configs`]).

use super::*;

/// The GitHub token of the harness's approver, `second-agent`.
const APPROVER: &str = "gho_second_agent_secret";

/// A staging waiting for approval shows its `approval` in `status`, `wait`
/// and `list` as REST answers it; `approve` is the approver's, and a
/// refusal of demo-agent's or of a stale id is REST's `<code>: <message>`,
/// exit 1.
#[tokio::test]
async fn a_waiting_approval_shows_in_status_wait_and_list_and_approve_is_the_approvers() {
    let s = Stand::new().await;
    s.login().await;
    s.h.change_stack("infra-new");
    assert_eq!(s.cli(&["create", "demo"]).await.yaml()["seq"], 1);
    s.h.run("demo", 1).await;
    let status = s.cli(&["status", "demo"]).await.yaml();
    assert_eq!(status, s.get("/stagings/demo").await);
    assert_eq!(status["status"], "awaiting_approval");
    // its component: the stack and the module it calls, each linked
    let component = &status["approval"]["components"][0];
    let commit = common::sha("infra-new");
    let link = format!("http://127.0.0.1:1/demo/infra/compare/main...{commit}");
    assert_eq!(
        component["directories"],
        json!([
            {"path": "modules/web", "diff_url": link},
            {"path": "stack", "diff_url": link},
        ])
    );
    let id = status["approval"]["id"].as_str().unwrap().to_owned();
    let wait = s.cli(&["wait", "demo"]).await;
    assert_eq!(wait.code, 1, "{wait:?}");
    assert_eq!(serde_yaml::from_str::<Value>(&wait.stdout).unwrap(), status);
    let list = s.cli(&["list"]).await.yaml();
    assert_eq!(list, s.get("/stagings").await);
    assert_eq!(list["stagings"][0]["approval"], status["approval"]);

    let path = format!("/approvals/{id}");
    let refused = s.rest(None, "POST", &path, None, None).await;
    assert_eq!(refused.0, 403, "{refused:?}");
    s.cli(&["approve", &id]).await.refused(&refused);
    assert_eq!(s.get("/stagings/demo").await, status);

    // the approver logs in with a token directory of its own
    let dir = tempfile::tempdir().unwrap();
    let as_approver = [(TOKEN_DIR, dir.path().to_str().unwrap())];
    let login = ["login", "--github-token"];
    let out = s
        .cli_with(&as_approver, &format!("{APPROVER}\n"), &login)
        .await;
    assert_eq!(out.code, 0, "{out:?}");
    let approved = s.cli_with(&as_approver, "", &["approve", &id]).await.yaml();
    assert_eq!(approved["id"], id.as_str());
    assert_eq!(approved["components"], status["approval"]["components"]);
    assert_eq!(approved["restarted"], json!([{"name": "demo", "seq": 1}]));
    s.h.run("demo", 1).await;
    assert_eq!(s.cli(&["status", "demo"]).await.yaml()["status"], "ready");
    let approver_token = s.token_of(APPROVER).await;
    let stale = s
        .rest(Some(&approver_token), "POST", &path, None, None)
        .await;
    assert_eq!(stale.0, 404, "{stale:?}");
    s.cli_with(&as_approver, "", &["approve", &id])
        .await
        .refused(&stale);
}

/// A stack calling a sibling module that calls a second one relative to
/// itself (from a `.tofu.json`): the first create waits naming all three
/// directories against the default branch; once approved, a change to that
/// leaf only makes the next create wait naming the leaf alone, linked from
/// the commit approved, in `status` as REST answers it.
#[tokio::test]
async fn a_change_to_a_leaf_module_waits_naming_it_alone_from_the_commit_approved() {
    let s = Stand::new().await;
    s.login().await;
    let tree = |leaf: &str| {
        let file = |text: &str| (text.to_owned(), false);
        common::Tree::from([
            (
                "stack/main.tf".into(),
                file("module \"app\" {\n  source = \"../app\"\n}\n"),
            ),
            (
                "app/main.tofu.json".into(),
                file(r#"{"module": {"leaf": {"source": "./leaf"}}}"#),
            ),
            ("app/leaf/main.tf".into(), file(leaf)),
            ("docs/notes.md".into(), file("outside\n")),
        ])
    };
    let dir = tempfile::tempdir().unwrap();
    let as_approver = [(TOKEN_DIR, dir.path().to_str().unwrap())];
    let login = ["login", "--github-token"];
    let out = s
        .cli_with(&as_approver, &format!("{APPROVER}\n"), &login)
        .await;
    assert_eq!(out.code, 0, "{out:?}");
    // waits, approved by the approver's `approve`, ready
    let waits = async |name: &str| {
        s.cli(&["create", name]).await;
        s.h.run(name, 1).await;
        let status = s.cli(&["status", name]).await.yaml();
        assert_eq!(status, s.get(&format!("/stagings/{name}")).await);
        assert_eq!(status["status"], "awaiting_approval");
        status
    };
    let approves = async |name: &str, status: &Value| {
        let id = status["approval"]["id"].as_str().unwrap().to_owned();
        let approved = s.cli_with(&as_approver, "", &["approve", &id]).await.yaml();
        assert_eq!(approved["components"], status["approval"]["components"]);
        assert_eq!(approved["restarted"], json!([{"name": name, "seq": 1}]));
        s.h.run(name, 1).await;
        let ready = s.cli(&["status", name]).await.yaml();
        assert_eq!(ready["status"], "ready");
    };
    let one = common::sha("infra-one");
    s.h.github
        .set_commit("demo/infra", "main", &one, tree("# one\n"));
    let status = waits("demo").await;
    let link = format!("http://127.0.0.1:1/demo/infra/compare/main...{one}");
    assert_eq!(
        status["approval"]["components"],
        json!([{
            "repo": "demo/infra",
            "path": "stack",
            "directories": [
                {"path": "app", "diff_url": link},
                {"path": "app/leaf", "diff_url": link},
                {"path": "stack", "diff_url": link},
            ],
        }])
    );
    approves("demo", &status).await;

    let two = common::sha("infra-two");
    s.h.github
        .set_commit("demo/infra", "main", &two, tree("# two\n"));
    let status = waits("next").await;
    let link = format!("http://127.0.0.1:1/demo/infra/compare/{one}...{two}");
    assert_eq!(
        status["approval"]["components"],
        json!([{
            "repo": "demo/infra",
            "path": "stack",
            "directories": [{"path": "app/leaf", "diff_url": link}],
        }])
    );
    approves("next", &status).await;
}

/// A service with a module, called by the stack as `../svc/web`, and a
/// remote module pinned by the stack: the first create waits on both
/// components, `status` shows both (the remote module under the stack's) as
/// REST answers them, and the approver's `approve` restarts the same seq.
#[tokio::test]
async fn the_approval_names_the_stack_and_the_service_module_and_approve_restarts_the_seq() {
    let config = CONFIG
        .replace(
            "web: {repo: demo/web,",
            "web: {repo: demo/web, module: deploy,",
        )
        .replace("repos: [", "repos: [demo/modules, ");
    let h = Harness::with_config("test", std::sync::Arc::default(), &config);
    let file = |text: &str| (text.to_owned(), false);
    let banner = common::sha("modules-banner");
    let modules = common::Tree::from([("banner/main.tf".into(), file("# the banner\n"))]);
    h.github
        .set_commit("demo/modules", "main", &banner, modules);
    let web = common::sha("web-module");
    h.github.set_branch("demo/web", "main", &web);
    let mut tree = h.github.tree(&web);
    tree.insert("deploy/main.tf".into(), file("# the web module\n"));
    h.github.set_commit("demo/web", "main", &web, tree);
    let infra = common::sha("infra-calls");
    h.github.set_branch("demo/infra", "main", &infra);
    let mut tree = h.github.tree(&infra);
    let call = "module \"web_module\" {\n  source = \"../svc/web\"\n}\n";
    tree.insert("stack/svc.tf".into(), file(call));
    let remote = format!(
        "module \"banner\" {{\n  source = \"git::https://github.com/demo/modules.git//banner?ref={banner}\"\n}}\n"
    );
    tree.insert("stack/banner.tf".into(), file(&remote));
    h.github.set_commit("demo/infra", "main", &infra, tree);
    let s = Stand::with(h).await;
    s.login().await;
    s.cli(&["create", "demo"]).await;
    s.h.run("demo", 1).await;
    let status = s.cli(&["status", "demo"]).await.yaml();
    assert_eq!(status, s.get("/stagings/demo").await);
    assert_eq!(status["status"], "awaiting_approval");
    let link = |repo: &str, sha: &str, dir: &str| json!({"path": dir, "diff_url": format!("http://127.0.0.1:1/{repo}/compare/main...{sha}")});
    assert_eq!(
        status["approval"]["components"],
        json!([
            {"repo": "demo/infra", "path": "stack", "directories": [
                link("demo/infra", &infra, "modules/web"), link("demo/infra", &infra, "stack")],
             "remote_modules": [{"repo": "demo/modules", "commit": banner, "path": "banner",
                "diff_url": format!("http://127.0.0.1:1/demo/modules/compare/main...{banner}")}]},
            {"repo": "demo/web", "path": "deploy", "directories": [link("demo/web", &web, "deploy")]},
        ])
    );
    let id = status["approval"]["id"].as_str().unwrap().to_owned();
    let dir = tempfile::tempdir().unwrap();
    let as_approver = [(TOKEN_DIR, dir.path().to_str().unwrap())];
    let login = ["login", "--github-token"];
    let out = s
        .cli_with(&as_approver, &format!("{APPROVER}\n"), &login)
        .await;
    assert_eq!(out.code, 0, "{out:?}");
    let approved = s.cli_with(&as_approver, "", &["approve", &id]).await.yaml();
    assert_eq!(approved["components"], status["approval"]["components"]);
    assert_eq!(approved["restarted"], json!([{"name": "demo", "seq": 1}]));
    s.h.run("demo", 1).await;
    let ready = s.cli(&["status", "demo"]).await.yaml();
    assert_eq!(
        (&ready["seq"], &ready["status"]),
        (&json!(1), &json!("ready"))
    );
}

/// A foreign lock on a staging's state: `status`, `wait` and `list` show
/// `needs_attention` with the lock's id and holder as REST answers them,
/// `wait` exits 1; `unlock` prints REST's refusal for a non-approver, a
/// wrong id, a record replaced and a staging waiting on no lock, and the
/// approver's `unlock` with the lock's id prints what REST answers and the
/// seq converges.
#[tokio::test]
async fn a_foreign_lock_shows_in_status_wait_and_list_and_unlock_is_the_approvers() {
    let s = Stand::new().await;
    s.login().await;
    s.cli(&["create", "demo"]).await.yaml();
    s.h.run("demo", 1).await;
    let other = s.h.iac.take("demo", "operator@laptop");
    assert_eq!(
        s.cli(&["create", "demo", "web=feature"]).await.yaml()["seq"],
        2
    );
    s.h.run("demo", 2).await;
    let status = s.cli(&["status", "demo"]).await.yaml();
    assert_eq!(status, s.get("/stagings/demo").await);
    assert_eq!(status["status"], "needs_attention");
    assert_eq!(
        status["attention"],
        json!({"cause": "lock", "lock": {"id": other.id, "holder": "operator@laptop"}})
    );
    let wait = s.cli(&["wait", "demo"]).await;
    assert_eq!(wait.code, 1, "{wait:?}");
    assert_eq!(serde_yaml::from_str::<Value>(&wait.stdout).unwrap(), status);
    let list = s.cli(&["list"]).await.yaml();
    assert_eq!(list, s.get("/stagings").await);
    assert_eq!(list["stagings"][0]["attention"], status["attention"]);

    let path = format!("/stagings/demo/unlock/{}", other.id);
    let refused = s.rest(None, "POST", &path, None, None).await;
    assert_eq!(refused.0, 403, "{refused:?}");
    s.cli(&["unlock", "demo", &other.id])
        .await
        .refused(&refused);

    let dir = tempfile::tempdir().unwrap();
    let as_approver = [(TOKEN_DIR, dir.path().to_str().unwrap())];
    let login = ["login", "--github-token"];
    let out = s
        .cli_with(&as_approver, &format!("{APPROVER}\n"), &login)
        .await;
    assert_eq!(out.code, 0, "{out:?}");
    let approver = s.token_of(APPROVER).await;
    let rest_as = |path: String| {
        let approver = approver.clone();
        let s = &s;
        async move { s.rest(Some(&approver), "POST", &path, None, None).await }
    };
    // a wrong id
    let wrong = rest_as("/stagings/demo/unlock/0123456789abcdef".into()).await;
    assert_eq!(
        (wrong.0, wrong.1["code"].as_str()),
        (409, Some("wrong_lock"))
    );
    s.cli_with(&as_approver, "", &["unlock", "demo", "0123456789abcdef"])
        .await
        .refused(&wrong);
    // the record replaced by one with the same id: another generation
    let kept = s.h.iac.locks.lock().unwrap()["demo"].clone();
    s.h.iac.write_lock("demo", &other.id, "operator@laptop");
    let stale = rest_as(path.clone()).await;
    assert_eq!(
        (stale.0, stale.1["code"].as_str()),
        (409, Some("stale_lock"))
    );
    s.cli_with(&as_approver, "", &["unlock", "demo", &other.id])
        .await
        .refused(&stale);
    assert_eq!(s.get("/stagings/demo").await, status);
    // the record as it was: the approver's unlock goes on
    s.h.iac.locks.lock().unwrap().insert("demo".into(), kept);
    let unlocked = s
        .cli_with(&as_approver, "", &["unlock", "demo", &other.id])
        .await
        .yaml();
    assert_eq!(
        unlocked,
        json!({"name": "demo", "seq": 2, "lock": {"id": other.id, "holder": "operator@laptop"}})
    );
    s.h.run("demo", 2).await;
    let wait = s.cli(&["wait", "demo"]).await;
    assert_eq!(wait.code, 0, "{wait:?}");
    assert_eq!(
        serde_yaml::from_str::<Value>(&wait.stdout).unwrap()["status"],
        "ready"
    );
    // a staging waiting on no lock
    let none = rest_as(path.clone()).await;
    assert_eq!(
        (none.0, none.1["code"].as_str()),
        (409, Some("not_waiting_on_lock"))
    );
    s.cli_with(&as_approver, "", &["unlock", "demo", &other.id])
        .await
        .refused(&none);
}

/// A destroy that meets a foreign lock: `status`, `wait` and `list` show
/// `needs_attention` with the lock's id and holder as REST answers them,
/// and `wait` exits 1.
#[tokio::test]
async fn a_destroy_that_meets_a_foreign_lock_shows_in_status_wait_and_list() {
    let s = Stand::new().await;
    s.login().await;
    s.cli(&["create", "demo"]).await.yaml();
    s.h.run("demo", 1).await;
    let other = s.h.iac.take("demo", "operator@laptop");
    assert_eq!(s.cli(&["destroy", "demo"]).await.yaml()["seq"], 2);
    s.h.run("demo", 2).await;
    let status = s.cli(&["status", "demo"]).await.yaml();
    assert_eq!(status, s.get("/stagings/demo").await);
    assert_eq!(
        (&status["seq"], &status["status"]),
        (&json!(2), &json!("needs_attention"))
    );
    assert_eq!(
        status["attention"],
        json!({"cause": "lock", "lock": {"id": other.id, "holder": "operator@laptop"}})
    );
    let wait = s.cli(&["wait", "demo"]).await;
    assert_eq!(wait.code, 1, "{wait:?}");
    assert_eq!(serde_yaml::from_str::<Value>(&wait.stdout).unwrap(), status);
    let list = s.cli(&["list"]).await.yaml();
    assert_eq!(list, s.get("/stagings").await);
    assert_eq!(list["stagings"][0]["attention"], status["attention"]);
}

/// A container outside the staging's state: `status`, `wait` and `list`
/// show `needs_attention` with the `outside_state` block as REST answers
/// it, and `wait` exits 1.
#[tokio::test]
async fn a_container_outside_the_state_shows_in_status_wait_and_list() {
    let s = Stand::new().await;
    s.login().await;
    s.cli(&["create", "demo"]).await.yaml();
    s.h.run("demo", 1).await;
    s.h.iac.state_rm("demo", "docker_container.web");
    assert_eq!(
        s.cli(&["create", "demo", "web=feature"]).await.yaml()["seq"],
        2
    );
    s.h.run("demo", 2).await;
    let status = s.cli(&["status", "demo"]).await.yaml();
    assert_eq!(status, s.get("/stagings/demo").await);
    assert_eq!(status["status"], "needs_attention");
    let attention = &status["attention"];
    assert_eq!(attention["cause"], "outside_state");
    let id = s.h.docker.id_of("sandcastle_test_demo_web");
    assert_eq!(
        (
            &attention["resources"][0]["name"],
            &attention["resources"][0]["id"]
        ),
        (&json!("sandcastle_test_demo_web"), &json!(id))
    );
    assert!(
        attention["resources"][0]["import"]
            .as_str()
            .unwrap()
            .contains("'<address>'")
    );
    assert!(attention["message"].as_str().unwrap().contains("<address>"));
    let wait = s.cli(&["wait", "demo"]).await;
    assert_eq!(wait.code, 1, "{wait:?}");
    assert_eq!(serde_yaml::from_str::<Value>(&wait.stdout).unwrap(), status);
    let list = s.cli(&["list"]).await.yaml();
    assert_eq!(list, s.get("/stagings").await);
    assert_eq!(list["stagings"][0]["attention"], status["attention"]);
}
