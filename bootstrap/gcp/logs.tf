# The instance's view of the _Default log bucket: Cloud Run jobs' logs alone.
# The converge identity reads migration jobs' output through it
# (`entries:list` naming the view in resourceNames), and through nothing else
# of Cloud Logging. Log views take no labels: the description holds the owner.
resource "google_logging_log_view" "jobs" {
  name        = local.log_view
  parent      = "projects/${var.project}"
  location    = "global"
  bucket      = "_Default"
  description = local.owner
  filter      = "resource.type=\"cloud_run_job\""
  depends_on  = [google_project_service.api]
}

# Reads the entries of that view alone: the condition names it.
resource "google_project_iam_member" "deployer_log_view" {
  project = var.project
  role    = "roles/logging.viewAccessor"
  member  = google_service_account.deployer.member
  condition {
    title       = "the-jobs-view"
    description = "Only the instance's view of Cloud Run jobs' logs."
    expression  = "resource.name == \"projects/${var.project}/locations/global/buckets/_Default/views/${local.log_view}\""
  }
}
