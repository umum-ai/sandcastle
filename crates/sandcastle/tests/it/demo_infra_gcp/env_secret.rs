//! The two examples' env secret (PRD §12): each example stack (the local
//! `demo/infra`, Google Cloud's `demo/infra-gcp`) takes a sensitive variable
//! `demo_secret`, fed by `TF_VAR_demo_secret`, and one of its pages (the
//! site's `proof.html`) shows the first 12 hex of the secret's SHA-256, never
//! the secret. The stacks are read as blocks (no tofu); each example runs on
//! its doubles with the secret given to its `IaC` run; each config naming the
//! secret passes `sandcastle validate`.

use std::{fmt::Write as _, path::Path};

use hcl::{Block, Body};
use sandcastle_core::staging::Status;
use serde_json::json;
use sha2::{Digest, Sha256};

use super::{REPO, example};
use crate::bootstrap_gcp::{attr, blocks_of, nested, resource};
use crate::gcp_world::{PROJECT, Stand, secrets::mapped, two_services, walk::ready};
use crate::handler::{DEMO_SECRET_VALUE, create, stack_change, stand_harness};
use crate::stand;

const LOCAL: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../demo/repos/demo/infra/main"
);
/// The Secret Manager secret the Google Cloud double's settings grant and
/// the run below maps `TF_VAR_demo_secret` to.
const GRANTED: &str = "demo-key";
/// How each stack derives the page's value from the variable.
const PROOF: &str = "nonsensitive(substr(sha256(var.demo_secret), 0, 12))";
/// The page: the stack's template with the proof in place.
const PAGE: &str = "<p>proof: ${local.demo_proof}</p>\n";

/// The first 12 hex of the SHA-256 of `secret`.
fn digest(secret: &str) -> String {
    let mut hex = String::new();
    for byte in Sha256::digest(secret.as_bytes()).iter().take(6) {
        write!(hex, "{byte:02x}").unwrap();
    }
    hex
}

/// The text of a template attribute as the stack writes it, quotes off, its
/// `\n` a newline.
fn template(text: &str) -> String {
    text.trim_matches('"').replace("\\n", "\n")
}

/// The stack's declarations of the env secret: a sensitive `string`
/// variable fed by `TF_VAR_demo_secret`, whose only use is the local that
/// derives the proof from it. The proof's page template and the probe's.
fn declared(blocks: &[Block], text: &str) -> String {
    let variable = blocks
        .iter()
        .find(|b| b.identifier.as_str() == "variable" && b.labels[0].as_str() == "demo_secret")
        .expect("variable demo_secret");
    assert_eq!(attr(&variable.body, "type"), "string");
    assert_eq!(attr(&variable.body, "sensitive"), "true");
    let locals = blocks.iter().filter(|b| b.identifier.as_str() == "locals");
    let proof = locals
        .flat_map(|b| b.body.attributes())
        .find(|a| a.key.as_str() == "demo_proof")
        .expect("local demo_proof");
    assert_eq!(proof.expr.to_string(), PROOF);
    // the raw variable is read nowhere else (comments aside)
    let code = text.lines().filter(|l| !l.trim_start().starts_with('#'));
    let reads = code.filter(|l| l.contains("var.demo_secret")).count();
    assert_eq!(reads, 1, "{text}");
    proof.expr.to_string()
}

/// The output probes the page at `url` (a template, as written) for the
/// proof.
fn probe(blocks: &[Block], url: &str) {
    let output = blocks
        .iter()
        .find(|b| b.identifier.as_str() == "output" && b.labels[0].as_str() == "sandcastle")
        .expect("output sandcastle");
    let value: String = attr(&output.body, "value").split_whitespace().collect();
    let probe = format!("url=\"{url}\"status=[200]contains=local.demo_proof");
    assert!(value.contains(&probe), "{probe} in {value}");
}

