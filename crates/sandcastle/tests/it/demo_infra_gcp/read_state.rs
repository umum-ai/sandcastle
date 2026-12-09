//! The two examples' shared state (PRD §12 `read_state`): each example
//! stack (the local `demo/infra`, Google Cloud's `demo/infra-gcp`) takes
//! the variable `read_state`, reads the output `greeting` of its first file
//! with `terraform_remote_state` (backend `local`) and shows it on one of
//! its pages (the site's `shared.html`). The stacks are read as blocks (no
//! tofu); each example runs on its doubles over the stand's shared fixture,
//! and its page is rendered from the stack's template with the greeting of
//! the outputs-only file its `IaC` run was given: another greeting in the
//! fixture, another page.

use std::path::Path;

use hcl::{Block, Body};
use sandcastle_core::{staging::Status, store::Store};
use serde_json::{Value, json};

use super::{REPO, example};
use crate::bootstrap_gcp::{attr, blocks_of, nested, resource};
use crate::gcp_world::{SHARED_STATE, Stand, two_services, walk::ready};
use crate::handler::{create, stack_change, stand_harness};
use crate::stand;

const LOCAL: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../demo/repos/demo/infra/main/stack"
);
/// How each stack derives the page's value from the variable.
const GREETING: &str = "length(var.read_state) > 0 ? data.terraform_remote_state.shared[0].outputs.greeting : \"no shared state\"";
/// The page: the stack's template with the greeting in place.
const PAGE: &str = "<p>shared: ${local.shared_greeting}</p>\\n";
/// The two greetings each example is run with.
const GREETINGS: [&str; 2] = [
    "hello from the shared state of epic-a",
    "another greeting of the shared state",
];

/// The attribute `key` of `body` as written, if it has one.
fn attr_of(body: &Body, key: &str) -> Option<String> {
    let found = body.attributes().find(|a| a.key.as_str() == key);
    found.map(|a| a.expr.to_string())
}

/// The stack's declarations: the variable `read_state`, a list of strings
/// empty by default; the remote state of its first file, backend `local`,
/// only when it lists one; the local deriving the greeting from it. No
/// probe of the page: a probe's text is kept, and the greeting is not
/// Sandcastle's to record.
fn declared(blocks: &[Block]) {
    let variable = blocks
        .iter()
        .find(|b| b.identifier.as_str() == "variable" && b.labels[0].as_str() == "read_state")
        .expect("variable read_state");
    assert_eq!(attr(&variable.body, "type"), "list(string)");
    assert_eq!(attr(&variable.body, "default"), "[]");
    let data = blocks
        .iter()
        .find(|b| {
            b.identifier.as_str() == "data"
                && b.labels[0].as_str() == "terraform_remote_state"
                && b.labels[1].as_str() == "shared"
        })
        .expect("data terraform_remote_state shared");
    assert_eq!(
        attr(&data.body, "count"),
        "length(var.read_state) > 0 ? 1 : 0"
    );
    assert_eq!(attr(&data.body, "backend"), "\"local\"");
    let config: String = attr(&data.body, "config").split_whitespace().collect();
    assert_eq!(config, "{path=var.read_state[0]}");
    let locals = blocks.iter().filter(|b| b.identifier.as_str() == "locals");
    let greeting = locals
        .flat_map(|b| b.body.attributes())
        .find(|a| a.key.as_str() == "shared_greeting")
        .expect("local shared_greeting");
    assert_eq!(greeting.expr.to_string(), GREETING);
    let output = blocks
        .iter()
        .find(|b| b.identifier.as_str() == "output" && b.labels[0].as_str() == "sandcastle")
        .expect("output sandcastle");
    let value: String = attr(&output.body, "value").split_whitespace().collect();
    assert!(!value.contains("shared"), "{value}");
}

/// The local example's page: the site container's `upload` of
/// `/www/shared.html`, its content.
fn local_page(blocks: &[Block]) -> String {
    let site = resource(blocks, "docker_container", "site");
    let uploads = site.blocks().filter(|b| b.identifier.as_str() == "upload");
    let shared: Vec<_> = uploads
        .filter(|b| attr_of(&b.body, "file").as_deref() == Some("\"/www/shared.html\""))
        .collect();
    assert_eq!(shared.len(), 1);
    attr(&shared[0].body, "content")
}

/// The Google Cloud example's page: the site container's `env` of the
/// asset form `"<path in base64> <contents in base64>"` after the proof's.
fn gcp_page(blocks: &[Block]) -> String {
    let site = resource(blocks, "google_cloud_run_v2_service", "site");
    let container = nested(site, &["template", "containers"]);
    let name = "\"SANDCASTLE_ASSET_${length(local.site_files) + 1}\"";
    let envs: Vec<&Body> = container
        .blocks()
        .filter(|b| b.identifier.as_str() == "env")
        .map(|b| &b.body)
        .filter(|b| attr_of(b, "name").as_deref() == Some(name))
        .collect();
    assert_eq!(envs.len(), 1);
    let value = attr(envs[0], "value");
    let asset = format!("\"${{base64encode(\"shared.html\")}} ${{base64encode(\"{PAGE}\")}}\"");
    assert_eq!(value.replace("\\n", "\n"), asset.replace("\\n", "\n"));
    format!("\"{PAGE}\"")
}

