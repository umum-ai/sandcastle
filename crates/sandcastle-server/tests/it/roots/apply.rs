//! An approver's apply of a plan set (PRD §14, docs/roots.md) by comment,
//! over REST and refused over MCP: exactly the set's saved plans, with the
//! binary and the provider selections they were made with, each root's
//! output behind a link of its own; each refusal applies nothing.

use crate::common::{
    mcp,
    root_plans::FakePlans,
    roots_world::{Branch, PLATFORM, RootsWorld},
    rpc_result,
};

use super::*;

use sandcastle_core::{providers::Executor as _, store::Store as _};

use applying::{
    AGENT, applies, apply_by_comment, apply_link, apply_start, nothing_applied, offered, planned,
    rest_apply, run_apply, shows,
};
use axum::{body::Body, extract::Request};
use planning::{APPROVER, NET_DNS, published};

/// The `tofu` the config names when planning, and the one it names after.
const A: &str = "1.12.0";
const B: &str = "1.11.0";

/// The world with [`NET_DNS`], the config naming `tofu` [`A`]; the release
/// source publishes [`A`] and [`B`].
async fn on_a() -> RootsWorld {
    let iac = format!("iac: {{binary: tofu, version: {A}}}\n");
    let w = RootsWorld::new_with(&[NET_DNS], false, &iac).await;
    let source = w.h.settings.iac_releases.clone();
    for v in [A, B] {
        let exe = crate::common::releases::exe(v, "release");
        w.h.releases.publish(&source, v, &exe, None);
    }
    w
}

/// The config in effect, naming `tofu` [`B`] from now on.
fn reconfigure_to_b(w: &RootsWorld) {
    let current = sandcastle_core::control::current(&*w.h.store)
        .unwrap()
        .unwrap()
        .1;
    let text = current
        .content
        .replace(&format!("version: {A}"), &format!("version: {B}"));
    assert_ne!(text, current.content);
    w.h.reconfigure(&text);
}

#[tokio::test]
async fn apply_by_comment_applies_saved_plans() {
    let mut w = on_a().await;
    let plans = FakePlans::new();
    *plans.providers.lock().unwrap() = "1.0".into();
    let (n, set) = planned(&mut w, NET_DNS.name, &plans).await;
    // the planning work directory gone, the config's binary and the
    // providers available changed since
    std::fs::remove_dir_all(w.h.work().join(format!("roots-{set}-1"))).unwrap();
    reconfigure_to_b(&w);
    *plans.providers.lock().unwrap() = "2.0".into();

    let answer = apply_by_comment(&mut w, APPROVER, n, &set).await;
    for shown in [set.as_str(), &format!("{PLATFORM}#{n}"), "dns", "network"] {
        assert!(answer.contains(shown), "{shown}: {answer}");
    }
    w.pass().await;
    assert!(run_apply(&w, &apply_start(&w, &set), &plans).await);
    let body = published(&w, n).await;

    // no new plan: each root applied from the very bytes saved for it
    assert_eq!(plans.planned().len(), 2);
    let applied = plans.applies();
    assert_eq!(applied.len(), 2);
    assert_ne!(applied[0].plan, applied[1].plan);
    for done in &applied {
        let root = ["dns", "network"]
            .into_iter()
            .find(|r| done.request.dir.ends_with(format!("roots/{r}")))
            .unwrap();
        let saved =
            w.h.store
                .get(&sandcastle_core::roots::plan_key(&set, 1, root))
                .unwrap()
                .unwrap();
        assert_eq!(done.plan, saved.value, "{root}");
        assert!(String::from_utf8_lossy(&done.plan).ends_with(&format!("roots/{root}")));
        assert_eq!(done.lock.as_deref(), Some("providers 1.0\n"), "{root}");
        assert!(
            done.request.binary.contains(&format!("/tofu/{A}/")),
            "{done:?}"
        );
        assert!(shows(&body, root, "applied"), "{body}");
        let full = planning::opened(&w, &apply_link(&body, root)).await;
        assert!(
            full.contains("Apply of ") && full.contains(&format!("roots/{root}")),
            "{full}"
        );
        let other = if root == "dns" {
            "roots/network"
        } else {
            "roots/dns"
        };
        assert!(!full.contains(other), "{full}");
    }
    assert!(body.contains("Every selected root is applied"), "{body}");
    assert!(body.contains("the pull request is merged"), "{body}");
}

