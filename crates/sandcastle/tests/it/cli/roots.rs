//! The config's `roots` and their problems on each surface that reports a
//! config's problems: `validate` offline, the pending config over REST and
//! `config`, and `approve-config`, which refuses such a config.

use super::*;

use crate::validate::{config_file, validate_stand};

/// The approver's GitHub token, as [`super::configs`]'s.
const APPROVER: &str = "gho_second_agent_secret";

/// Roots with each of the four problems: a malformed entry (no `path`), a
/// root in a repository `repos` does not list, a `depends_on` naming no
/// root, and a cycle.
const BROKEN: &str = "roots:
  - {name: net, repo: demo/infra, path: roots/net, depends_on: [app]}
  - {name: app, repo: demo/infra, path: roots/app, depends_on: [net, ghost]}
  - {name: other, repo: demo/elsewhere, path: x}
  - {name: broken, repo: demo/infra}
";

/// Each problem of [`BROKEN`], in the order reported.
const PROBLEMS: [&str; 4] = [
    "roots[3]: missing field `path`",
    "roots.app.depends_on: ghost names no root",
    "roots.other: repo demo/elsewhere is not listed in repos",
    "roots: depends_on makes a cycle: net → app → net",
];

/// Well-formed roots: no problem of them.
const GOOD: &str = "roots:
  - {name: app, repo: demo/infra, path: roots/app, include: ['modules/**'], depends_on: [net]}
  - {name: net, repo: demo/infra, path: roots/net}
";

/// Asserts `problems` are [`PROBLEMS`], each the end of its line.
fn the_four(problems: &[String]) {
    assert_eq!(problems.len(), PROBLEMS.len(), "{problems:#?}");
    for (problem, expected) in problems.iter().zip(PROBLEMS) {
        assert!(problem.ends_with(expected), "{problem} / {expected}");
    }
}

/// `validate`, the pending config (REST and `config`) and `approve-config`
/// report each of the four problems of roots as they report a config's
/// other problems, and `approve-config` refuses the config; well-formed
/// roots have none, and their config is approved.
#[tokio::test]
async fn roots_config_problems() {
    let dir = tempfile::tempdir().unwrap();
    let config = config_file(dir.path(), |y| format!("{y}{BROKEN}"));
    the_four(&validate_stand(&config, "main", "main").await.problems());
    let config = config_file(dir.path(), |y| format!("{y}{GOOD}"));
    validate_stand(&config, "main", "main").await.clean();

    let s = Stand::new().await;
    s.login().await;
    let text = CONFIG.replace("{instance}", "test");
    let broken = format!("{text}{BROKEN}");
    common::push_config(&s.h.github, &s.h.settings, &broken);
    sandcastle_server::reconcile(&s.h.new_ops()).await;
    let configs = s.cli(&["config"]).await.yaml();
    assert_eq!(configs, s.get("/config").await);
    let id = sandcastle_core::config::config_id(broken.as_bytes());
    assert_eq!(configs["pending"]["id"], id.as_str());
    let problems: Vec<String> =
        serde_json::from_value(configs["pending"]["problems"].clone()).unwrap();
    the_four(&problems);

    let dir = tempfile::tempdir().unwrap();
    let as_approver = [(TOKEN_DIR, dir.path().to_str().unwrap())];
    let login = ["login", "--github-token"];
    let out = s
        .cli_with(&as_approver, &format!("{APPROVER}\n"), &login)
        .await;
    assert_eq!(out.code, 0, "{out:?}");
    let token = s.token_of(APPROVER).await;
    let path = format!("/config/{id}");
    let refused = s.rest(Some(&token), "POST", &path, None, None).await;
    assert_eq!(
        (refused.0, &refused.1["code"]),
        (422, &json!("config_problems")),
        "{refused:?}"
    );
    let message = refused.1["message"].as_str().unwrap();
    for problem in PROBLEMS {
        assert!(message.contains(problem), "{message}");
    }
    s.cli_with(&as_approver, "", &["approve-config", &id])
        .await
        .refused(&refused);

    let good = format!("{text}{GOOD}");
    let commit = common::push_config(&s.h.github, &s.h.settings, &good);
    sandcastle_server::reconcile(&s.h.new_ops()).await;
    let id = sandcastle_core::config::config_id(good.as_bytes());
    let pending = &s.get("/config").await["pending"];
    assert_eq!(
        (&pending["id"], &pending["problems"]),
        (&json!(id), &json!([]))
    );
    let approved = s
        .cli_with(&as_approver, "", &["approve-config", &id])
        .await
        .yaml();
    assert_eq!(approved, json!({"id": id, "commit": commit}));
}
