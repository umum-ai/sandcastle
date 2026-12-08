//! `bootstrap/gcp`'s Cloud Logging view, read from its `.tf` files (no
//! tofu): Cloud Run jobs' logs of the `_Default` bucket, named by the
//! prefix, owned as the Scheduler job is; the converge identity reads that
//! view alone and holds no other logging role.

use crate::bootstrap_gcp::{attr, blocks, grants, local, nested, resource};

#[test]
fn the_logging_api_is_enabled() {
    let blocks = blocks();
    let apis = attr(
        resource(&blocks, "google_project_service", "api"),
        "for_each",
    );
    assert!(apis.contains("\"logging.googleapis.com\""), "{apis}");
}

#[test]
fn the_log_view_is_of_cloud_run_jobs_on_the_default_bucket() {
    let blocks = blocks();
    let view = resource(&blocks, "google_logging_log_view", "jobs");
    assert_eq!(attr(view, "name"), "local.log_view");
    assert_eq!(
        local(&blocks, "log_view").to_string(),
        "\"${var.prefix}-jobs\""
    );
    assert_eq!(attr(view, "parent"), "\"projects/${var.project}\"");
    assert_eq!(attr(view, "location"), "\"global\"");
    assert_eq!(attr(view, "bucket"), "\"_Default\"");
    assert_eq!(attr(view, "filter"), r#""resource.type=\"cloud_run_job\"""#);
    let tick = resource(&blocks, "google_cloud_scheduler_job", "tick");
    assert_eq!(attr(view, "description"), attr(tick, "description"));
    assert_eq!(attr(view, "description"), "local.owner");
}

#[test]
fn the_converge_identity_reads_that_view_alone_and_no_other_logging_role() {
    let blocks = blocks();
    let logging: Vec<_> = grants(&blocks)
        .into_iter()
        .filter(|(i, _, b)| i == "deployer" && attr(b, "role").contains("roles/logging."))
        .collect();
    assert_eq!(logging.len(), 1, "{logging:?}");
    let (_, kind, body) = &logging[0];
    assert_eq!(*kind, "google_project_iam_member");
    assert_eq!(attr(body, "role"), "\"roles/logging.viewAccessor\"");
    assert_eq!(
        attr(nested(body, &["condition"]), "expression"),
        // a template: its quotes print unescaped
        r#""resource.name == "projects/${var.project}/locations/global/buckets/_Default/views/${local.log_view}"""#
    );
    // no project grant of a set of roles gives it one either
    for (i, _, b) in grants(&blocks) {
        if i == "deployer" && b.attributes().any(|a| a.key.as_str() == "for_each") {
            assert!(!attr(b, "for_each").contains("logging"), "{b:?}");
        }
    }
}
