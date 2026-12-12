//! Read the `bootstrap/gcp` HCL without running `OpenTofu`. Check that the
//! settings match `GcpCloud`, the deployer cannot read the App key or write
//! the trust area, and the service and job pin the instance image by digest.

use hcl::{Block, Body, Expression};
use sandcastle_core::config::Settings;

const MODULE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../bootstrap/gcp");

/// Every top-level block of the module's `.tf` files.
pub fn blocks() -> Vec<Block> {
    blocks_of(MODULE)
}

/// Every top-level block of the `.tf` files of `dir`.
pub fn blocks_of(dir: &str) -> Vec<Block> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "tf") {
            let body = hcl::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
            out.extend(body.into_blocks());
        }
    }
    out
}

/// The resources of a kind, by name.
pub fn resources<'a>(blocks: &'a [Block], kind: &str) -> Vec<(&'a str, &'a Body)> {
    blocks
        .iter()
        .filter(|b| b.identifier.as_str() == "resource" && b.labels[0].as_str() == kind)
        .map(|b| (b.labels[1].as_str(), &b.body))
        .collect()
}

pub fn resource<'a>(blocks: &'a [Block], kind: &str, name: &str) -> &'a Body {
    resources(blocks, kind)
        .into_iter()
        .find(|(n, _)| *n == name)
        .unwrap_or_else(|| panic!("no {kind}.{name}"))
        .1
}

/// The text of an attribute's expression (`var.image`, `0`, `"roles/x"`).
pub fn attr(body: &Body, key: &str) -> String {
    body.attributes()
        .find(|a| a.key.as_str() == key)
        .unwrap_or_else(|| panic!("no attribute {key}"))
        .expr
        .to_string()
}

/// The body of the first nested block of a path (`template`, `containers`).
pub fn nested<'a>(body: &'a Body, path: &[&str]) -> &'a Body {
    path.iter().fold(body, |b, ident| {
        &b.blocks()
            .find(|n| n.identifier.as_str() == *ident)
            .unwrap_or_else(|| panic!("no block {ident}"))
            .body
    })
}

pub fn object(expr: &Expression) -> &hcl::Object<hcl::ObjectKey, Expression> {
    let Expression::Object(object) = expr else {
        panic!("not an object: {expr}")
    };
    object
}

pub fn value<'a>(object: &'a hcl::Object<hcl::ObjectKey, Expression>, key: &str) -> &'a Expression {
    object
        .iter()
        .find(|(k, _)| k.to_string() == key)
        .unwrap_or_else(|| panic!("no key {key}"))
        .1
}

/// A `locals` attribute.
pub fn local(blocks: &[Block], key: &str) -> Expression {
    blocks
        .iter()
        .filter(|b| b.identifier.as_str() == "locals")
        .flat_map(|b| b.body.attributes())
        .find(|a| a.key.as_str() == key)
        .unwrap_or_else(|| panic!("no local {key}"))
        .expr
        .clone()
}

/// The IAM grants of the module (`*_iam_member`), each with its kind and
/// the identity it grants to (the workflow also gets a federated identity).
pub fn grants(blocks: &[Block]) -> Vec<(String, &str, &Body)> {
    blocks
        .iter()
        .filter(|b| b.identifier.as_str() == "resource" && b.labels[0].as_str().contains("_iam_"))
        .filter(|b| {
            !matches!(
                b.labels[0].as_str(),
                "google_iam_workload_identity_pool" | "google_iam_workload_identity_pool_provider"
            )
        })
        .map(|b| {
            let kind = b.labels[0].as_str();
            assert!(
                kind.ends_with("_iam_member"),
                "{kind}: only _iam_member grants"
            );
            let member = attr(&b.body, "member");
            if b.labels[1].as_str() == "workflow" {
                assert_eq!(kind, "google_service_account_iam_member");
                assert!(member.contains("principal://iam.googleapis.com/"));
                return ("workflow".into(), kind, &b.body);
            }
            let identity = member
                .strip_prefix("google_service_account.")
                .and_then(|m| m.strip_suffix(".member"))
                .unwrap_or_else(|| panic!("{kind}: a member of the module's accounts: {member}"));
            (identity.to_owned(), kind, &b.body)
        })
        .collect()
}