#[tokio::test]
async fn apply_over_rest_applies_saved_plans() {
    let mut w = RootsWorld::new(&[NET_DNS], false).await;
    let plans = FakePlans::new();
    let (n, set) = planned(&mut w, NET_DNS.name, &plans).await;
    let (status, answer) = rest_apply(&w, APPROVER, &set).await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["id"], set);
    assert_eq!(answer["basis"], format!("{PLATFORM}#{n}"));
    assert_eq!(answer["roots"], serde_json::json!(["dns", "network"]));
    w.pass().await;
    assert!(run_apply(&w, &apply_start(&w, &set), &plans).await);
    let body = published(&w, n).await;
    assert_eq!(plans.planned().len(), 2);
    for done in plans.applies() {
        let root = done
            .request
            .dir
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let saved =
            w.h.store
                .get(&sandcastle_core::roots::plan_key(&set, 1, &root))
                .unwrap()
                .unwrap();
        assert_eq!(done.plan, saved.value);
        assert!(shows(&body, &root, "applied"), "{body}");
    }
}

#[tokio::test]
async fn apply_over_mcp_refused() {
    let mut w = RootsWorld::new(&[NET_DNS], false).await;
    let plans = FakePlans::new();
    let (n, set) = planned(&mut w, NET_DNS.name, &plans).await;
    let before = w.reply(n).await;
    let token = w.token(APPROVER);
    let rpc = async |method: &str, params: serde_json::Value| {
        let (status, body) = send(w.f.router.clone(), mcp(Some(&token), method, params)).await;
        assert_eq!(status, 200, "{body}");
        rpc_result(&body)
    };
    let tools = rpc("tools/list", json!({})).await;
    let tools = tools["result"]["tools"].as_array().unwrap().clone();
    assert_ne!(tools, [] as [serde_json::Value; 0]);
    assert!(
        tools
            .iter()
            .all(|t| !t["name"].as_str().unwrap().contains("apply")),
        "{tools:#?}"
    );
    let called = rpc(
        "tools/call",
        json!({"name": "apply", "arguments": {"id": set}}),
    )
    .await;
    assert!(
        called["error"].is_object() || called["result"]["isError"] == true,
        "{called}"
    );
    w.pass().await;
    assert!(applies(&w).is_empty());
    assert!(plans.applies().is_empty());
    assert_eq!(w.reply(n).await, before);
}

#[tokio::test]
async fn apply_by_non_approver_refused() {
    let mut w = RootsWorld::new(&[NET_DNS], false).await;
    let plans = FakePlans::new();
    let (n, set) = planned(&mut w, NET_DNS.name, &plans).await;
    let before = w.reply(n).await;
    let answer = apply_by_comment(&mut w, AGENT, n, &set).await;
    assert!(answer.contains("(`not_approver`)"), "{answer}");
    let (status, refused) = rest_apply(&w, AGENT, &set).await;
    assert_eq!((status, &refused["code"]), (403, &json!("not_approver")));
    nothing_applied(&w, n, &before, &plans).await;
}

#[tokio::test]
async fn apply_on_wrong_pr_refused() {
    const DNS: Branch = Branch {
        name: "change-dns",
        base: "main",
        files: &[("roots/dns/main.tf", "# dns, changed\n")],
    };
    let mut w = RootsWorld::new(&[NET_DNS, DNS], false).await;
    let plans = FakePlans::new();
    let (n, set) = planned(&mut w, NET_DNS.name, &plans).await;
    let other = w.open(DNS.name).await;
    let (before, other_before) = (w.reply(n).await, w.reply(other).await);
    let answer = apply_by_comment(&mut w, APPROVER, other, &set).await;
    assert!(answer.contains("(`wrong_basis`)"), "{answer}");
    nothing_applied(&w, n, &before, &plans).await;
    assert_eq!(w.reply(other).await, other_before);
    assert!(w.record(other).approved.is_none());
}

