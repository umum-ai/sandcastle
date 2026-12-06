//! Service modules (PRD §11.1, §9.4; milestone 22): a service's `module`
//! is a trust component of its own (role `service`), read at the commit the
//! staging resolved for the service, called by the stack as `../svc/<name>`
//! and bundled beside it, linked there; destroy, expiry and replay run from
//! the stored bundle alone.

use crate::common;

use std::sync::Arc;

use common::{
    APPROVER, CONFIG, FakeDocker, Harness, TOKEN, TTL, Tree, block, mcp, rpc_result, sha,
    ticks_until,
};
use sandcastle_core::{
    bundles::{self, Bundle},
    staging::{Approval, ResultBlock, Status},
    trust::{self, Trust},
};
use serde_json::{Value, json};

/// [`CONFIG`] with `module: <path>` for each `(service, path)`.
fn config(modules: &[(&str, &str)]) -> String {
    let mut config = CONFIG.to_owned();
    for (svc, path) in modules {
        let repo = format!("  {svc}: {{repo: demo/{svc}, build:");
        assert!(config.contains(&repo), "{svc}");
        config = config.replace(
            &repo,
            &format!("  {svc}: {{repo: demo/{svc}, module: {path:?}, build:"),
        );
    }
    config
}

fn harness(config: &str) -> Harness {
    Harness::with_config("test", Arc::<FakeDocker>::default(), config)
}

/// The module `deploy/app` of a service, calling `../shared`, each file
/// naming `text`.
fn module(text: &str) -> Vec<(String, String)> {
    vec![
        (
            "deploy/app/main.tf".into(),
            format!("# app: {text}\nmodule \"shared\" {{\n  source = \"../shared\"\n}}\n"),
        ),
        (
            "deploy/shared/main.tf".into(),
            format!("# shared: {text}\n"),
        ),
    ]
}

/// Points `branch` of `demo/<svc>` at the commit `sha(seed)`: the demo
/// service's tree (its greeting naming `branch`) with `files`. Its SHA.
fn service(h: &Harness, svc: &str, branch: &str, seed: &str, files: &[(String, String)]) -> String {
    let (repo, commit) = (format!("demo/{svc}"), sha(seed));
    h.github.set_branch(&repo, branch, &commit);
    let mut tree = h.github.tree(&commit);
    for (path, text) in files {
        tree.insert(path.clone(), (text.clone(), false));
    }
    h.github.set_commit(&repo, branch, &commit, tree);
    commit
}

/// Points `main` of `demo/infra` at the commit `sha(seed)`: the harness's
/// stack tree with `files` (a file with empty text removed). Its SHA.
fn stack(h: &Harness, seed: &str, files: &[(&str, &str)]) -> String {
    let commit = sha(seed);
    h.github.set_branch("demo/infra", "main", &commit);
    let mut tree = h.github.tree(&commit);
    for (path, text) in files {
        if text.is_empty() {
            tree.remove(*path);
        } else {
            tree.insert((*path).into(), ((*text).into(), false));
        }
    }
    h.github.set_commit("demo/infra", "main", &commit, tree);
    commit
}

/// The stack's call of the module of `svc`.
fn calls(svc: &str) -> String {
    format!("module \"{svc}_module\" {{\n  source = \"../svc/{svc}\"\n}}\n")
}

fn link(repo: &str, commit: &str, dir: &str) -> Value {
    json!({"path": dir, "diff_url": format!("http://127.0.0.1:1/{repo}/tree/{commit}/{dir}")})
}

fn stack_component(commit: &str) -> Value {
    json!({"repo": "demo/infra", "path": "stack", "directories": [
        link("demo/infra", commit, "modules/web"), link("demo/infra", commit, "stack")]})
}

fn web_component(commit: &str) -> Value {
    json!({"repo": "demo/web", "path": "deploy/app", "directories": [
        link("demo/web", commit, "deploy/app"), link("demo/web", commit, "deploy/shared")]})
}

