//! The links of an untrusted component (PRD §6.5): a directory never
//! approved links to GitHub's compare view of the component's commit
//! against its repository's default branch,
//! `{web}/{owner}/{repo}/compare/{default}...{sha}`; one approved before is
//! listed only when its content changed, from the commit approved
//! ([`approved`]); the same over MCP, REST and in the reply of a create by
//! comment.

use crate::common;

use std::sync::Arc;

use common::{CONFIG, FakeDocker, Harness, TOKEN, comment_event, deliver_to, sha};
use sandcastle_core::{replies::marker, staging::Status};
use serde_json::Value;

mod approved;

/// Each directory an approval lists, with its link.
fn links(approval: &Value) -> Vec<(String, String)> {
    let components = approval["components"].as_array().unwrap().iter();
    components
        .flat_map(|c| c["directories"].as_array().unwrap().iter())
        .map(|d| {
            let (path, url) = (&d["path"], &d["diff_url"]);
            (path.as_str().unwrap().into(), url.as_str().unwrap().into())
        })
        .collect()
}

#[tokio::test]
async fn each_untrusted_component_links_its_commit_against_its_default_branch_everywhere() {
    let config = CONFIG.replace(
        "  web: {repo: demo/web, build:",
        "  web: {repo: demo/web, module: \"deploy\", build:",
    );
    let h = Harness::with_config("test", Arc::<FakeDocker>::default(), &config);
    // web's default branch is `trunk`; the staging takes its `change`
    h.github.set_default_branch("demo/web", "trunk");
    let web = sha("web-change");
    h.github.set_branch("demo/web", "change", &web);
    let mut tree = h.github.tree(&web);
    tree.insert("deploy/main.tf".into(), ("# changed\n".into(), false));
    h.github.set_commit("demo/web", "change", &web, tree);
    let infra = sha("infra-calls");
    h.github.set_branch("demo/infra", "main", &infra);
    let mut tree = h.github.tree(&infra);
    let call = "module \"web_module\" {\n  source = \"../svc/web\"\n}\n";
    tree.insert("stack/svc.tf".into(), (call.into(), false));
    h.github.set_commit("demo/infra", "main", &infra, tree);

    let event = comment_event(
        4001,
        "demo/hello",
        1,
        "sandcastle create cmp web=change",
        h.now(),
    );
    assert_eq!(deliver_to(h.router.clone(), &event).await, 202);
    assert_eq!(h.run("cmp", 1).await.status, Status::AwaitingApproval);
    let stack = "http://127.0.0.1:1/demo/infra/compare/main...".to_owned() + &infra;
    let module = "http://127.0.0.1:1/demo/web/compare/trunk...".to_owned() + &web;
    let want = vec![
        ("modules/web".to_owned(), stack.clone()),
        ("stack".to_owned(), stack),
        ("deploy".to_owned(), module),
    ];

    let mcp = h.get("cmp").await.unwrap();
    assert_eq!(links(&mcp["approval"]), want, "{mcp}");
    let request = axum::http::Request::get("/v1/stagings/cmp")
        .header("authorization", format!("Bearer {}", *TOKEN))
        .body(axum::body::Body::empty())
        .unwrap();
    let (_, rest) = h.send(request).await;
    let rest: Value = serde_json::from_str(&rest).unwrap();
    assert_eq!(links(&rest["approval"]), want, "{rest}");

    h.ops.publish().await;
    let all = h.comments.on("demo/hello", 1);
    let reply = all.iter().find(|c| c.body.ends_with(&marker("4001")));
    let reply = reply.expect("a reply");
    let (_, block) = reply.body.split_once("```yaml\n").unwrap();
    let block: Value = serde_yaml::from_str(block.split_once("```").unwrap().0).unwrap();
    assert_eq!(block["status"], "awaiting_approval");
    assert_eq!(links(&block["approval"]), want, "{}", reply.body);
}