/// `cloud.gcp` holds exactly `GcpCloud`'s fields, and each is an output.
#[test]
fn settings_cloud_gcp_is_gcp_cloud_and_each_key_an_output() {
    let blocks = blocks();
    let settings = local(&blocks, "settings");
    let cloud = object(value(object(&settings), "cloud"));
    assert_eq!(value(cloud, "adapter").to_string(), "\"gcp\"");
    assert_eq!(value(cloud, "gcp").to_string(), "local.gcp");
    let gcp = local(&blocks, "gcp");
    let keys: Vec<String> = object(&gcp).keys().map(ToString::to_string).collect();
    // GcpCloud denies unknown fields and requires every one of its own
    let fields = keys.iter().fold(String::new(), |s, k| {
        // env_secrets, build_secrets and read_state are the lists
        let v = if k.ends_with("_secrets") || k == "read_state" {
            "[]"
        } else if k == "image_builder" {
            "{kind: cloud_build}"
        } else {
            "x"
        };
        s + "    " + k + ": " + v + "\n"
    });
    let yaml = format!(
        "version: 1\ncloud:\n  adapter: gcp\n  gcp:\n{fields}public_url: https://x.run.app\n\
         github: {{url: https://api.github.com}}\ncontrol: {{repo: a/b, path: c.yaml}}\n"
    );
    Settings::from_yaml(&yaml).unwrap().gcp().unwrap();

    let outputs: Vec<(&str, &Body)> = blocks
        .iter()
        .filter(|b| b.identifier.as_str() == "output")
        .map(|b| (b.labels[0].as_str(), &b.body))
        .collect();
    let output = |name: &str| {
        let (_, body) = outputs
            .iter()
            .find(|(n, _)| *n == name)
            .unwrap_or_else(|| panic!("no output {name}"));
        attr(body, "value")
    };
    for key in &keys {
        assert_eq!(output(key), format!("local.gcp.{key}"));
    }
    assert_eq!(
        value(object(&settings), "public_url").to_string(),
        "local.public_url"
    );
    assert_eq!(output("public_url"), "local.public_url");
}

/// The converge identity (deployer) reads the settings' secret and the
/// adopter's `var.env_secrets` (`bootstrap_grants_exactly_the_env_secrets`),
/// and no project role gives it Secret Manager.
#[test]
fn the_converge_identity_never_reads_the_app_key() {
    let blocks = blocks();
    let grants = grants(&blocks);
    let deployer: Vec<_> = grants.iter().filter(|(i, ..)| i == "deployer").collect();
    let secrets: Vec<_> = deployer
        .iter()
        .filter(|(_, kind, _)| kind.starts_with("google_secret_manager_secret_iam"))
        .collect();
    let mut ids: Vec<_> = secrets
        .iter()
        .map(|(_, _, b)| attr(b, "secret_id"))
        .collect();
    ids.sort();
    assert_eq!(
        ids,
        [
            "each.value",
            "each.value",
            "each.value.token_secret",
            "google_secret_manager_secret.build_token.id",
            "google_secret_manager_secret.secret[\"settings\"].id",
        ]
    );
    for (_, kind, body) in &deployer {
        let text = hcl::format::to_string(*body).unwrap();
        if kind.starts_with("google_project_iam") {
            for refused in ["secretmanager", "roles/owner", "roles/editor"] {
                assert!(!text.contains(refused), "{kind}: {text}");
            }
        }
        assert!(!text.contains("github-app-key"), "{kind}: {text}");
    }
}

/// Every write of the deployer on the Store's bucket excludes `trust/`,
/// `config/`, the roots' records and the replies by its condition; it reads
/// it unconditionally.
#[test]
fn the_converge_identity_cannot_write_the_trust_area() {
    let blocks = blocks();
    let store: Vec<_> = grants(&blocks)
        .into_iter()
        .filter(|(i, kind, body)| {
            i == "deployer"
                && *kind == "google_storage_bucket_iam_member"
                && attr(body, "bucket") == "google_storage_bucket.bucket[\"store\"].name"
        })
        .collect();
    let mut writes = 0;
    for (_, _, body) in &store {
        if attr(body, "role") == "\"roles/storage.objectViewer\"" {
            continue;
        }
        writes += 1;
        let condition = attr(nested(body, &["condition"]), "expression");
        for area in ["trust", "config", "roots", "replies"] {
            let refused = format!(
                "!resource.name.startsWith(\"projects/_/buckets/${{local.buckets.store}}/objects/{area}/\")"
            );
            assert!(condition.contains(&refused), "{condition}");
        }
        assert_eq!(condition.matches("&&").count(), 3, "{condition}");
        assert!(!condition.contains("||"), "{condition}");
    }
    assert_eq!(writes, 1);
}