fn approval(result: &ResultBlock) -> Approval {
    assert_eq!(result.status, Status::AwaitingApproval, "{result:?}");
    result.approval.clone().expect("an approval")
}

/// Creates (or updates) `name` over MCP and runs its execution.
async fn run(h: &Harness, name: &str, overrides: Value) -> ResultBlock {
    let seq = h.create(name, overrides).await.unwrap()["seq"]
        .as_u64()
        .unwrap();
    h.run(name, seq).await
}

/// The trust records of the Store: each digest with its record.
fn trusted(h: &Harness) -> Vec<(String, Trust)> {
    let records = h.store.dump().into_iter();
    records
        .filter_map(|(k, v)| {
            let digest = k.strip_prefix(trust::TRUST)?.to_owned();
            Some((digest, serde_json::from_slice(&v.value).unwrap()))
        })
        .collect()
}

fn good_bundle(h: &Harness, name: &str, inc: &str) -> Bundle {
    let journal: Value =
        serde_json::from_slice(&h.store.dump()[&format!("journal/{name}")].value).unwrap();
    let digest = journal["good"].as_str().unwrap();
    serde_json::from_slice(&h.store.dump()[&bundles::bundle_key(inc, digest)].value).unwrap()
}

fn paths(bundle: &Bundle) -> Vec<&str> {
    bundle.files.iter().map(|f| f.path.as_str()).collect()
}

/// A web module (`deploy/app`), called by the stack: the first create waits
/// before any build with one approval of both components; MCP refuses it,
/// REST's approval records each with its role and runs the same seq.
#[tokio::test]
async fn a_first_create_waits_on_the_stack_and_the_service_module_under_one_approval() {
    let h = harness(&config(&[("web", "deploy/app")]));
    let web = service(&h, "web", "main", "web-main", &module("main"));
    let infra = stack(&h, "infra-calls", &[("stack/svc.tf", &calls("web"))]);
    let result = run(&h, "demo", json!({})).await;
    let approval = approval(&result);
    let components = serde_json::to_value(&approval.components).unwrap();
    assert_eq!(
        components,
        json!([stack_component(&infra), web_component(&web)])
    );
    assert!(h.builder.builds.lock().unwrap().is_empty());
    assert!(h.iac.applies.lock().unwrap().is_empty());
    // REST shows the same block
    let request = axum::http::Request::get("/v1/stagings/demo")
        .header("authorization", format!("Bearer {}", *TOKEN))
        .body(axum::body::Body::empty())
        .unwrap();
    let (_, rest) = h.send(request).await;
    assert_eq!(
        serde_json::from_str::<Value>(&rest).unwrap(),
        h.get("demo").await.unwrap()
    );
    // MCP has no approval: the seq stays waiting
    let token = common::token_for(common::KEY, APPROVER, common::BASE, 4_000_000_000);
    let params = json!({"name": "approve", "arguments": {"id": approval.id}});
    let (_, body) = h.send(mcp(Some(&token), "tools/call", params)).await;
    let called = rpc_result(&body);
    assert!(
        called.get("error").is_some() || called["result"]["isError"] == true,
        "{called}"
    );
    assert_eq!(
        block(h.get("demo").await.unwrap()).status,
        Status::AwaitingApproval
    );
    assert!(trusted(&h).iter().all(|(_, t)| t.approval == "harness"));

    let (status, approved) = h.approve_as(APPROVER, &approval.id).await;
    assert_eq!(status, 200, "{approved}");
    assert_eq!(approved["restarted"], json!([{"name": "demo", "seq": 1}]));
    let mut roles: Vec<_> = trusted(&h)
        .into_iter()
        .filter(|(_, t)| t.approval == approval.id)
        .map(|(_, t)| (t.role, serde_json::to_value(t.component).unwrap()))
        .collect();
    roles.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        roles,
        [
            ("service".into(), web_component(&web)),
            ("stack".into(), stack_component(&infra))
        ]
    );
    let ready = h.run("demo", 1).await;
    assert_eq!(
        (ready.seq, ready.status),
        (1, Status::Ready),
        "{:?}",
        ready.error
    );
    // the module was reached through ../svc/web, from the approved bytes
    let applied = h.iac.applies.lock().unwrap()[0].clone();
    assert_eq!(
        applied.modules["../svc/web"]["main.tf"],
        module("main")[0].1.as_bytes()
    );
    // later stagings of the same content wait for nothing
    assert_eq!(run(&h, "other", json!({})).await.status, Status::Ready);
}

