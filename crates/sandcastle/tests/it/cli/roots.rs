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

/// The stand's config `yaml` without its own roots (the roots example's,
/// its last section), so a test's roots stand alone.
fn own_roots_out(yaml: &str) -> &str {
    yaml.split("roots:\n").next().unwrap()
}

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
    let config = config_file(dir.path(), |y| format!("{}{BROKEN}", own_roots_out(&y)));
    the_four(&validate_stand(&config, "main", "main").await.problems());
    let config = config_file(dir.path(), |y| format!("{}{GOOD}", own_roots_out(&y)));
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

/// `approve <id>` of a PR's root approval id with the CLI, on the fake
/// GitHub served in this process as the App: refused `not_approver` to
/// demo-agent, as REST refuses it; the approver's prints what REST answers,
/// and a pass makes the merge commit the PR's reply shows, as by comment.
#[tokio::test]
async fn roots_approve_with_cli_makes_merge_commit() {
    use common::roots_world::{Branch, PLATFORM, RootsWorld};

    let app = Branch {
        name: "change-app",
        base: "main",
        files: &[("roots/app/main.tf", "# app, changed\n")],
    };
    let mut w = RootsWorld::new(&[app], false).await;
    let n = w.open("change-app").await;
    let id = w.id(n);
    let dir = tempfile::tempdir().unwrap();
    let as_user = |user: usize| {
        BTreeMap::from([
            ("SANDCASTLE_URL".to_owned(), w.url.clone()),
            (TOKEN_DIR.to_owned(), dir.path().display().to_string()),
            ("SANDCASTLE_TOKEN".to_owned(), w.token(user)),
        ])
    };
    let refused = w.rest_approve(0, &id).await;
    assert_eq!(refused.0, 403, "{refused:?}");
    cli(&w.h, as_user(0), "", &["approve", &id])
        .await
        .refused(&refused);
    assert_eq!(w.record(n).approved, None);

    let approved = cli(&w.h, as_user(2), "", &["approve", &id]).await.yaml();
    let pr = w.record(n);
    assert_eq!(
        approved,
        json!({
            "id": id, "basis": format!("{PLATFORM}#{n}"), "head": pr.head, "base": "main",
            "base_sha": pr.base_sha, "roots": ["app"], "by": "demo-approver",
        })
    );
    w.pass().await;
    let created = w.created().await;
    let [merge] = created.as_slice() else {
        panic!("{created:#?}")
    };
    let sha = merge["sha"].as_str().unwrap();
    assert_eq!(merge["parents"], json!([pr.base_sha, pr.head]));
    assert_eq!(w.record(n).approved.unwrap().merge.as_deref(), Some(sha));
    let body = w.reply(n).await;
    for shown in [id.as_str(), sha, &pr.head, &pr.base_sha] {
        assert!(body.contains(shown), "{shown}: {body}");
    }
    assert!(body.contains("The roots wait for their plan"), "{body}");
}

/// `apply <plan-set id>` with the CLI, the id read from the PR's reply:
/// refused `not_approver` to demo-agent (a non-zero exit), as REST refuses
/// it; the approver's prints the set, the PR and its roots, and a pass
/// starts the apply run, which applies exactly the set's saved plans.
#[tokio::test]
async fn roots_apply_with_cli() {
    use common::{
        root_plans::FakePlans,
        roots_world::{Branch, PLATFORM, RootsWorld},
    };
    use sandcastle_core::store::Store as _;

    let branch = Branch {
        name: "change-network-dns",
        base: "main",
        files: &[
            ("roots/network/main.tf", "# network, changed\n"),
            ("roots/dns/main.tf", "# dns, changed\n"),
        ],
    };
    let mut w = RootsWorld::new(&[branch], false).await;
    let n = w.open("change-network-dns").await;
    let id = w.id(n);
    w.comment(2, PLATFORM, n, &format!("sandcastle approve {id}"))
        .await;
    w.pass().await;
    let plans = FakePlans::new();
    let start = w.h.executor.roots.lock().unwrap()[0].clone();
    let run = w.f.root_run(&w.h, &start, PLATFORM, &plans);
    run.run(&start.run).await.unwrap().expect("its plan set");
    w.pass().await;
    let body = w.reply(n).await;
    let offer = "an approver applies them with `sandcastle apply ";
    let (_, rest) = body.split_once(offer).expect(&body);
    let set = rest.split('`').next().unwrap().to_owned();

    let dir = tempfile::tempdir().unwrap();
    let as_user = |user: usize| {
        BTreeMap::from([
            ("SANDCASTLE_URL".to_owned(), w.url.clone()),
            (TOKEN_DIR.to_owned(), dir.path().display().to_string()),
            ("SANDCASTLE_TOKEN".to_owned(), w.token(user)),
        ])
    };
    let request = axum::http::Request::post(format!("/v1/plan-sets/{set}/apply"))
        .header("authorization", format!("Bearer {}", w.token(0)))
        .body(axum::body::Body::empty())
        .unwrap();
    let (status, refused) = common::send(w.f.router.clone(), request).await;
    let refused = (status, serde_json::from_str::<Value>(&refused).unwrap());
    assert_eq!(refused.0, 403, "{refused:?}");
    let out = cli(&w.h, as_user(0), "", &["apply", &set]).await;
    assert_ne!(out.code, 0, "{out:?}");
    out.refused(&refused);
    w.pass().await;
    assert!(w.h.executor.applies.lock().unwrap().is_empty());

    let args = ["apply", &set, "--request-id", "cli-apply-1"];
    let applied = cli(&w.h, as_user(2), "", &args).await.yaml();
    assert_eq!(
        applied,
        json!({
            "id": set, "basis": format!("{PLATFORM}#{n}"), "roots": ["dns", "network"],
            "by": "demo-approver",
        })
    );
    w.pass().await;
    retried_apply(&w, as_user(2), &set, &applied).await;
    let start = w.h.executor.applies.lock().unwrap()[0].clone();
    let run = w.f.root_run(&w.h, &start, PLATFORM, &plans);
    assert!(run.apply(&start.run).await.unwrap());
    assert_eq!(plans.planned().len(), 2);
    let done = plans.applies();
    assert_eq!(done.len(), 2);
    for one in done {
        let root = one
            .request
            .dir
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let saved =
            w.h.store
                .get(&sandcastle_core::roots::plan_key(&set, 1, &root))
                .unwrap();
        assert_eq!(one.plan, saved.unwrap().value, "{root}");
    }
    w.pass().await;
    let body = w.reply(n).await;
    for root in ["dns", "network"] {
        assert!(
            body.contains(&format!("`{root}` (`roots/{root}`): applied")),
            "{body}"
        );
    }
}

/// After a pass claimed the apply run of `set` that `apply --request-id
/// cli-apply-1` admitted: the same command (a response lost, sent again)
/// prints its own admission again; another request id is refused
/// `plan_set_applied`, as REST refuses it; one apply run, started once.
async fn retried_apply(
    w: &common::roots_world::RootsWorld,
    env: BTreeMap<String, String>,
    set: &str,
    applied: &Value,
) {
    let again = ["apply", set, "--request-id", "cli-apply-1"];
    assert_eq!(&cli(&w.h, env.clone(), "", &again).await.yaml(), applied);
    let other = ["apply", set, "--request-id", "cli-apply-2"];
    let out = cli(&w.h, env, "", &other).await;
    assert_eq!(out.code, 1, "{out:?}");
    assert!(out.stderr.starts_with("plan_set_applied: "), "{out:?}");
    w.pass().await;
    assert_eq!(w.h.executor.applies.lock().unwrap().len(), 1);
}