/// The local example's page: the site container's `upload` of
/// `/www/proof.html`, its content the page template.
fn local_page(blocks: &[Block]) -> String {
    let site = resource(blocks, "docker_container", "site");
    let uploads = site.blocks().filter(|b| b.identifier.as_str() == "upload");
    let proof = uploads
        .filter(|b| attr_of(&b.body, "file").as_deref() == Some("\"/www/proof.html\""))
        .collect::<Vec<_>>();
    assert_eq!(proof.len(), 1);
    attr(&proof[0].body, "content")
}

/// The Google Cloud example's page: the site container's one `env` of the
/// asset form `"<path in base64> <contents in base64>"` after the bundle's,
/// named by the number of the bundle's files.
fn gcp_page(blocks: &[Block]) -> String {
    let site = resource(blocks, "google_cloud_run_v2_service", "site");
    let container = nested(site, &["template", "containers"]);
    let name = "\"SANDCASTLE_ASSET_${length(local.site_files)}\"";
    let envs: Vec<&Body> = container
        .blocks()
        .filter(|b| b.identifier.as_str() == "env")
        .map(|b| &b.body)
        .filter(|b| attr_of(b, "name").as_deref() == Some(name))
        .collect();
    assert_eq!(envs.len(), 1);
    attr(envs[0], "value")
}

/// The attribute `key` of `body` as written, if it has one.
fn attr_of(body: &Body, key: &str) -> Option<String> {
    let found = body.attributes().find(|a| a.key.as_str() == key);
    found.map(|a| a.expr.to_string())
}

fn read(dir: &str, file: &str) -> String {
    std::fs::read_to_string(Path::new(dir).join(file)).unwrap()
}

/// The page a stack's template shows for `secret`, which holds no part of
/// the secret itself.
fn shown(page: &str, secret: &str) -> String {
    let proof = digest(secret);
    assert_eq!(proof.len(), 12);
    assert_ne!(proof, secret);
    let shown = template(page).replace("${local.demo_proof}", &proof);
    assert!(shown.contains(&proof), "{shown}");
    assert!(!shown.contains(secret), "{shown}");
    shown
}

/// The local example on the stand's harness: the apply is given the secret
/// from the instance's env file, and the example's page, rendered from the
/// stack's HCL, carries the digest.
async fn local() {
    let (dir, file) = (format!("{LOCAL}/stack"), "main.tf");
    let blocks = blocks_of(&dir);
    let text = read(&dir, file);
    declared(&blocks, &text);
    probe(&blocks, "${local.site_url}/proof.html");
    let page = local_page(&blocks);
    assert_eq!(template(&page), template(&format!("\"{PAGE}\"")));

    let h = stand_harness(&stand::yaml());
    stack_change(&h, "main");
    let waiting = create(&h, json!({})).await;
    assert_eq!(waiting.status, Status::AwaitingApproval, "{waiting:?}");
    let (status, body) = h
        .approve_as(crate::common::APPROVER, &waiting.approval.unwrap().id)
        .await;
    assert_eq!(status, 200, "{body}");
    let result = h.run("walk", waiting.seq).await;
    assert_eq!(result.status, Status::Ready, "{result:?}");
    let given = {
        let applies = h.iac.applies.lock().unwrap();
        applies.last().unwrap().request.secrets["TF_VAR_demo_secret"].clone()
    };
    assert_eq!(given.secret, "demo-secret");
    assert_eq!(given.value, DEMO_SECRET_VALUE);
    let shown = shown(&page, &given.value);
    assert_eq!(
        shown,
        format!("<p>proof: {}</p>\n", digest(DEMO_SECRET_VALUE))
    );
    assert!(
        !serde_json::to_string(&result)
            .unwrap()
            .contains(DEMO_SECRET_VALUE)
    );
}