/// An approval that died after its trust records: the next reconciler pass
/// restarts the staging waiting on both components.
#[tokio::test]
async fn a_pass_restarts_a_staging_once_all_its_components_are_trusted() {
    let mut h = harness(&config(&[("web", "deploy/app")]));
    let web = service(&h, "web", "main", "web-main", &module("main"));
    let infra = stack(&h, "infra-calls", &[("stack/svc.tf", &calls("web"))]);
    approval(&run(&h, "demo", json!({})).await);
    h.trust_stack(&infra);
    h.restart();
    h.ops.reconcile("sandcastle reconcile").await;
    // one of two components is not enough
    assert_eq!(
        block(h.get("demo").await.unwrap()).status,
        Status::AwaitingApproval
    );
    h.trust_service("web", &web);
    h.ops.reconcile("sandcastle reconcile").await;
    let result = h.run("demo", 1).await;
    assert_eq!(
        (result.seq, result.status),
        (1, Status::Ready),
        "{:?}",
        result.error
    );
}

/// The module's content, not its commit, is trusted: an override to a
/// commit changing only code goes on; one changing a directory of the
/// module's closure waits on the service's component alone, at its commit,
/// and once approved its bundle holds the changed bytes.
#[tokio::test]
async fn an_override_waits_only_when_the_module_content_changes() {
    let h = harness(&config(&[("web", "deploy/app")]));
    let web = service(&h, "web", "main", "web-main", &module("main"));
    let infra = stack(&h, "infra-calls", &[("stack/svc.tf", &calls("web"))]);
    h.trust_stack(&infra);
    h.trust_service("web", &web);
    assert_eq!(run(&h, "demo", json!({})).await.status, Status::Ready);
    // `feature`: another greeting, main's module
    service(&h, "web", "feature", "web-feature", &module("main"));
    let result = run(&h, "demo", json!({"web": "feature"})).await;
    assert_eq!(
        (result.seq, result.status),
        (2, Status::Ready),
        "{:?}",
        result.error
    );
    // only the shared directory of its closure changes
    let mut changed = module("main");
    changed[1].1 = "# shared: changed\n".into();
    let commit = service(&h, "web", "shared", "web-shared", &changed);
    let result = run(&h, "demo", json!({"web": "shared"})).await;
    let approval = approval(&result);
    let components = serde_json::to_value(&approval.components).unwrap();
    assert_eq!(components, json!([web_component(&commit)]));
    assert_eq!(h.approve_as(APPROVER, &approval.id).await.0, 200);
    assert_eq!(h.run("demo", 3).await.status, Status::Ready);
    let bundle = good_bundle(&h, "demo", "demo-1");
    let shared = bundle
        .files
        .iter()
        .find(|f| f.path.ends_with("web/deploy/shared/main.tf"))
        .unwrap();
    assert_eq!(shared.bytes, b"# shared: changed\n");
}