/// The page the template `page` (as written) shows for the outputs-only
/// state file `file`: its output `greeting` in place.
fn rendered(page: &str, file: &Path) -> String {
    let state: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    assert_eq!(state["version"], 4);
    assert_eq!(state["resources"], json!([]));
    let greeting = state["outputs"]["greeting"]["value"].as_str().unwrap();
    let text = page.trim_matches('"').replace("\\n", "\n");
    text.replace("${local.shared_greeting}", greeting)
}

/// The local example on the stand's harness, its fixture greeting
/// `greeting`: its apply is given one outputs-only file; the page.
async fn local(page: &str, greeting: &str) -> String {
    let h = stand_harness(&stand::yaml());
    h.shared.greet(greeting);
    stack_change(&h, "main");
    let waiting = create(&h, json!({})).await;
    assert_eq!(waiting.status, Status::AwaitingApproval, "{waiting:?}");
    let (status, body) = h
        .approve_as(crate::common::APPROVER, &waiting.approval.unwrap().id)
        .await;
    assert_eq!(status, 200, "{body}");
    let result = h.run("walk", waiting.seq).await;
    assert_eq!(result.status, Status::Ready, "{result:?}");
    for key in h.store.list("").unwrap() {
        let record = h.store.get(&key).unwrap().unwrap();
        let text = format!("{key} {}", String::from_utf8_lossy(&record.value));
        assert!(!text.contains(greeting), "{key}");
    }
    let given = {
        let applies = h.iac.applies.lock().unwrap();
        applies.last().unwrap().request.read_state.clone()
    };
    assert_eq!(given.len(), 1, "{given:?}");
    assert_ne!(given[0], h.shared.file());
    rendered(page, &given[0])
}

/// The Google Cloud example on its doubles, its fixture (the stand's file,
/// `shared_state_json`) the object of the listed source: its apply is
/// given one outputs-only file in `TF_VAR_read_state`; the page.
async fn gcp(page: &str, greeting: &str) -> String {
    let config =
        two_services().replace("limits:", &format!("read_state: [{SHARED_STATE}]\nlimits:"));
    let stand = Stand::new(&config.replace("stagings: 2", "stagings: 4")).await;
    let fixture = stand::lib_in(
        Path::new("/state"),
        &format!("SHARED_GREETING='{greeting}' shared_state_json"),
    );
    let (bucket, prefix) = SHARED_STATE["gs://".len()..].split_once('/').unwrap();
    let object = format!("{prefix}/default.tfstate");
    stand.google.put(bucket, &object, fixture.as_bytes(), None);
    stand.google.build.export("assets", &example::FILES, &[]);
    let serve = stand.serve(sandcastle_core::faults::Faults::default());
    ready(&stand, &serve, "shared", json!({})).await;
    assert_eq!(stand.holding(greeting), [] as [String; 0]);
    let commands = stand.tofu.commands.lock().unwrap().clone();
    let apply = commands
        .iter()
        .rfind(|c| c.args.get(1).is_some_and(|a| a == "apply"))
        .unwrap();
    let given: Vec<String> = serde_json::from_str(&apply.env["TF_VAR_read_state"]).unwrap();
    assert_eq!(given.len(), 1, "{given:?}");
    rendered(page, Path::new(&given[0]))
}

/// Each example renders the greeting of the stand's shared state on a page;
/// another greeting in the fixture, another page.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn example_read_state() {
    let local_blocks = blocks_of(LOCAL);
    declared(&local_blocks);
    let local_template = local_page(&local_blocks);
    let newlines = |t: &str| t.replace("\\n", "\n");
    assert_eq!(newlines(&local_template), newlines(&format!("\"{PAGE}\"")));
    let gcp_blocks = blocks_of(&format!("{REPO}/stack"));
    declared(&gcp_blocks);
    let gcp_template = gcp_page(&gcp_blocks);

    for (template, example) in [(&local_template, "local"), (&gcp_template, "gcp")] {
        let mut pages = Vec::new();
        for greeting in GREETINGS {
            let page = if example == "local" {
                local(template, greeting).await
            } else {
                gcp(template, greeting).await
            };
            assert_eq!(page, format!("<p>shared: {greeting}</p>\n"), "{example}");
            pages.push(page);
        }
        assert_ne!(pages[0], pages[1], "{example}");
    }
}