/// The Google Cloud example on its doubles: its apply is given the secret
/// Secret Manager holds, and the asset its site service writes as
/// `proof.html` carries the digest.
async fn gcp() {
    let blocks = blocks_of(&format!("{REPO}/stack"));
    let text = read(&format!("{REPO}/stack"), "main.tf");
    declared(&blocks, &text);
    probe(
        &blocks,
        "${google_cloud_run_v2_service.site.uri}/proof.html",
    );
    let value = gcp_page(&blocks);
    let words = format!("\"${{base64encode(\"proof.html\")}} ${{base64encode(\"{PAGE}\")}}\"");
    assert_eq!(value.replace("\\n", "\n"), words.replace("\\n", "\n"));
    let page = value
        .split("base64encode(\"")
        .nth(2)
        .unwrap()
        .split("\")")
        .next()
        .unwrap();

    let config = mapped(&two_services(), &format!("TF_VAR_demo_secret: {GRANTED}"));
    let stand = Stand::new(&config.replace("stagings: 2", "stagings: 4")).await;
    stand
        .google
        .secrets
        .add(PROJECT, GRANTED, DEMO_SECRET_VALUE);
    stand.google.build.export("assets", &example::FILES, &[]);
    let serve = stand.serve(sandcastle_core::faults::Faults::default());
    let result = ready(&stand, &serve, "proof", json!({})).await;
    let commands = stand.tofu.commands.lock().unwrap().clone();
    let applies = commands
        .iter()
        .filter(|c| c.args.get(1).is_some_and(|a| a == "apply"));
    let given: Vec<_> = applies.map(|c| &c.env["TF_VAR_demo_secret"]).collect();
    assert_eq!(given, [DEMO_SECRET_VALUE]);
    let shown = shown(&format!("\"{page}\""), DEMO_SECRET_VALUE);
    assert_eq!(
        shown,
        format!("<p>proof: {}</p>\n", digest(DEMO_SECRET_VALUE))
    );
    assert!(
        !serde_json::to_string(&result)
            .unwrap()
            .contains(DEMO_SECRET_VALUE)
    );
}

/// Each example's config naming its secret passes `sandcastle validate`
/// with the example's stack checked out: the stand's, and the Google Cloud
/// stand's as `gcp_control` writes it.
async fn validated() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let gcp = std::process::Command::new("bash")
        .arg("-c")
        .arg("set -euo pipefail; source scripts/stack-lib.sh; source scripts/stack-lib/gcp.sh; check_limits && gcp_control runtime@p.iam.gserviceaccount.com sc-source-1 gs://sc-shared-state-1/shared")
        .current_dir(root)
        .env("XDG_STATE_HOME", "/state")
        .env("EPIC_ID", "epic-a")
        .env("SANDCASTLE_GCP_TEST_PROJECT", "fixmate-r0")
        .output()
        .unwrap();
    assert!(
        gcp.status.success(),
        "{}",
        String::from_utf8_lossy(&gcp.stderr)
    );
    let gcp = String::from_utf8(gcp.stdout).unwrap();
    let repos = format!("{root}/demo/repos/demo");
    let cases = [
        (
            stand::yaml(),
            "demo-secret",
            vec![
                format!("demo/infra={repos}/infra/main"),
                format!("demo/web={repos}/web/main"),
            ],
        ),
        (
            gcp,
            "-env-demo-secret",
            vec![format!("demo/infra-gcp={repos}/infra-gcp/main")],
        ),
    ];
    let dir = tempfile::tempdir().unwrap();
    for (n, (text, secret, checkouts)) in cases.into_iter().enumerate() {
        assert!(
            text.contains("env_secrets: {TF_VAR_demo_secret: "),
            "{text}"
        );
        assert!(text.contains(secret), "{text}");
        let file = dir.path().join(format!("config-{n}.yaml"));
        std::fs::write(&file, &text).unwrap();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = sandcastle::validate::validate(&file, &checkouts, &mut out, &mut err)
            .await
            .unwrap();
        assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
    }
}

/// Each example shows proof of its env secret on a page: a value derived
/// from it (the first 12 hex of its SHA-256), distinct from it, never the
/// secret itself; and the config that names the secret is valid.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn examples_show_proof_of_their_env_secret() {
    local().await;
    gcp().await;
    validated().await;
}
