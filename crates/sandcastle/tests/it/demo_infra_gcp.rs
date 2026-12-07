//! Google Cloud's example stack, `demo/repos/demo/infra-gcp/main`, read as
//! blocks and attributes (no tofu): its one Cloud Run service, in the local
//! module `modules/run`, runs the image by its complete reference as the
//! runtime identity, public with the invoker check off, named and labelled by
//! the instance and the staging, removable by a destroy; its URL is the
//! stack contract's. `validate` passing on it is `stack_lib::gcp_seed`'s.

use hcl::Block;

use crate::bootstrap_gcp::{attr, blocks_of, nested, resource, resources};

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

/// The stack calls its local module once, with the stack contract's inputs.
#[test]
fn the_stack_deploys_its_service_through_its_local_module() {
    let stack = stack();
    let services = resources(&stack, "google_cloud_run_v2_service");
    assert!(services.is_empty(), "{services:?}");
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