/// A service's module is no root module: its test files are not read for
/// calls, and are bundled with the rest of its directories' files.
#[tokio::test]
async fn a_service_modules_test_file_calling_a_remote_source_is_approved_and_applied() {
    let h = harness(&config(&[("web", "deploy/app")]));
    let mut files = module("main");
    let run_block =
        "run \"r\" {\n  module {\n    source = \"git::https://example.com/m.git\"\n  }\n}\n";
    files.push((
        "deploy/app/tests/remote.tftest.hcl".into(),
        run_block.into(),
    ));
    files.push(("deploy/app/remote.tftest.hcl".into(), run_block.into()));
    service(&h, "web", "main", "web-tests", &files);
    let infra = stack(&h, "infra-calls", &[("stack/svc.tf", &calls("web"))]);
    h.trust_stack(&infra);
    let result = run(&h, "demo", json!({})).await;
    assert_eq!(h.approve_as(APPROVER, &approval(&result).id).await.0, 200);
    assert_eq!(h.run("demo", 1).await.status, Status::Ready);
    let bundle = good_bundle(&h, "demo", "demo-1");
    assert!(
        paths(&bundle)
            .iter()
            .any(|p| p.ends_with("web/deploy/app/tests/remote.tftest.hcl"))
    );
}

/// The bundle holds exactly both closures, each module under a directory
/// of its own, linked at `../svc/<name>`: two services whose `deploy/app`
/// each call their own `../shared` reach their own bytes. The stack's own
/// `svc/web/…`, which nothing calls, is in neither its component nor the
/// bundle.
#[tokio::test]
async fn the_bundle_holds_both_closures_and_links_each_module_beside_the_stack() {
    let h = harness(&config(&[("hello", "deploy/app"), ("web", "deploy/app")]));
    let hello = service(&h, "hello", "main", "hello-main", &module("hello"));
    let web = service(&h, "web", "main", "web-main", &module("web"));
    let both = format!("{}{}", calls("hello"), calls("web"));
    let own = "# the stack repository's own svc/web\n";
    let infra = stack(
        &h,
        "infra-both",
        &[
            ("stack/main.tf", "# the stack\n"),
            ("stack/svc.tf", &both),
            ("svc/web/main.tf", own),
        ],
    );
    let without = stack(
        &h,
        "infra-without",
        &[("stack/main.tf", "# the stack\n"), ("stack/svc.tf", &both)],
    );
    let config = &h.config;
    assert_eq!(
        common::stack_digest(&h.github, config, &infra),
        common::stack_digest(&h.github, config, &without)
    );
    stack(
        &h,
        "infra-both",
        &[
            ("stack/main.tf", "# the stack\n"),
            ("stack/svc.tf", &both),
            ("svc/web/main.tf", own),
        ],
    );
    let result = run(&h, "demo", json!({})).await;
    let approval = approval(&result);
    let components = serde_json::to_value(&approval.components).unwrap();
    assert_eq!(components[0], stack_component(&infra));
    assert_eq!(components[1]["repo"], "demo/hello");
    assert_eq!(components[2], web_component(&web));
    assert_eq!(h.approve_as(APPROVER, &approval.id).await.0, 200);
    let ready = h.run("demo", 1).await;
    assert_eq!(ready.status, Status::Ready, "{:?}", ready.error);

    let bundle = good_bundle(&h, "demo", "demo-1");
    let area = "sandcastle-modules";
    assert_eq!(
        paths(&bundle),
        [
            "modules/web/main.tf",
            &format!("{area}/hello/deploy/app/main.tf"),
            &format!("{area}/hello/deploy/shared/main.tf"),
            &format!("{area}/web/deploy/app/main.tf"),
            &format!("{area}/web/deploy/shared/main.tf"),
            "stack/main.tf",
            "stack/modules.tf",
            "stack/svc.tf",
        ]
    );
    assert_eq!(bundle.path, "stack");
    let entries: Vec<_> = bundle.modules.values().cloned().collect();
    assert_eq!(
        entries,
        [
            format!("{area}/hello/deploy/app"),
            format!("{area}/web/deploy/app")
        ]
    );
    let applied = h.iac.applies.lock().unwrap()[0].clone();
    for (svc, commit) in [("hello", &hello), ("web", &web)] {
        let reached = &applied.modules[&format!("../svc/{svc}")];
        assert_eq!(reached["main.tf"], module(svc)[0].1.as_bytes(), "{commit}");
        let shared = &applied.modules[&format!("../{area}/{svc}/deploy/shared")];
        assert_eq!(shared["main.tf"], module(svc)[1].1.as_bytes());
    }
    // the stack repository's own svc/web is not what ../svc/web reaches
    assert!(
        !applied
            .modules
            .values()
            .any(|m| m.values().any(|b| b == own.as_bytes()))
    );
}

