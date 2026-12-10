# The instance of Sandcastle in a Google Cloud project (PRD §8, §11.3), in two
# steps: with image = null the APIs, identities, buckets, repositories and
# secrets (the image is then copied into the instance repository); with
# image set, serve's Cloud Run service, the
# converge, reconcile and roots Cloud Run jobs and the Cloud Scheduler job
# that runs the reconcile job every 5 minutes run it.

data "google_project" "this" {}

# The APIs stay enabled after a destroy: other users of the project may need them.
resource "google_project_service" "api" {
  for_each = toset([
    "artifactregistry.googleapis.com",
    "cloudbuild.googleapis.com",
    "cloudresourcemanager.googleapis.com",
    "cloudscheduler.googleapis.com",
    "iam.googleapis.com",
    "iamcredentials.googleapis.com",
    "logging.googleapis.com",
    "run.googleapis.com",
    "secretmanager.googleapis.com",
    "storage.googleapis.com",
  ])
  service            = each.value
  disable_on_destroy = false
}

locals {
  number       = data.google_project.this.number
  deployed     = var.image != null
  serve        = "${var.prefix}-serve"
  converge_job = "${var.prefix}-converge"
  # the Cloud Run job of the long-lived roots' runs (roots.tf)
  roots_job = "${var.prefix}-roots"
  # the Cloud Run job of `sandcastle reconcile`, and the Cloud Scheduler job
  # that runs it every 5 minutes
  reconcile_job = "${var.prefix}-reconcile"
  scheduler_job = "${var.prefix}-tick"
  # the instance's Cloud Logging view of the _Default bucket (logs.tf)
  log_view = "${var.prefix}-jobs"
  # the instance's own Cloud Run resources, tagged (tags.tf) so that the
  # deployer's Cloud Run grant excludes them
  own_run = { serve = "services/${local.serve}", converge = "jobs/${local.converge_job}", reconcile = "jobs/${local.reconcile_job}", roots = "jobs/${local.roots_job}" }
  # deterministic, so the settings hold it before the service exists
  public_url = "https://${local.serve}-${local.number}.${var.region}.run.app"
  # service accounts take no labels: the stand reads their owner here
  owner    = join(",", [for k, v in var.labels : "${k}=${v}"])
  registry = "${var.region}-docker.pkg.dev/${var.project}"
}
