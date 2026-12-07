//! `bootstrap/gcp`'s scheduled reconcile, its sizes and the grants of
//! milestone 48, read from its `.tf` files (no tofu): the Scheduler's tick
//! runs the reconcile job as the service identity, which holds nothing on
//! Artifact Registry or Cloud Build; the deployer removes images on the
//! images repository alone and never touches the instance's own service
//! and jobs.

use crate::bootstrap_gcp::{attr, blocks, grants, local, nested, resource};

const CLOUDBUILD: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../bootstrap/gcp/cloudbuild.yaml"
);

/// An expression's text without its layout's whitespace.
fn flat(text: &str) -> String {
    text.split_whitespace().collect()
}

#[test]
fn the_scheduler_api_is_enabled() {
    let blocks = blocks();
    let apis = attr(
        resource(&blocks, "google_project_service", "api"),
        "for_each",
    );
    assert!(apis.contains("\"cloudscheduler.googleapis.com\""), "{apis}");
}

/// The reconcile job runs `sandcastle reconcile` as the service identity,
/// one task never retried, at its sizes.
#[test]
fn the_reconcile_job_runs_reconcile_as_the_service_identity() {
    let blocks = blocks();
    let job = resource(&blocks, "google_cloud_run_v2_job", "reconcile");
    assert_eq!(attr(job, "name"), "local.reconcile_job");
    assert_eq!(attr(nested(job, &["template"]), "task_count"), "1");
    let task = nested(job, &["template", "template"]);
    assert_eq!(
        attr(task, "service_account"),
        "google_service_account.service.email"
    );
    assert_eq!(attr(task, "max_retries"), "0");
    let container = nested(task, &["containers"]);
    assert_eq!(attr(container, "image"), "var.image");
    assert_eq!(
        flat(&attr(container, "args")),
        "[\"reconcile\",\"--settings\",\"/secrets/settings/settings.yaml\"]"
    );
    let limits = attr(nested(container, &["resources"]), "limits");
    assert!(limits.contains("cpu = var.reconcile_cpu"), "{limits}");
    assert!(limits.contains("memory = var.reconcile_memory"), "{limits}");
    let converge = resource(&blocks, "google_cloud_run_v2_job", "converge");
    let limits = attr(
        nested(
            converge,
            &["template", "template", "containers", "resources"],
        ),
        "limits",
    );
    assert!(limits.contains("cpu = var.converge_cpu"), "{limits}");
}

/// Every 5 minutes, the Run API's run of the reconcile job, with OAuth as
/// the service identity; the description is the stand's owner.
#[test]
fn the_tick_runs_the_reconcile_job_every_5_minutes_as_the_service_identity() {
    let blocks = blocks();
    let tick = resource(&blocks, "google_cloud_scheduler_job", "tick");
    assert_eq!(attr(tick, "name"), "local.scheduler_job");
    assert_eq!(attr(tick, "schedule"), "\"*/5 * * * *\"");
    assert_eq!(attr(tick, "description"), "local.owner");
    let target = nested(tick, &["http_target"]);
    assert_eq!(attr(target, "http_method"), "\"POST\"");
    assert_eq!(
        attr(target, "uri"),
        "\"https://run.googleapis.com/v2/projects/${var.project}/locations/${var.region}/jobs/${local.reconcile_job}:run\""
    );
    let oauth = nested(target, &["oauth_token"]);
    assert_eq!(
        attr(oauth, "service_account_email"),
        "google_service_account.service.email"
    );
    assert!(
        !hcl::format::to_string(target)
            .unwrap()
            .contains("oidc_token"),
        "the Run API takes OAuth"
    );
}

/// On the reconcile job, the service identity may only invoke; no other
/// identity has a grant there.
#[test]
fn the_service_identity_only_invokes_the_reconcile_job() {
    let blocks = blocks();
    let on_reconcile: Vec<(String, String)> = grants(&blocks)
        .into_iter()
        .filter(|(_, kind, body)| {
            *kind == "google_cloud_run_v2_job_iam_member"
                && attr(body, "name") == "google_cloud_run_v2_job.reconcile[0].name"
        })
        .map(|(identity, _, body)| (identity, attr(body, "role")))
        .collect();
    assert_eq!(
        on_reconcile,
        [("service".to_owned(), "\"roles/run.invoker\"".to_owned())]
    );
}

/// The deployer's only Cloud Run grant carries a condition that excludes
/// serve, the converge job and the reconcile job by name.
#[test]
fn the_deployers_cloud_run_grant_excludes_the_instances_own() {
    let blocks = blocks();
    let run: Vec<_> = grants(&blocks)
        .into_iter()
        .filter(|(i, _, body)| i == "deployer" && attr(body, "role").contains("roles/run."))
        .collect();
    assert_eq!(run.len(), 1);
    let (_, kind, body) = &run[0];
    assert_eq!(*kind, "google_project_iam_member");
    assert_eq!(attr(body, "role"), "\"roles/run.admin\"");
    let condition = attr(nested(body, &["condition"]), "expression");
    assert!(condition.contains("local.own_run"), "{condition}");
    assert!(
        condition.contains("!resource.name.endsWith(\"/${n}\")"),
        "{condition}"
    );
    assert!(condition.contains("join(\" && \""), "{condition}");
    assert_eq!(
        flat(&local(&blocks, "own_run").to_string()),
        "[\"services/${local.serve}\",\"jobs/${local.converge_job}\",\"jobs/${local.reconcile_job}\"]"
    );
}

/// The service identity holds nothing on Artifact Registry or Cloud Build,
/// at the project or on a repository (images are a staging's resources).
#[test]
fn the_service_identity_has_no_grant_on_artifact_registry_or_cloud_build() {
    let blocks = blocks();
    for (identity, kind, body) in grants(&blocks) {
        if identity != "service" {
            continue;
        }
        assert!(!kind.contains("artifact_registry"), "{kind}");
        let role = attr(body, "role");
        for refused in [
            "artifactregistry",
            "cloudbuild",
            "roles/owner",
            "roles/editor",
        ] {
            assert!(!role.contains(refused), "{kind}: {role}");
        }
    }
}

/// Only the deployer may delete in Artifact Registry, and only on the
/// images repository; the builder pushes and deletes nothing.
#[test]
fn only_the_deployer_deletes_and_only_on_the_images_repository() {
    let blocks = blocks();
    let deleting = [
        "roles/artifactregistry.repoAdmin",
        "roles/artifactregistry.admin",
    ];
    let mut found = Vec::new();
    for (identity, kind, body) in grants(&blocks) {
        let role = attr(body, "role");
        if !role.contains("artifactregistry") {
            continue;
        }
        if deleting.iter().any(|d| role == format!("\"{d}\"")) {
            found.push((identity, kind, attr(body, "repository")));
        } else {
            assert_eq!(
                role, "\"roles/artifactregistry.writer\"",
                "{identity} {kind}"
            );
        }
    }
    assert_eq!(
        found,
        [(
            "deployer".to_owned(),
            "google_artifact_registry_repository_iam_member",
            "google_artifact_registry_repository.images.name".to_owned()
        )]
    );
}

/// The instance's image builds on Cloud Build's default machine.
#[test]
fn the_image_builds_on_the_default_machine() {
    let build = std::fs::read_to_string(CLOUDBUILD).unwrap();
    assert!(!build.contains("machineType"), "{build}");
    assert!(build.contains("logging: CLOUD_LOGGING_ONLY"), "{build}");
}