/// The converge identity stages and removes build contexts in the source
/// bucket; the service reads the state bucket, where `unlock` reads a lock.
#[test]
fn the_deployer_writes_the_source_and_the_service_reads_the_states() {
    let blocks = blocks();
    let grant = |identity: &str, bucket: &str| -> Vec<String> {
        grants(&blocks)
            .into_iter()
            .filter(|(i, kind, body)| {
                i == identity
                    && *kind == "google_storage_bucket_iam_member"
                    && attr(body, "bucket")
                        == format!("google_storage_bucket.bucket[\"{bucket}\"].name")
            })
            .map(|(_, _, body)| attr(body, "role"))
            .collect()
    };
    assert_eq!(
        grant("deployer", "source"),
        ["\"roles/storage.objectUser\""]
    );
    assert_eq!(
        grant("service", "state"),
        ["\"roles/storage.objectViewer\""]
    );
}

/// `serve` starts the converge job's executions and reads them (their
/// liveness, a launch found again), on the job alone; on the reconcile job
/// it may only invoke (the Scheduler's call). Its rights on the roots job:
/// `bootstrap_gcp_roots.rs`.
#[test]
fn the_service_runs_and_reads_the_converge_jobs_executions_on_the_job() {
    let blocks = blocks();
    let service = grants(&blocks);
    let service: Vec<_> = service.iter().filter(|(i, ..)| i == "service").collect();
    let on_job = |job: &str| -> Vec<String> {
        service
            .iter()
            .filter(|(_, kind, body)| {
                *kind == "google_cloud_run_v2_job_iam_member"
                    && attr(body, "name") == format!("google_cloud_run_v2_job.{job}[0].name")
            })
            .map(|(_, _, body)| attr(body, "role"))
            .collect()
    };
    assert_eq!(
        on_job("converge"),
        [
            "\"roles/run.jobsExecutorWithOverrides\"",
            "\"roles/run.viewer\""
        ]
    );
    assert_eq!(on_job("reconcile"), ["\"roles/run.invoker\""]);
    let jobs = service
        .iter()
        .filter(|(_, kind, _)| *kind == "google_cloud_run_v2_job_iam_member")
        .count();
    assert_eq!(jobs, 5);
    for (_, kind, body) in &service {
        if kind.starts_with("google_project_iam") {
            assert!(!attr(body, "role").contains("roles/run."), "{kind}");
        }
    }
}

/// The job and the service run `var.image`, an image by digest.
#[test]
fn the_job_and_the_service_run_the_image_by_digest() {
    let blocks = blocks();
    let job = resource(&blocks, "google_cloud_run_v2_job", "converge");
    let serve = resource(&blocks, "google_cloud_run_v2_service", "serve");
    let job_container = nested(job, &["template", "template", "containers"]);
    let serve_container = nested(serve, &["template", "containers"]);
    assert_eq!(attr(job_container, "image"), "var.image");
    assert_eq!(attr(serve_container, "image"), "var.image");
    let image = blocks
        .iter()
        .find(|b| b.identifier.as_str() == "variable" && b.labels[0].as_str() == "image")
        .unwrap();
    let condition = attr(nested(&image.body, &["validation"]), "condition");
    assert!(condition.contains("@sha256:[0-9a-f]{64}$"), "{condition}");
}

/// One task, never retried.
#[test]
fn the_converge_job_never_retries() {
    let blocks = blocks();
    let job = resource(&blocks, "google_cloud_run_v2_job", "converge");
    assert_eq!(attr(nested(job, &["template"]), "task_count"), "1");
    assert_eq!(
        attr(nested(job, &["template", "template"]), "max_retries"),
        "0"
    );
}

/// An execution has the time and memory of one that waits on Cloud Build
/// and runs tofu with the google provider.
#[test]
fn the_converge_job_has_the_memory_and_time_of_a_build_and_an_apply() {
    let blocks = blocks();
    let job = resource(&blocks, "google_cloud_run_v2_job", "converge");
    let task = nested(job, &["template", "template"]);
    assert_eq!(attr(task, "timeout"), "\"3600s\"");
    let limits = attr(nested(task, &["containers", "resources"]), "limits");
    assert!(limits.contains("memory = var.converge_memory"), "{limits}");
}

