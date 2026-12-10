//! `bootstrap/gcp`'s scheduled reconcile, its sizes and the grants of
//! milestone 48, read from its `.tf` files (no tofu), and the workflow that
//! builds its image: the Scheduler's tick
//! runs the reconcile job as the service identity, which holds nothing on
//! Artifact Registry or Cloud Build; the deployer removes images on the
//! images repository alone and never touches the instance's own service
//! and jobs.

use sandcastle_core::ops::PASSES;

use crate::bootstrap_gcp::{attr, blocks, grants, local, nested, resource};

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
/// one task, at its sizes.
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

/// Seconds of a duration as the module writes them (`"180s"`).
fn seconds(text: &str) -> u64 {
    let text = text.trim_matches('"');
    text.strip_suffix('s').unwrap().parse().unwrap()
}

/// A tick Google refuses is tried again before the next: the Scheduler
/// retries a refused run at least once, its first attempt's deadline and
/// first backoff well within the 5 minutes, all of its retries too. A pass
/// that fails (it exits non-zero only when the Store or the credentials
/// failed it) is retried by the reconcile job once, its task's timeout
/// leaving a third of the 5 minutes to Cloud Run's delay before the retry,
/// which Google sets.
#[test]
fn a_refused_tick_and_a_failed_pass_are_retried_within_the_period() {
    const PERIOD: u64 = 300;
    let blocks = blocks();
    let tick = resource(&blocks, "google_cloud_scheduler_job", "tick");
    let retry = nested(tick, &["retry_config"]);
    let count: u64 = attr(retry, "retry_count").parse().unwrap();
    assert!(count >= 1, "{count}");
    let deadline = seconds(&attr(tick, "attempt_deadline"));
    let backoff = seconds(&attr(retry, "min_backoff_duration"));
    assert!((15..=60).contains(&deadline), "{deadline}");
    assert!(deadline + backoff <= PERIOD / 2, "{deadline} + {backoff}");
    assert!(seconds(&attr(retry, "max_retry_duration")) < PERIOD);
    assert!(seconds(&attr(retry, "max_backoff_duration")) >= backoff);
    let job = resource(&blocks, "google_cloud_run_v2_job", "reconcile");
    let task = nested(job, &["template", "template"]);
    let retries: u64 = attr(task, "max_retries").parse().unwrap();
    assert!(retries >= 1, "{retries}");
    let timeout = seconds(&attr(task, "timeout"));
    assert!(timeout * 3 <= PERIOD * 2, "{timeout}");
    // the last pass of an execution begins with half of it left
    assert!(PASSES.as_secs() * 2 <= timeout, "{timeout}");
    // converge's executions are never retried: a retry is a start the
    // journal does not count
    let converge = resource(&blocks, "google_cloud_run_v2_job", "converge");
    let task = nested(converge, &["template", "template"]);
    assert_eq!(attr(task, "max_retries"), "0");
}

/// On the reconcile job, the service identity and the roots identity may
/// only invoke; no other identity has a grant there.
#[test]
fn the_reconcile_job_is_only_invoked() {
    let blocks = blocks();
    let mut on_reconcile: Vec<(String, String)> = grants(&blocks)
        .into_iter()
        .filter(|(_, kind, body)| {
            *kind == "google_cloud_run_v2_job_iam_member"
                && attr(body, "name") == "google_cloud_run_v2_job.reconcile[0].name"
        })
        .map(|(identity, _, body)| (identity, attr(body, "role")))
        .collect();
    on_reconcile.sort();
    let invoker = "\"roles/run.invoker\"".to_owned();
    assert_eq!(
        on_reconcile,
        [
            ("roots".to_owned(), invoker.clone()),
            ("service".to_owned(), invoker)
        ]
    );
}

/// The deployer's Cloud Run grants: `run.admin` on the project under a
/// condition that excludes what carries the instance's tag, which serve,
/// the converge, reconcile and roots jobs carry, and a staging's service
/// does not (it stays the deployer's to create and manage); reads of every
/// Cloud Run resource. IAM conditions match Cloud Run by tag, not by name.
#[test]
fn the_deployers_cloud_run_grant_excludes_the_instances_own() {
    let blocks = blocks();
    let run: Vec<_> = grants(&blocks)
        .into_iter()
        .filter(|(i, _, body)| i == "deployer" && attr(body, "role").contains("roles/run."))
        .map(|(_, kind, body)| (kind, attr(body, "role"), body))
        .collect();
    assert_eq!(run.len(), 2);
    let (kind, role, admin) = &run[0];
    assert_eq!(
        (*kind, role.as_str()),
        ("google_project_iam_member", "\"roles/run.admin\"")
    );
    let condition = attr(nested(admin, &["condition"]), "expression");
    assert_eq!(
        condition,
        "\"!resource.matchTagId('${google_tags_tag_key.instance.id}', '${google_tags_tag_value.own.id}')\""
    );
    let (kind, role, reads) = &run[1];
    assert_eq!(
        (*kind, role.as_str()),
        ("google_project_iam_member", "\"roles/run.viewer\"")
    );
    assert!(reads.blocks().next().is_none());
    // the tag: the project's key, its value, bound to the instance's own
    let key = resource(&blocks, "google_tags_tag_key", "instance");
    assert_eq!(attr(key, "parent"), "\"projects/${var.project}\"");
    let value = resource(&blocks, "google_tags_tag_value", "own");
    assert_eq!(attr(value, "parent"), "google_tags_tag_key.instance.id");
    assert_eq!(attr(value, "short_name"), "\"own\"");
    let bindings = crate::bootstrap_gcp::resources(&blocks, "google_tags_location_tag_binding");
    assert_eq!(bindings.len(), 1);
    let binding = bindings[0].1;
    assert_eq!(
        attr(binding, "for_each"),
        "local.deployed ? local.own_run : {}"
    );
    assert_eq!(
        attr(binding, "parent"),
        "\"//run.googleapis.com/projects/${var.project}/locations/${var.region}/${each.value}\""
    );
    assert_eq!(attr(binding, "tag_value"), "google_tags_tag_value.own.id");
    assert_eq!(
        flat(&local(&blocks, "own_run").to_string()),
        "{serve=\"services/${local.serve}\"converge=\"jobs/${local.converge_job}\"reconcile=\"jobs/${local.reconcile_job}\"roots=\"jobs/${local.roots_job}\"}"
    );
    // the stagings' services: the example stack tags nothing
    let infra = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../demo/repos/demo/infra-gcp/main"
    );
    let staging: Vec<_> = ["stack", "modules/run"]
        .iter()
        .flat_map(|d| crate::bootstrap_gcp::blocks_of(&format!("{infra}/{d}")))
        .collect();
    assert_ne!(staging.len(), 0);
    assert!(staging.iter().all(|b| {
        !b.labels
            .iter()
            .any(|l| l.as_str().starts_with("google_tags_"))
    }));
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

/// The instance's image builds on GitHub Actions for `linux/amd64` alone,
/// tagged by its inputs, and only a stand's branch builds it: no push of a
/// work branch does, whatever it touches.
#[test]
fn the_image_builds_for_amd64_only_when_a_stand_asks() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let workflow = std::fs::read_to_string(format!("{root}/.github/workflows/image.yml")).unwrap();
    assert!(workflow.contains("platforms: linux/amd64\n"), "{workflow}");
    assert!(workflow.contains("$(scripts/image-tag.sh)"), "{workflow}");
    let on = "on:\n  push:\n    branches: ['stand/**']\n  workflow_dispatch:\npermissions:";
    assert!(workflow.contains(on), "{workflow}");
}
