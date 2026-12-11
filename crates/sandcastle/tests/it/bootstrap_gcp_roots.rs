//! `bootstrap/gcp` and the long-lived roots (PRD §11.3, §14), read from its
//! `.tf` files without tofu: the roots identity, its every grant, the Cloud
//! Run job of its runs, and what is granted to nobody. What the conditions
//! on the buckets open and close: `conditions`.

mod conditions;

use hcl::{Block, Body};

use super::bootstrap_gcp::{attr, blocks, grants, local, nested, object, resource, value};

const JOB_IAM: &str = "google_cloud_run_v2_job_iam_member";

/// The body of the top-level block `kind` labelled `name`.
fn block<'a>(blocks: &'a [Block], kind: &str, name: &str) -> &'a Body {
    let found = blocks
        .iter()
        .find(|b| b.identifier.as_str() == kind && b.labels[0].as_str() == name);
    &found.unwrap_or_else(|| panic!("no {kind} {name}")).body
}

/// An expression's text without its layout's whitespace.
fn flat(text: &str) -> String {
    text.split_whitespace().collect()
}

/// The job runs the image by digest as the roots identity, one task, never
/// retried, with time for a long apply and the settings as its one secret.
#[test]
fn bootstrap_gcp_roots_job_runs_as_the_roots_identity() {
    let blocks = blocks();
    let account = resource(&blocks, "google_service_account", "roots");
    assert_eq!(attr(account, "account_id"), "\"${var.prefix}-roots\"");
    assert_eq!(
        local(&blocks, "roots_job").to_string(),
        "\"${var.prefix}-roots\""
    );

    let job = resource(&blocks, "google_cloud_run_v2_job", "roots");
    assert_eq!(attr(job, "name"), "local.roots_job");
    assert_eq!(attr(nested(job, &["template"]), "task_count"), "1");
    let task = nested(job, &["template", "template"]);
    assert_eq!(
        attr(task, "service_account"),
        "google_service_account.roots.email"
    );
    assert_eq!(attr(task, "max_retries"), "0");
    assert_eq!(attr(task, "timeout"), "\"21600s\"");
    let container = nested(task, &["containers"]);
    assert_eq!(attr(container, "image"), "var.image");
    assert_eq!(
        flat(&attr(container, "args")),
        "[\"root-run\",\"--settings\",\"/secrets/settings/settings.yaml\"]"
    );
    // one volume, of the settings secret, mounted once
    let named = |body: &Body, ident: &str| {
        body.blocks()
            .filter(|b| b.identifier.as_str() == ident)
            .count()
    };
    assert_eq!((named(task, "volumes"), named(task, "dynamic")), (1, 0));
    assert_eq!(
        (named(container, "volume_mounts"), named(container, "env")),
        (1, 0)
    );
    assert_eq!(
        attr(nested(task, &["volumes", "secret"]), "secret"),
        "google_secret_manager_secret.secret[\"settings\"].secret_id"
    );
    assert_eq!(
        attr(nested(container, &["volume_mounts"]), "mount_path"),
        "\"/secrets/settings\""
    );
}

/// The job's size is the converge job's unless its variables say another;
/// the outputs give the effective one.
#[test]
fn bootstrap_gcp_roots_size_is_the_converge_jobs_by_default() {
    let blocks = blocks();
    let job = resource(&blocks, "google_cloud_run_v2_job", "roots");
    let path = ["template", "template", "containers", "resources"];
    let limits = attr(nested(job, &path), "limits");
    for size in ["cpu", "memory"] {
        let name = format!("roots_{size}");
        assert_eq!(attr(block(&blocks, "variable", &name), "default"), "null");
        assert_eq!(
            local(&blocks, &name).to_string(),
            format!("coalesce(var.{name}, var.converge_{size})")
        );
        assert_eq!(
            attr(block(&blocks, "output", &name), "value"),
            format!("local.{name}")
        );
        assert!(
            limits.contains(&format!("{size} = local.{name}")),
            "{limits}"
        );
    }
}

/// The settings name the job and the identity (and each key is an output:
/// `bootstrap_gcp.rs`).
#[test]
fn bootstrap_gcp_roots_settings_name_the_job_and_the_identity() {
    let blocks = blocks();
    let gcp = local(&blocks, "gcp");
    let gcp = object(&gcp);
    assert_eq!(value(gcp, "roots_job").to_string(), "local.roots_job");
    let reconcile = value(gcp, "reconcile_job").to_string();
    assert_eq!(reconcile, "local.reconcile_job");
    assert_eq!(
        value(gcp, "roots_account").to_string(),
        "google_service_account.roots.email"
    );
}

/// A list of `gs://<bucket>/<prefix>`, empty by default, of `read_state`'s
/// form.
#[test]
fn bootstrap_gcp_roots_states_take_the_form_of_read_state() {
    let blocks = blocks();
    let states = block(&blocks, "variable", "root_states");
    assert_eq!(attr(states, "type"), "list(string)");
    assert_eq!(attr(states, "default"), "[]");
    let form = |name: &str| {
        let body = block(&blocks, "variable", name);
        attr(nested(body, &["validation"]), "condition").replace(name, "")
    };
    assert_eq!(form("root_states"), form("read_state"));
}

