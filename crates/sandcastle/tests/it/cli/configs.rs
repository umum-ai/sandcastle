//! `config` and `approve-config`: the configs as REST answers them, and the
//! approver's approval of the pending one.

use super::*;

/// The GitHub token of the harness's approver, `second-agent`.
const APPROVER: &str = "gho_second_agent_secret";

/// `config` prints the current and pending configs as REST answers them, as
/// YAML; `approve-config` prints REST's refusal, exit 1, each with its code
/// of REST's table: `not_approver` for demo-agent; for the approver
/// `config_problems` naming each problem (the current config unchanged),
/// `stale_config` for an id once pending, `unknown_config` for any other;
/// and it approves the pending config, printed as REST answers it.
#[tokio::test]
async fn config_shows_the_configs_and_approve_config_refuses_and_approves_as_rest_does() {
    use sandcastle_core::config::config_id;
    let s = Stand::new().await;
    s.login().await;
    let text = CONFIG.replace("{instance}", "test");
    let configs = s.cli(&["config"]).await.yaml();
    assert_eq!(configs, s.get("/config").await);
    let current = json!({"id": config_id(text.as_bytes()), "commit": common::sha(&format!("control-{}", config_id(text.as_bytes())))});
    assert_eq!(configs, json!({"current": current, "pending": null}));

    // a config leaving a service's repository out of repos, pending after a pass
    let broken = text.replace("demo/web, demo/site]", "demo/site]");
    let commit = common::push_config(&s.h.github, &s.h.settings, &broken);
    assert_eq!(s.get("/config").await["pending"], Value::Null);
    sandcastle_server::reconcile(&s.h.new_ops()).await;
    let configs = s.cli(&["config"]).await.yaml();
    assert_eq!(configs, s.get("/config").await);
    let id = config_id(broken.as_bytes());
    let pending = &configs["pending"];
    assert_eq!(
        (&pending["id"], &pending["commit"]),
        (&json!(id), &json!(commit))
    );
    let problems = pending["problems"].as_array().unwrap();
    assert_eq!(problems.len(), 1, "{problems:?}");
    let problem = problems[0].as_str().unwrap();
    assert!(
        problem.starts_with("repos does not list demo/web (the service web's)"),
        "{problem}"
    );

    let path = format!("/config/{id}");
    let refused = s.rest(None, "POST", &path, None, None).await;
    assert_eq!(refused.0, 403, "{refused:?}");
    assert_eq!(refused.1["code"], "not_approver");
    s.cli(&["approve-config", &id]).await.refused(&refused);

    let dir = tempfile::tempdir().unwrap();
    let as_approver = [(TOKEN_DIR, dir.path().to_str().unwrap())];
    let login = ["login", "--github-token"];
    let out = s
        .cli_with(&as_approver, &format!("{APPROVER}\n"), &login)
        .await;
    assert_eq!(out.code, 0, "{out:?}");
    let approver_token = s.token_of(APPROVER).await;
    let problems = s
        .rest(Some(&approver_token), "POST", &path, None, None)
        .await;
    assert_eq!(problems.0, 422, "{problems:?}");
    assert_eq!(problems.1["code"], "config_problems");
    let message = problems.1["message"].as_str().unwrap();
    assert!(message.contains(problem), "{message}");
    s.cli_with(&as_approver, "", &["approve-config", &id])
        .await
        .refused(&problems);
    assert_eq!(s.get("/config").await["current"], current);

    // a good config supersedes it: the broken one is stale, the good one approved
    let good = text.replace("stagings: 3", "stagings: 2");
    let commit = common::push_config(&s.h.github, &s.h.settings, &good);
    sandcastle_server::reconcile(&s.h.new_ops()).await;
    let stale = s
        .rest(Some(&approver_token), "POST", &path, None, None)
        .await;
    assert_eq!(stale.0, 409, "{stale:?}");
    assert_eq!(stale.1["code"], "stale_config");
    s.cli_with(&as_approver, "", &["approve-config", &id])
        .await
        .refused(&stale);
    let never = "0123456789abcdef";
    let unknown = s
        .rest(
            Some(&approver_token),
            "POST",
            &format!("/config/{never}"),
            None,
            None,
        )
        .await;
    assert_eq!(unknown.0, 404, "{unknown:?}");
    assert_eq!(unknown.1["code"], "unknown_config");
    s.cli_with(&as_approver, "", &["approve-config", never])
        .await
        .refused(&unknown);
    let id = config_id(good.as_bytes());
    let approved = s
        .cli_with(&as_approver, "", &["approve-config", &id])
        .await
        .yaml();
    assert_eq!(approved, json!({"id": id, "commit": commit}));
    let configs = s.cli(&["config"]).await.yaml();
    assert_eq!(configs, json!({"current": approved, "pending": null}));
}