/// A stack at its repository's root calls `../svc/<name>` too, its path
/// written `""` or `.`: the bundle puts it under a directory of its own,
/// and the `IaC` reads the approved module through the link.
#[tokio::test]
async fn a_stack_at_the_repository_root_applies_with_its_service_module() {
    for root in ["\"\"", "."] {
        let config =
            config(&[("web", "deploy/app")]).replace("path: stack}", &format!("path: {root}}}"));
        let h = harness(&config);
        let web = service(&h, "web", "main", "web-main", &module("main"));
        let tree = Tree::from([
            ("main.tf".into(), ("# the root stack\n".into(), false)),
            ("svc.tf".into(), (calls("web"), false)),
        ]);
        let infra = sha("infra-root");
        h.github.set_commit("demo/infra", "main", &infra, tree);
        h.trust_stack(&infra);
        h.trust_service("web", &web);
        let ready = run(&h, "demo", json!({})).await;
        assert_eq!(ready.status, Status::Ready, "{root}: {:?}", ready.error);
        let bundle = good_bundle(&h, "demo", "demo-1");
        assert_eq!(bundle.path, bundles::ROOT_STACK, "{root}");
        assert!(paths(&bundle).contains(&"stack/svc.tf"), "{root}");
        let applied = h.iac.applies.lock().unwrap()[0].clone();
        assert!(applied.request.dir.ends_with("stack"), "{root}");
        assert_eq!(
            applied.modules["../svc/web"]["main.tf"],
            module("main")[0].1.as_bytes(),
            "{root}"
        );
    }
}

/// `./../svc/helper` is not the literal call: it reads the stack's own
/// directory, as any local source does.
#[tokio::test]
async fn another_spelling_of_svc_reads_the_stack_repository() {
    let h = harness(&config(&[("web", "deploy/app")]));
    service(&h, "web", "main", "web-main", &module("main"));
    let own = "module \"h\" {\n  source = \"./../svc/helper\"\n}\n";
    let infra = stack(
        &h,
        "infra-own",
        &[("stack/svc.tf", own), ("svc/helper/main.tf", "# own\n")],
    );
    let result = run(&h, "demo", json!({})).await;
    let approval = approval(&result);
    let dirs = &approval.components[0].directories;
    let dirs: Vec<_> = dirs.iter().map(|d| d.path.as_str()).collect();
    assert_eq!(dirs, ["modules/web", "stack", "svc/helper"], "{infra}");
}

/// Runs `overrides` on `demo` to its failure at `trust`: its message.
/// Nothing was built or applied.
async fn refused(h: &Harness, overrides: Value) -> String {
    let result = run(h, "demo", overrides).await;
    assert_eq!(result.status, Status::Failed, "{result:?}");
    let error = result.error.unwrap();
    assert_eq!(error.step, "trust");
    assert!(h.builder.builds.lock().unwrap().is_empty());
    assert!(h.iac.applies.lock().unwrap().is_empty());
    error.message
}

