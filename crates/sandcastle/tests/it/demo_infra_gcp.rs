//! Google Cloud's example stack, `demo/repos/demo/infra-gcp/main`, read as
//! blocks and attributes (no tofu): its Cloud Run service hello, in the local
//! module `modules/run`, runs the image by its complete reference, and its
//! service site, in the stack, serves the files of `assets.site` from a
//! static server; each as the runtime identity, public with the invoker
//! check off, named and labelled by the instance and the staging, removable
//! by a destroy; their URLs are the stack contract's; hello's migration is a
//! Cloud Run job of its image given in the output's `migrate`. `validate`
//! passing on it is `stack_lib::gcp_seed`'s. The stand's example (its
//! config, the fake GitHub's repositories, this stack) reaches `ready` on
//! the Google Cloud doubles over every way in, its migration run once per
//! create, and leaves nothing once destroyed.

use hcl::{Block, Body};
use sandcastle_core::staging::Status;
use serde_json::{Value, json};

use crate::bootstrap_gcp::{attr, blocks_of, nested, resource, resources};
use crate::gcp_world::{
    IMAGES, JOB, RECONCILE_JOB, STATE,
    roots::ROOTS_JOB,
    walk::{destroyed, events, pass, ready},
};

mod env_secret;
mod example;
mod read_state;

const REPO: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../demo/repos/demo/infra-gcp/main"
);

fn stack() -> Vec<Block> {
    blocks_of(&format!("{REPO}/stack"))
}

fn module() -> Vec<Block> {
    blocks_of(&format!("{REPO}/modules/run"))
}

/// The stack calls its local module once, with the stack contract's inputs;
/// the one service it declares itself is site.
#[test]
fn the_stack_deploys_its_service_through_its_local_module() {
    let stack = stack();
    let services = resources(&stack, "google_cloud_run_v2_service");
    let names: Vec<_> = services.iter().map(|(n, _)| *n).collect();
    assert_eq!(names, ["site"]);
    let call = stack
        .iter()
        .find(|b| b.identifier.as_str() == "module" && b.labels[0].as_str() == "hello")
        .expect("module hello");
    assert_eq!(attr(&call.body, "source"), "\"../modules/run\"");
    assert_eq!(attr(&call.body, "image"), "var.images.hello");
    assert_eq!(attr(&call.body, "sha"), "var.refs.hello");
    assert_eq!(attr(&call.body, "service_account"), "var.service_account");
    let output = stack
        .iter()
        .find(|b| b.identifier.as_str() == "output" && b.labels[0].as_str() == "sandcastle")
        .expect("output sandcastle");
    let value = attr(&output.body, "value");
    assert!(value.contains("module.hello.uri"), "{value}");
}

/// site's service.
fn site(stack: &[Block]) -> &Body {
    resource(stack, "google_cloud_run_v2_service", "site")
}

/// site's container gets each file of `assets.site` in an env var of its
/// own (its path and contents, base64), writes them into its static
/// server's document root and serves that on the container's port.
#[test]
fn site_writes_the_files_of_its_assets_into_its_static_servers_root() {
    let stack = stack();
    let locals = stack.iter().find(|b| b.identifier.as_str() == "locals");
    let files = attr(&locals.expect("locals").body, "site_files");
    assert!(
        files.contains("fileset(var.assets.site, \"**\")"),
        "{files}"
    );
    let container = nested(site(&stack), &["template", "containers"]);
    let image = attr(container, "image");
    assert!(
        image.starts_with("\"mirror.gcr.io/library/busybox:1."),
        "{image}"
    );
    let env = container
        .blocks()
        .find(|b| b.identifier.as_str() == "dynamic" && b.labels[0].as_str() == "env")
        .expect("dynamic env");
    assert_eq!(attr(&env.body, "for_each"), "local.site_files");
    let content = nested(&env.body, &["content"]);
    assert!(attr(content, "name").contains("SANDCASTLE_ASSET_"));
    let value = attr(content, "value");
    let read = "filebase64(\"${var.assets.site}/${env.value}\")";
    for read in ["base64encode(env.value)", read] {
        assert!(value.contains(read), "{read} in {value}");
    }
    let command: String = attr(container, "command").split_whitespace().collect();
    assert_eq!(command, "[\"sh\",\"-c\"]");
    let script = attr(container, "args");
    for step in [
        "env | sed -n 's/^SANDCASTLE_ASSET_",
        "file=\"/www/$(echo \"$path\" | base64 -d)\"",
        "echo \"$data\" | base64 -d > \"$file\"",
        "exec httpd -f -p 8080 -h /www",
    ] {
        assert!(script.contains(step), "{step} in {script}");
    }
    let port = attr(nested(container, &["ports"]), "container_port");
    assert_eq!(port, "8080");
}