#[tokio::test]
async fn failed_plan_has_nothing_to_apply() {
    let mut w = RootsWorld::new(&[NET_DNS], false).await;
    let plans = FakePlans::new();
    plans.fails.lock().unwrap().push("roots/dns".into());
    let (n, _, start) = planning::approved(&mut w, NET_DNS.name).await;
    let set = planning::run(&w, &start, &plans).await.unwrap();
    let before = published(&w, n).await;
    // the reply offers nothing to apply, and shows the set's id
    assert!(offered(&before).is_empty(), "{before}");
    assert!(
        before.contains(&format!("the plan set `{set}` applies nothing")),
        "{before}"
    );
    let answer = apply_by_comment(&mut w, APPROVER, n, &set).await;
    assert!(answer.contains("(`nothing_to_apply`)"), "{answer}");
    let (status, refused) = rest_apply(&w, APPROVER, &set).await;
    assert_eq!(
        (status, &refused["code"]),
        (409, &json!("nothing_to_apply"))
    );
    nothing_applied(&w, n, &before, &plans).await;
}

#[tokio::test]
async fn apply_run_gets_read_only_token() {
    let mut w = RootsWorld::new(&[NET_DNS], false).await;
    let plans = FakePlans::new();
    let (n, set) = planned(&mut w, NET_DNS.name, &plans).await;
    apply_by_comment(&mut w, APPROVER, n, &set).await;
    w.pass().await;
    let start = apply_start(&w, &set);
    // minted for the run, last: contents read of the PR's repository alone
    let tokens = tokens::minted(&w).await;
    let token = tokens.last().unwrap();
    assert_eq!(token["installation"], 1, "{token:#}");
    assert_eq!(token["permissions"], json!({"contents": "read"}));
    assert_eq!(token["scope"]["repositories"], json!([PLATFORM]));
    let seen = w.seen.lock().unwrap().clone();
    let write = seen
        .iter()
        .find(|s| s.method == "POST" && s.path.ends_with("/git/commits"));
    assert_ne!(write.unwrap().token, start.token);
    for (repo, read) in [
        (PLATFORM, true),
        ("demo/infra", false),
        ("demo-second/hello", false),
    ] {
        let request = Request::get(format!("/repos/{repo}/commits/main"))
            .header("authorization", format!("token {}", start.token))
            .body(Body::empty())
            .unwrap();
        assert_eq!(w.fake(request).await.0 == 200, read, "{repo}");
    }
    // on the local adapter, its process gets that token alone, none of
    // serve's own variables
    let launcher = std::sync::Arc::new(tokens::Recording::default());
    let logs = tempfile::tempdir().unwrap();
    let executor = sandcastle_local::adapters::LocalExecutor {
        launcher: launcher.clone(),
        exe: "/usr/local/bin/sandcastle".into(),
        settings: "/etc/sandcastle/settings.yaml".into(),
        logs: logs.path().into(),
    };
    executor
        .start_apply(&set, &start.key, &start.token)
        .await
        .unwrap();
    let [cmd] = launcher.0.lock().unwrap().clone().try_into().unwrap();
    assert_eq!(cmd.args[..2], ["root-apply", "--settings"]);
    assert_eq!(
        cmd.env,
        [("SANDCASTLE_GITHUB_TOKEN".to_owned(), start.token.clone())].into()
    );
    let own: Vec<String> = (std::env::vars().map(|(k, _)| k))
        .filter(|k| k.starts_with("SANDCASTLE_"))
        .collect();
    assert!(own.iter().all(|k| cmd.unset.contains(k)), "{cmd:?}");
    // its run reads GitHub with that token alone
    let before = w.seen.lock().unwrap().len();
    assert!(run_apply(&w, &start, &plans).await);
    let used = w.seen.lock().unwrap()[before..].to_vec();
    assert!(!used.is_empty());
    assert!(used.iter().all(|s| s.token == start.token), "{used:#?}");
}