#[tokio::test]
async fn the_stacks_call_of_a_service_without_a_module_is_refused() {
    let h = harness(&config(&[("web", "deploy/app")]));
    service(&h, "web", "main", "web-main", &module("main"));
    stack(&h, "infra-nope", &[("stack/svc.tf", &calls("nope"))]);
    assert_eq!(
        refused(&h, json!({})).await,
        "stack/svc.tf: module \"nope_module\" has the source \"../svc/nope\", and no service nope exists"
    );
    stack(&h, "infra-hello", &[("stack/svc.tf", &calls("hello"))]);
    assert_eq!(
        refused(&h, json!({})).await,
        "stack/svc.tf: module \"hello_module\" has the source \"../svc/hello\", and the service hello has no module"
    );
    // the stack's source of another host: what is accepted
    stack(
        &h,
        "infra-remote",
        &[(
            "stack/svc.tf",
            "module \"r\" { source = \"git::https://e.com/m\" }",
        )],
    );
    assert_eq!(
        refused(&h, json!({})).await,
        "stack/svc.tf: module \"r\" has the source \"git::https://e.com/m\": only a local source (./…, ../…) or a GitHub git source pinned to a full commit SHA is accepted: git::https://github.com/<owner>/<repo>[.git][//<dir>]?ref=<commit SHA> or github.com/<owner>/<repo>[.git][//<dir>]?ref=<commit SHA>"
    );
}