/// site is public with the invoker check off, runs as the staging's runtime
/// identity, has no deletion protection, is named and labelled as hello's
/// service is; both URLs are output, each probed.
#[test]
fn site_is_public_labelled_runs_as_the_runtime_identity_and_both_urls_are_output() {
    let stack = stack();
    let site = site(&stack);
    let module = module();
    let hello = resource(&module, "google_cloud_run_v2_service", "hello");
    assert_eq!(attr(site, "invoker_iam_disabled"), "true");
    assert_eq!(attr(site, "ingress"), "\"INGRESS_TRAFFIC_ALL\"");
    assert_eq!(attr(site, "deletion_protection"), "false");
    let template = nested(site, &["template"]);
    assert_eq!(attr(template, "service_account"), "var.service_account");
    assert_eq!(attr(site, "labels"), attr(hello, "labels"));
    let name = attr(site, "name");
    assert_eq!(name, attr(hello, "name").replace("hello", "site"));

    let output = stack
        .iter()
        .find(|b| b.identifier.as_str() == "output" && b.labels[0].as_str() == "sandcastle")
        .expect("output sandcastle");
    let value = attr(&output.body, "value");
    let uri = "google_cloud_run_v2_service.site.uri";
    for url in [
        "hello = module.hello.uri".to_owned(),
        format!("site = {uri}"),
        "\"${module.hello.uri}/\"".to_owned(),
        format!("\"${{{uri}}}/\""),
    ] {
        assert!(value.contains(&url), "{url} in {value}");
    }
}

/// hello's migration is a Cloud Run job of hello's image running `sh
/// /migrate.sh`, named by the instance and the staging (the instance first,
/// as the stand's teardown selects), labelled as site is, run as the
/// runtime identity, without deletion protection and run once (no retry);
/// the output's `migrate` gives its short name.
#[test]
fn the_stack_declares_hellos_migration_job() {
    let stack = stack();
    let jobs = resources(&stack, "google_cloud_run_v2_job");
    let names: Vec<_> = jobs.iter().map(|(n, _)| *n).collect();
    assert_eq!(names, ["hello_migrate"]);
    let job = resource(&stack, "google_cloud_run_v2_job", "hello_migrate");
    assert_eq!(
        attr(job, "name"),
        "\"${var.instance}-${var.name}-hello-migrate\""
    );
    assert_eq!(attr(job, "location"), "var.region");
    assert_eq!(attr(job, "labels"), attr(site(&stack), "labels"));
    let labels: String = attr(job, "labels").split_whitespace().collect();
    assert_eq!(
        labels,
        "merge(var.labels,{sandcastle=var.name,\"sandcastle-instance\"=var.instance})"
    );
    assert_eq!(attr(job, "deletion_protection"), "false");
    let task = nested(job, &["template", "template"]);
    assert_eq!(attr(task, "service_account"), "var.service_account");
    assert_eq!(attr(task, "max_retries"), "0");
    let container = nested(task, &["containers"]);
    assert_eq!(attr(container, "image"), "var.images.hello");
    let command: String = attr(container, "command").split_whitespace().collect();
    assert_eq!(command, "[\"sh\",\"/migrate.sh\"]");

    let output = stack
        .iter()
        .find(|b| b.identifier.as_str() == "output" && b.labels[0].as_str() == "sandcastle")
        .expect("output sandcastle");
    let value: String = attr(&output.body, "value").split_whitespace().collect();
    assert!(
        value.contains("migrate=[google_cloud_run_v2_job.hello_migrate.name]"),
        "{value}"
    );
}