/// `approve-config` of the current config's id is `already_current` over
/// REST and the CLI, saying so plainly, and changes nothing.
#[tokio::test]
async fn approve_config_of_the_current_id_answers_that_it_is_already_current() {
    use sandcastle_core::config::config_id;
    let s = Stand::new().await;
    s.login().await;
    let before = s.cli(&["config"]).await.yaml();
    let id = config_id(CONFIG.replace("{instance}", "test").as_bytes());
    assert_eq!(before["current"]["id"], id.as_str());
    let dir = tempfile::tempdir().unwrap();
    let as_approver = [(TOKEN_DIR, dir.path().to_str().unwrap())];
    let login = ["login", "--github-token"];
    let out = s
        .cli_with(&as_approver, &format!("{APPROVER}\n"), &login)
        .await;
    assert_eq!(out.code, 0, "{out:?}");
    let token = s.token_of(APPROVER).await;
    let path = format!("/config/{id}");
    let again = s.rest(Some(&token), "POST", &path, None, None).await;
    assert_eq!(again.0, 409, "{again:?}");
    assert_eq!(again.1["code"], "already_current");
    let message = again.1["message"].as_str().unwrap();
    assert_eq!(
        message,
        format!("{id} is already the current config: nothing changed")
    );
    s.cli_with(&as_approver, "", &["approve-config", &id])
        .await
        .refused(&again);
    assert_eq!(s.cli(&["config"]).await.yaml(), before);
}

/// Criterion 6 over the CLI: `config` shows a pending config's problem of a
/// secret the instance does not reach, naming it, as REST does, and
/// `approve-config` refuses it with `config_problems`.
#[tokio::test]
async fn unreachable_secret_is_a_config_problem_over_the_cli() {
    use sandcastle_core::config::config_id;
    let s = Stand::new().await;
    s.login().await;
    let text = CONFIG.replace("{instance}", "test");
    let mapped = text.replacen(
        "\nrepos: [",
        "\nenv_secrets: {TF_VAR_key: gone}\nrepos: [",
        1,
    );
    assert_ne!(mapped, text);
    common::push_config(&s.h.github, &s.h.settings, &mapped);
    sandcastle_server::reconcile(&s.h.new_ops()).await;
    let configs = s.cli(&["config"]).await.yaml();
    assert_eq!(configs, s.get("/config").await);
    let problems = configs["pending"]["problems"].as_array().unwrap();
    assert_eq!(problems.len(), 1, "{problems:?}");
    let problem = problems[0].as_str().unwrap();
    assert!(
        problem.starts_with(
            "env_secrets.TF_VAR_key: the secret gone cannot be looked up: the instance's env file"
        ),
        "{problem}"
    );
    let dir = tempfile::tempdir().unwrap();
    let as_approver = [(TOKEN_DIR, dir.path().to_str().unwrap())];
    let login = ["login", "--github-token"];
    let out = s
        .cli_with(&as_approver, &format!("{APPROVER}\n"), &login)
        .await;
    assert_eq!(out.code, 0, "{out:?}");
    let id = config_id(mapped.as_bytes());
    let token = s.token_of(APPROVER).await;
    let refused = s
        .rest(Some(&token), "POST", &format!("/config/{id}"), None, None)
        .await;
    assert_eq!(
        (refused.0, &refused.1["code"]),
        (422, &json!("config_problems"))
    );
    s.cli_with(&as_approver, "", &["approve-config", &id])
        .await
        .refused(&refused);
}

/// Criterion 5 over the CLI: `config` shows a pending config's problem of a
/// build secret's source the instance does not reach, naming its id and
/// the source, as REST does.
#[tokio::test]
async fn build_secrets_problems_over_the_cli() {
    let s = Stand::new().await;
    s.login().await;
    let text = CONFIG.replace("{instance}", "test");
    let mapped = text.replacen(
        "\nrepos: [",
        "\nbuild_secrets: {pkg_token: gone}\nrepos: [",
        1,
    );
    assert_ne!(mapped, text);
    common::push_config(&s.h.github, &s.h.settings, &mapped);
    sandcastle_server::reconcile(&s.h.new_ops()).await;
    let configs = s.cli(&["config"]).await.yaml();
    assert_eq!(configs, s.get("/config").await);
    let problems = configs["pending"]["problems"].as_array().unwrap();
    assert_eq!(problems.len(), 1, "{problems:?}");
    let problem = problems[0].as_str().unwrap();
    assert!(
        problem.starts_with("build_secrets.pkg_token: the secret gone cannot be looked up"),
        "{problem}"
    );
}
