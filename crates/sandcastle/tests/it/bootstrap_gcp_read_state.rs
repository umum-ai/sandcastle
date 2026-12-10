//! `bootstrap/gcp` and the config's `read_state` (PRD §12, criterion 10),
//! read from its `.tf` files without tofu: `serve` (the reconcile job runs as
//! it) and the deployer read each listed state's object alone, nothing
//! writes there, and a bucket of the instance's own is refused.

use hcl::Block;

use super::bootstrap_gcp::{attr, blocks, grants, local, nested, object, resource, value};

const BUCKET_IAM: &str = "google_storage_bucket_iam_member";
// (hcl prints the expression's escaped quotes bare)
const OBJECT: &str =
    r#""resource.name == "projects/_/buckets/${each.value.bucket}/objects/${each.value.object}"""#;

/// Every grant on the listed states.
fn read_state_grants(blocks: &[Block]) -> Vec<(String, &hcl::Body)> {
    grants(blocks)
        .into_iter()
        .filter(|(_, kind, body)| {
            *kind == BUCKET_IAM
                && body
                    .attributes()
                    .any(|a| a.expr.to_string().contains("local.read_state"))
        })
        .map(|(identity, _, body)| (identity, body))
        .collect()
}

/// With listed states, read on exactly those objects to the identities that
/// judge and run, and nothing else.
#[test]
fn bootstrap_gcp_read_state_grants_read_on_the_objects_alone() {
    let blocks = blocks();
    let granted = read_state_grants(&blocks);
    let mut identities: Vec<&str> = granted.iter().map(|(i, _)| i.as_str()).collect();
    identities.sort_unstable();
    // serve and the reconcile job are one identity (run.tf), the converge
    // job's the deployer
    assert_eq!(identities, ["deployer", "service"]);
    for (job, identity) in [("reconcile", "service"), ("converge", "deployer")] {
        let template = nested(
            resource(&blocks, "google_cloud_run_v2_job", job),
            &["template", "template"],
        );
        assert_eq!(
            attr(template, "service_account"),
            format!("google_service_account.{identity}.email")
        );
    }
    for (identity, body) in &granted {
        assert_eq!(attr(body, "for_each"), "local.read_state", "{identity}");
        // a read, no write
        assert_eq!(
            attr(body, "role"),
            "\"roles/storage.objectViewer\"",
            "{identity}"
        );
        // on the state's object alone: an equality, never a prefix
        let condition = nested(body, &["condition"]);
        assert_eq!(attr(condition, "expression"), OBJECT, "{identity}");
    }
    // each listed state's bucket and its gcs backend object
    let states = local(&blocks, "read_state").to_string();
    for part in [
        "for s in var.read_state",
        "regex(\"^gs://([^/]+)/\", s)[0]",
        "regex(\"^gs://[^/]+/(.+)$\", s)[0]}/default.tfstate",
    ] {
        assert!(states.contains(part), "{part}: {states}");
    }
    // no other grant of the module reads the listed states: every other
    // bucket grant is on one of the instance's own buckets, or the roots
    // identity's on the roots' states (bootstrap_gcp_roots.rs)
    for (identity, kind, body) in grants(&blocks) {
        if kind == BUCKET_IAM
            && identity != "roots"
            && !granted.iter().any(|(_, b)| std::ptr::eq(*b, body))
        {
            assert!(
                attr(body, "bucket").starts_with("google_storage_bucket.bucket["),
                "{identity}"
            );
        }
    }
    for block in blocks.iter().filter(|b| {
        b.identifier.as_str() == "resource"
            && b.labels[0].as_str().starts_with("google_project_iam")
    }) {
        let text = hcl::format::to_string(&block.body).unwrap();
        assert!(!text.contains("storage"), "{text}");
    }
}

/// A listed bucket that is the stagings' state bucket, the Store's or the
/// build source's is refused; the variable, the settings and the output.
#[test]
fn bootstrap_gcp_read_state_refuses_own_buckets_and_reaches_the_settings() {
    let blocks = blocks();
    let deployer = resource(&blocks, BUCKET_IAM, "deployer_read_state");
    let precondition = nested(deployer, &["lifecycle", "precondition"]);
    assert_eq!(
        attr(precondition, "condition"),
        "!contains(values(local.buckets), each.value.bucket)"
    );
    assert!(attr(precondition, "error_message").starts_with("\"read_state: ${each.key}"));
    let buckets = local(&blocks, "buckets");
    let mut own: Vec<String> = object(&buckets).keys().map(ToString::to_string).collect();
    own.sort();
    assert_eq!(own, ["source", "state", "store"]);

    // the variable: a list of gs://<bucket>/<prefix>, empty by default
    let variable = blocks
        .iter()
        .find(|b| b.identifier.as_str() == "variable" && b.labels[0].as_str() == "read_state")
        .unwrap();
    assert_eq!(attr(&variable.body, "type"), "list(string)");
    assert_eq!(attr(&variable.body, "default"), "[]");
    let condition = attr(nested(&variable.body, &["validation"]), "condition");
    assert!(condition.contains("^gs://[a-z0-9]"), "{condition}");

    // the settings list them, and so does an output
    let gcp = local(&blocks, "gcp");
    assert_eq!(
        value(object(&gcp), "read_state").to_string(),
        "var.read_state"
    );
    let output = blocks
        .iter()
        .find(|b| b.identifier.as_str() == "output" && b.labels[0].as_str() == "read_state")
        .expect("output read_state");
    assert_eq!(attr(&output.body, "value"), "local.gcp.read_state");
}