#[tokio::test]
async fn a_module_services_name_that_is_not_one_path_component_is_refused_before_any_fetch() {
    let config = config(&[]).replace(
        "  web: {repo: demo/web,",
        "  \"a.b/c\": {repo: demo/web, module: deploy, build: {dockerfile: Dockerfile}}\n  web: {repo: demo/web,",
    );
    let h = harness(&config);
    let message = refused(&h, json!({})).await;
    assert_eq!(
        message,
        "the service a.b/c (demo/web) has a module, and its name is not one path component, as ../svc/<name> needs"
    );
    assert!(h.github.fetches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_module_path_absolute_escaping_or_naming_no_directory_is_refused_naming_the_service() {
    for (path, why) in [
        ("/deploy/app", "\"/deploy/app\" is absolute"),
        ("../deploy", "\"../deploy\" leaves the repository"),
        (
            "nowhere",
            "\"nowhere\" names no directory of the repository",
        ),
    ] {
        let h = harness(&config(&[("web", path)]));
        service(&h, "web", "main", "web-main", &module("main"));
        stack(&h, "infra-calls", &[("stack/svc.tf", &calls("web"))]);
        let message = refused(&h, json!({})).await;
        assert!(
            message.starts_with("the service web (demo/web): the module path "),
            "{message}"
        );
        assert!(message.contains(why), "{message}");
        assert!(!message.contains("the stack"), "{message}");
    }
}

#[tokio::test]
async fn a_service_modules_escaping_remote_or_non_plain_source_is_refused_naming_the_service() {
    let h = harness(&config(&[("web", "deploy/app")]));
    stack(&h, "infra-calls", &[("stack/svc.tf", &calls("web"))]);
    for (branch, source, why) in [
        (
            "escaping",
            "\"../../../out\"",
            "has the source \"../../../out\", which leaves the repository",
        ),
        (
            "remote",
            "\"git::https://e.com/m\"",
            "has the source \"git::https://e.com/m\": only a local source (./…, ../…) or a GitHub git source pinned to a full commit SHA is accepted: git::https://github.com/<owner>/<repo>[.git][//<dir>]?ref=<commit SHA> or github.com/<owner>/<repo>[.git][//<dir>]?ref=<commit SHA>",
        ),
        (
            "expression",
            "var.where",
            "has the source var.where, an expression, not a plain string",
        ),
    ] {
        let mut files = module("main");
        files[1].1 = format!("module \"x\" {{\n  source = {source}\n}}\n");
        service(&h, "web", branch, &format!("web-{branch}"), &files);
        let message = refused(&h, json!({"web": branch})).await;
        assert_eq!(
            message,
            format!(
                "the service web (demo/web): deploy/shared/main.tf (reached by module \"shared\" in deploy/app/main.tf, source \"../shared\"): module \"x\" {why}"
            )
        );
    }
}

/// A file of the stack's closure at or under a module service's place
/// (`<parent of the stack>/svc/<name>`), whatever its name.
#[tokio::test]
async fn a_stack_file_at_a_services_place_is_refused() {
    let h = harness(&config(&[("web", "deploy/app")]));
    service(&h, "web", "main", "web-main", &module("main"));
    let reach = "module \"all\" {\n  source = \"../svc\"\n}\n";
    for (seed, file) in [
        ("infra-same", "svc/web/main.tf"),
        ("infra-other", "svc/web/x/other.txt"),
    ] {
        stack(
            &h,
            seed,
            &[("stack/svc.tf", reach), (file, "# in the way\n")],
        );
        let message = refused(&h, json!({})).await;
        assert_eq!(
            message,
            format!(
                "{file}: the stack's closure holds this file, and svc/web is the place of the service web's module (../svc/web from stack)"
            )
        );
    }
}

/// Destroy, expiry and the replay of a dead apply run from the stored
/// bundle, the service's module and a pinned remote module included, with
/// GitHub answering nothing.
#[tokio::test]
async fn destroy_expiry_and_replay_run_offline_with_the_service_module() {
    let config = config(&[("web", "deploy/app")]).replace("repos: [", "repos: [demo/modules, ");
    let h = harness(&config);
    let web = service(&h, "web", "main", "web-main", &module("main"));
    let remote = sha("modules-one");
    let notice = Tree::from([("notice/main.tf".into(), ("# notice\n".into(), false))]);
    h.github.set_commit("demo/modules", "main", &remote, notice);
    let source = format!("git::https://github.com/demo/modules.git//notice?ref={remote}");
    let infra = stack(
        &h,
        "infra-calls",
        &[
            ("stack/svc.tf", &calls("web")),
            (
                "stack/remote.tf",
                &format!("module \"notice\" {{\n  source = \"{source}\"\n}}\n"),
            ),
        ],
    );
    h.trust_stack(&infra);
    h.trust_service("web", &web);
    let _expiry = h.serve_background();
    h.advance(5);
    let expires = h.now().as_secs() + TTL;
    assert_eq!(run(&h, "aa", json!({})).await.status, Status::Ready);
    assert_eq!(run(&h, "bb", json!({})).await.status, Status::Ready);
    h.create("cc", json!({})).await.unwrap();
    h.crash_at("after-pending", "cc", 1).await;
    // the service's and the remote module's branches move to commits
    // GitHub no longer serves
    h.github.set_branch("demo/web", "main", &sha("web-gone"));
    let gone = Tree::from([("notice/main.tf".into(), ("# gone\n".into(), false))]);
    h.github
        .set_commit("demo/modules", "main", &sha("modules-gone"), gone);
    *h.github.down.lock().unwrap() = Some("connection refused".into());
    *h.github.fetch_fails.lock().unwrap() = Some("connection refused".into());
    let calls = *h.github.calls.lock().unwrap();

    let destroyed = h.destroyed("aa").await;
    assert_eq!(destroyed.status, Status::Destroyed, "{:?}", destroyed.error);
    let destroy = h.iac.destroys.lock().unwrap()[0].clone();
    assert_eq!(
        destroy.modules["../svc/web"]["main.tf"],
        module("main")[0].1.as_bytes()
    );
    let copy = format!("../sandcastle-remote/demo/modules/{remote}/notice");
    assert_eq!(destroy.modules[&copy]["main.tf"], b"# notice\n");
    sandcastle_server::reconcile(&h.ops).await;
    let replayed = h.run("cc", 1).await;
    assert_eq!(replayed.status, Status::Ready, "{:?}", replayed.error);
    ticks_until(&h, expires, "bb", 1).await;
    h.run("bb", 2).await;
    let timed_out = block(h.wait("bb", 2, 0).await.unwrap());
    assert_eq!(timed_out.status, Status::Destroyed, "{:?}", timed_out.error);
    assert_eq!(*h.github.calls.lock().unwrap(), calls);
}