/// The stand's example is created on the Google Cloud doubles over REST,
/// MCP, the CLI and by comment: each reaches `ready` with the URLs of hello
/// and site, its apply given hello's image and site's assets, a directory
/// holding the files the `assets` stage exported; each runs its migration
/// job once, after the apply and before the probes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_two_service_example_reaches_ready() {
    let (stand, serve) = example::stand().await;
    let results = [
        ready(&stand, &serve, "rest", json!({})).await,
        example::over_mcp(&stand, &serve, "mcp").await,
        example::from_the_cli(&stand, &serve, "cli").await,
        example::by_comment(&stand, &serve).await,
    ];
    for result in &results {
        assert_eq!(result.status, Status::Ready, "{result:?}");
        let urls: Vec<_> = result.urls.keys().map(String::as_str).collect();
        assert_eq!(urls, ["hello", "site"], "{result:?}");
    }
    let applies = stand.tofu.applies.lock().unwrap().clone();
    assert_eq!(applies.len(), results.len(), "{applies:?}");
    for applied in &applies {
        let image = &applied.images["hello"];
        let built = format!("{IMAGES}/build@sha256:");
        assert!(image.starts_with(&built), "{image}");
        assert_eq!(applied.assets["site"], example::files(), "{applied:?}");
    }
    let migrations: Vec<_> = (stand.google.run.executions().into_iter())
        .filter(|r| r.job != JOB)
        .map(|r| r.job)
        .collect();
    let names = ["rest", "mcp", "cli", "hello-1"];
    let jobs =
        names.map(|n| format!("projects/p/locations/europe-west1/jobs/sc-{n}-hello-migrate"));
    assert_eq!(migrations, jobs);
    for name in names {
        let steps: Vec<_> = (events(&serve, name, 1).await.into_iter())
            .filter(|e| e["event"] == "started")
            .map(|e| e["step"].as_str().unwrap().to_owned())
            .collect();
        let at = |step: &str| steps.iter().position(|s| s == step).unwrap();
        assert!(
            at("apply") < at("migrate") && at("migrate") < at("probe"),
            "{steps:?}"
        );
    }
}

/// The example destroyed leaves an empty state; the remover the next pass
/// launches leaves nothing of it: no Cloud Run service or job, no image, no
/// asset artifact.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_two_service_example_leaves_nothing() {
    const NONE: [String; 0] = [];
    let (stand, serve) = example::stand().await;
    let name = "example";
    ready(&stand, &serve, name, json!({})).await;
    let artifacts = &stand.google.artifacts;
    let package = format!("{IMAGES}/assets-");
    let assets = || -> Vec<String> {
        let all = artifacts.versions().into_iter();
        let all = all.chain(artifacts.tags().into_keys());
        all.filter(|i| i.starts_with(&package)).collect()
    };
    assert_ne!(assets(), NONE, "no asset artifact published");
    destroyed(&stand, &serve, name).await;
    let state = stand
        .google
        .object(STATE, &format!("{name}/default.tfstate"));
    let state: Option<Value> = state.map(|(_, b)| serde_json::from_slice(&b).unwrap());
    let empty = state.as_ref().is_none_or(|s| s["resources"] == json!([]));
    assert!(empty, "{state:?}");
    assert!(stand.google.services.services().is_empty());
    assert!(
        stand
            .google
            .run
            .jobs()
            .keys()
            .all(|j| [JOB, ROOTS_JOB, RECONCILE_JOB].contains(&j.as_str())),
        "{:?}",
        stand.google.run.jobs()
    );

    let lines = pass(&stand).await;
    let launched = "removal is owed: launched the remover";
    assert!(lines.iter().any(|l| l.starts_with(launched)), "{lines:#?}");
    let removed = stand.removed().await.lines.unwrap();
    assert!(stand.google.services.services().is_empty());
    assert!(
        stand
            .google
            .run
            .jobs()
            .keys()
            .all(|j| [JOB, ROOTS_JOB, RECONCILE_JOB].contains(&j.as_str())),
        "{:?}",
        stand.google.run.jobs()
    );
    assert_eq!(assets(), NONE, "{removed:#?}");
    assert_eq!(artifacts.versions(), NONE, "{removed:#?}");
    assert!(artifacts.tags().is_empty(), "{:?}", artifacts.tags());
}