/// Every grant of the roots identity, none more: no project-level one, none
/// on another secret, on images, builds or an identity.
#[test]
fn bootstrap_gcp_roots_identity_holds_exactly_its_grants() {
    let blocks = blocks();
    let mut held: Vec<(&str, String, String, bool)> = grants(&blocks)
        .into_iter()
        .filter(|(identity, ..)| identity == "roots")
        .map(|(_, kind, body)| {
            let on = ["bucket", "secret_id", "name"]
                .into_iter()
                .find(|key| body.attributes().any(|a| a.key.as_str() == *key))
                .unwrap_or_else(|| panic!("{kind}: a grant on no one resource"));
            let conditional = body.blocks().any(|b| b.identifier.as_str() == "condition");
            (kind, attr(body, on), attr(body, "role"), conditional)
        })
        .collect();
    held.sort();
    let held: Vec<_> = held
        .iter()
        .map(|(kind, on, role, conditional)| {
            (*kind, on.as_str(), role.trim_matches('"'), *conditional)
        })
        .collect();
    let bucket = "google_storage_bucket_iam_member";
    let store = "google_storage_bucket.bucket[\"store\"].name";
    let settings = "google_secret_manager_secret.secret[\"settings\"].id";
    assert_eq!(
        held,
        [
            (
                JOB_IAM,
                "google_cloud_run_v2_job.reconcile[0].name",
                "roles/run.invoker",
                false
            ),
            (
                JOB_IAM,
                "google_cloud_run_v2_job.roots[0].name",
                "roles/run.viewer",
                false
            ),
            (
                "google_secret_manager_secret_iam_member",
                settings,
                "roles/secretmanager.secretAccessor",
                false
            ),
            (bucket, "each.value", "roles/storage.objectViewer", true),
            (
                bucket,
                "each.value.bucket",
                "roles/storage.objectUser",
                true
            ),
            (bucket, store, "roles/storage.objectUser", true),
            (bucket, store, "roles/storage.objectViewer", false),
        ]
    );
}

/// Who runs and reads which of the instance's jobs: the service alone starts
/// the roots' executions, and nobody runs the reconcile job with overrides.
#[test]
fn bootstrap_gcp_roots_jobs_are_run_by_the_service_alone() {
    let blocks = blocks();
    let grants = grants(&blocks);
    let mut on_jobs: Vec<(String, &str, String)> = grants
        .iter()
        .filter(|(_, kind, _)| *kind == JOB_IAM)
        .map(|(identity, _, body)| {
            let job = attr(body, "name");
            let role = attr(body, "role");
            (job, identity.as_str(), role.trim_matches('"').to_owned())
        })
        .collect();
    on_jobs.sort();
    let on_jobs: Vec<_> = on_jobs
        .iter()
        .map(|(job, identity, role)| (job.as_str(), *identity, role.as_str()))
        .collect();
    let converge = "google_cloud_run_v2_job.converge[0].name";
    let reconcile = "google_cloud_run_v2_job.reconcile[0].name";
    let roots = "google_cloud_run_v2_job.roots[0].name";
    let runs = "roles/run.jobsExecutorWithOverrides";
    assert_eq!(
        on_jobs,
        [
            (converge, "service", runs),
            (converge, "service", "roles/run.viewer"),
            (reconcile, "roots", "roles/run.invoker"),
            (reconcile, "service", "roles/run.invoker"),
            (roots, "roots", "roles/run.viewer"),
            (roots, "service", runs),
            (roots, "service", "roles/run.viewer"),
        ]
    );
    // elsewhere Cloud Run is granted to the deployer alone, and what it may
    // change excludes the instance's tag, which the roots job carries
    for (identity, kind, body) in &grants {
        if *kind != JOB_IAM && attr(body, "role").contains("roles/run.") {
            assert_eq!(identity, "deployer", "{kind}");
        }
    }
    let admin = resource(&blocks, "google_project_iam_member", "deployer_run");
    assert!(
        attr(nested(admin, &["condition"]), "expression").starts_with("\"!resource.matchTagId(")
    );
    let own = local(&blocks, "own_run");
    assert_eq!(
        value(object(&own), "roots").to_string(),
        "\"jobs/${local.roots_job}\""
    );
    let binding = resource(&blocks, "google_tags_location_tag_binding", "own");
    assert!(attr(binding, "depends_on").contains("google_cloud_run_v2_job.roots"));
}

/// No identity acts as the roots identity nor mints a token of it.
#[test]
fn bootstrap_gcp_roots_identity_is_nobodys_to_use() {
    let blocks = blocks();
    let on_accounts: Vec<_> = blocks
        .iter()
        .filter(|b| b.identifier.as_str() == "resource")
        .filter(|b| b.labels[0].as_str().starts_with("google_service_account_"))
        .collect();
    assert_ne!(on_accounts.len(), 0);
    for grant in on_accounts {
        let text = hcl::format::to_string(&grant.body).unwrap();
        assert!(!text.contains("google_service_account.roots"), "{text}");
    }
    // nor on every account of the project
    for (identity, kind, body) in grants(&blocks) {
        if kind.starts_with("google_project_iam") {
            let text = hcl::format::to_string(body).unwrap();
            assert!(!text.contains("roles/iam."), "{identity}: {text}");
        }
    }
}