/// Each size is a variable with its default and an output of its own, the
/// stand's to override and print; the jobs' names are outputs too.
#[test]
fn the_sizes_are_variables_with_their_defaults_and_outputs() {
    let blocks = blocks();
    let block = |kind: &str, name: &str| {
        let found = blocks
            .iter()
            .find(|b| b.identifier.as_str() == kind && b.labels[0].as_str() == name);
        &found.unwrap_or_else(|| panic!("no {kind} {name}")).body
    };
    for (name, default) in [
        ("serve_cpu", "1"),
        ("serve_memory", "512Mi"),
        ("reconcile_cpu", "1"),
        ("reconcile_memory", "512Mi"),
        ("converge_cpu", "1"),
        ("converge_memory", "1Gi"),
    ] {
        assert_eq!(
            attr(block("variable", name), "default"),
            format!("\"{default}\"")
        );
        assert_eq!(attr(block("output", name), "value"), format!("var.{name}"));
    }
    assert_eq!(
        attr(block("output", "reconcile_job"), "value"),
        "local.gcp.reconcile_job"
    );
    assert_eq!(
        attr(block("output", "scheduler_job"), "value"),
        "local.scheduler_job"
    );
    let serve = resource(&blocks, "google_cloud_run_v2_service", "serve");
    let limits = attr(
        nested(serve, &["template", "containers", "resources"]),
        "limits",
    );
    assert!(limits.contains("var.serve_cpu"), "{limits}");
}

/// Soft delete off, uniform access, on every bucket.
#[test]
fn every_bucket_keeps_no_soft_deleted_object() {
    let blocks = blocks();
    let buckets = resources(&blocks, "google_storage_bucket");
    assert_ne!(buckets.len(), 0);
    for (name, body) in buckets {
        let policy = nested(body, &["soft_delete_policy"]);
        assert_eq!(attr(policy, "retention_duration_seconds"), "0", "{name}");
        assert_eq!(attr(body, "uniform_bucket_level_access"), "true", "{name}");
    }
}

/// serve scales from zero to one instance, its CPU only during requests:
/// on gcp it runs no reconciler of its own.
#[test]
fn serve_scales_to_zero_with_cpu_only_during_requests() {
    let blocks = blocks();
    let serve = resource(&blocks, "google_cloud_run_v2_service", "serve");
    let scaling = nested(serve, &["template", "scaling"]);
    assert_eq!(attr(scaling, "min_instance_count"), "0");
    assert_eq!(attr(scaling, "max_instance_count"), "1");
    let resources = nested(serve, &["template", "containers", "resources"]);
    assert_eq!(attr(resources, "cpu_idle"), "true");
}

#[test]
fn github_actions_only_grants_the_selected_workflow_the_builder_identity() {
    let blocks = blocks();
    let variable = blocks
        .iter()
        .find(|b| b.identifier.as_str() == "variable" && b.labels[0].as_str() == "image_builder")
        .unwrap();
    assert!(attr(&variable.body, "default").contains("\"github_actions\""));
    assert!(
        local(&blocks, "image_builder")
            .to_string()
            .contains("github_actions")
    );
    let grant = resource(&blocks, "google_service_account_iam_member", "workflow");
    assert_eq!(attr(grant, "for_each"), "local.actions");
    assert_eq!(
        attr(grant, "service_account_id"),
        "google_service_account.builder.name"
    );
    assert_eq!(attr(grant, "role"), "\"roles/iam.workloadIdentityUser\"");
    let provider = resource(
        &blocks,
        "google_iam_workload_identity_pool_provider",
        "github",
    );
    let condition = attr(provider, "attribute_condition");
    for check in [
        "assertion.repository_id ==",
        "assertion.workflow_ref ==",
        "workflow_dispatch",
        "sandcastle.yml@refs/heads/",
    ] {
        assert!(condition.contains(check), "{condition}");
    }
    let token = resource(
        &blocks,
        "google_secret_manager_secret_iam_member",
        "dispatch",
    );
    assert_eq!(attr(token, "for_each"), "local.actions");
    assert_eq!(
        attr(token, "member"),
        "google_service_account.deployer.member"
    );
    let excluded = attr(nested(token, &["lifecycle", "precondition"]), "condition");
    assert!(excluded.contains("local.own_secrets, var.env_secrets, var.build_secrets"));
}