/// The service: its image the complete reference the runner gives, run as
/// the runtime identity, public by the invoker check off and no IAM binding,
/// named and labelled by the instance and the staging, no deletion
/// protection.
#[test]
fn the_service_is_public_labelled_and_runs_the_image_as_the_runtime_identity() {
    let module = module();
    let services = resources(&module, "google_cloud_run_v2_service");
    assert_eq!(services.len(), 1);
    let service = resource(&module, "google_cloud_run_v2_service", "hello");
    let template = nested(service, &["template"]);
    assert_eq!(attr(template, "service_account"), "var.service_account");
    assert_eq!(
        attr(nested(template, &["containers"]), "image"),
        "var.image"
    );
    assert_eq!(attr(service, "invoker_iam_disabled"), "true");
    assert_eq!(attr(service, "ingress"), "\"INGRESS_TRAFFIC_ALL\"");
    assert_eq!(attr(service, "deletion_protection"), "false");
    let name = attr(service, "name");
    assert!(
        name.contains("var.instance") && name.contains("var.name"),
        "{name}"
    );
    let labels = attr(service, "labels");
    for label in [
        "sandcastle = var.name",
        "\"sandcastle-instance\" = var.instance",
    ] {
        assert!(labels.contains(label), "{label} in {labels}");
    }
    // no binding of any kind: the invoker check is off instead
    for b in module.iter().chain(stack().iter()) {
        let kind = b.labels.first().map(|l| l.as_str().to_owned());
        assert!(
            !kind.is_some_and(|k| k.contains("_iam_")),
            "an IAM resource: {b:?}"
        );
    }
}

/// The branch `slow` the stand's walk moves the stack to is main with one
/// file more: a `terraform_data` whose provisioners sleep at its create and
/// at its destroy, holding an apply and a destroy open to cancel them.
#[test]
fn the_slow_branch_is_main_with_one_file_holding_apply_and_destroy_open() {
    let repos = sandcastle_local::fake_github::Repos::load(std::path::Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../demo/repos"
    )))
    .unwrap();
    let mut slow = repos
        .tree("demo/infra-gcp", "slow")
        .expect("the branch slow");
    let file = slow.remove("stack/slow.tf").expect("stack/slow.tf");
    assert_eq!(Some(slow), repos.tree("demo/infra-gcp", "main"));

    let blocks = hcl::parse(std::str::from_utf8(&file).unwrap())
        .unwrap()
        .into_blocks()
        .collect::<Vec<_>>();
    assert_eq!(blocks.len(), 1, "{blocks:?}");
    let data = resource(&blocks, "terraform_data", "slow");
    let provisioners: Vec<_> = data
        .blocks()
        .filter(|b| b.identifier.as_str() == "provisioner")
        .map(|b| {
            assert_eq!(b.labels[0].as_str(), "local-exec");
            let when = b.body.attributes().find(|a| a.key.as_str() == "when");
            (when.map(|a| a.expr.to_string()), attr(&b.body, "command"))
        })
        .collect();
    let sleep = "\"sleep 90\"".to_owned();
    assert_eq!(
        provisioners,
        [(None, sleep.clone()), (Some("destroy".into()), sleep)]
    );
}
